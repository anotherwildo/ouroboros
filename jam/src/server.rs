//! The jam server: lets players in, and every 5 ms sends each of them the mix
//! of everyone else. Runs inside Ouroboros ("Host a session") or on its own as
//! `ouroboros-jam` (on Chunk, in Docker).

use super::proto::{Packet, Player, VERSION};
use super::*;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A player goes quiet this long and is dropped.
const TIMEOUT: Duration = Duration::from_secs(6);

struct Seat {
    addr: SocketAddr,
    id: u8,
    name: String,
    dec: opus::Decoder,
    enc: opus::Encoder,
    jitter: Jitter,
    last_heard: Instant,
    rtt_ms: u16,
    seq_out: u32,
    now: Frame,
    /// wants each other player on their own as well as the mix
    separate: bool,
    /// encodes this player's own frame for the players who want it separately
    solo: opus::Encoder,
    solo_seq: u32,
}

pub struct Server {
    sock: UdpSocket,
    code: String,
    seats: Vec<Seat>,
    epoch: Instant,
    buf: Vec<u8>,
    log: Box<dyn FnMut(String) + Send>,
}

impl Server {
    pub fn new(sock: UdpSocket, code: String, log: Box<dyn FnMut(String) + Send>) -> Self {
        Self { sock, code, seats: Vec::new(), epoch: Instant::now(), buf: Vec::with_capacity(1500), log }
    }

    fn send(&mut self, p: &Packet, to: SocketAddr) {
        p.encode(&mut self.buf);
        let _ = self.sock.send_to(&self.buf, to);
    }

    fn handle(&mut self, p: Packet, from: SocketAddr) {
        let seat = self.seats.iter().position(|s| s.addr == from);
        match (p, seat) {
            (Packet::Hello { version, code, name }, existing) => {
                if version != VERSION {
                    let reason = "This session runs a different version of Ouroboros Jam".to_string();
                    return self.send(&Packet::Refused { reason }, from);
                }
                if !self.code.is_empty() && code.trim() != self.code {
                    return self.send(&Packet::Refused { reason: "Wrong session code".into() }, from);
                }
                let id = match existing {
                    Some(i) => self.seats[i].id, // a repeated hello: welcome again
                    None => {
                        if self.seats.len() >= MAX_PLAYERS {
                            return self.send(&Packet::Refused { reason: "The session is full".into() }, from);
                        }
                        let id = (1..=255u8).find(|i| !self.seats.iter().any(|s| s.id == *i)).unwrap();
                        let name = if name.trim().is_empty() { format!("Player {id}") } else { name.trim().to_string() };
                        (self.log)(format!("{name} joined from {from}"));
                        self.seats.push(Seat {
                            addr: from,
                            id,
                            name,
                            dec: decoder(),
                            enc: encoder(),
                            jitter: Jitter::default(),
                            last_heard: Instant::now(),
                            rtt_ms: 0,
                            seq_out: 0,
                            now: [0.0; FRAME_SAMPLES],
                            separate: false,
                            solo: encoder(),
                            solo_seq: 0,
                        });
                        id
                    }
                };
                self.send(&Packet::Welcome { id }, from);
                self.send_roster();
            }
            (Packet::Audio { seq, data }, Some(i)) => {
                let s = &mut self.seats[i];
                s.last_heard = Instant::now();
                s.jitter.push(seq, data);
            }
            (Packet::Ping { t_us }, Some(i)) => {
                self.seats[i].last_heard = Instant::now();
                self.send(&Packet::Pong { t_us }, from);
            }
            (Packet::Pong { t_us }, Some(i)) => {
                let now = self.epoch.elapsed().as_micros() as u64;
                self.seats[i].rtt_ms = (now.saturating_sub(t_us) / 1000).min(9999) as u16;
            }
            (Packet::Separate { on }, Some(i)) => {
                self.seats[i].separate = on;
            }
            (Packet::Bye, Some(i)) => {
                let s = self.seats.remove(i);
                (self.log)(format!("{} left", s.name));
                self.send_roster();
            }
            _ => {}
        }
    }

    fn send_roster(&mut self) {
        let players: Vec<Player> =
            self.seats.iter().map(|s| Player { id: s.id, name: s.name.clone(), rtt_ms: s.rtt_ms }).collect();
        let addrs: Vec<SocketAddr> = self.seats.iter().map(|s| s.addr).collect();
        for a in addrs {
            self.send(&Packet::Roster { players: players.clone() }, a);
        }
    }

    /// Every 5 ms: take one frame from each player and send each the others.
    fn tick(&mut self) {
        for s in &mut self.seats {
            if s.jitter.pull(&mut s.dec, &mut s.now) == Pulled::Empty {
                s.now.fill(0.0);
            }
        }
        let mut total = [0.0f32; FRAME_SAMPLES];
        for s in &self.seats {
            for (t, v) in total.iter_mut().zip(s.now.iter()) {
                *t += *v;
            }
        }
        let mut mix = [0.0f32; FRAME_SAMPLES];
        let mut packet = vec![0u8; MAX_PACKET];
        for i in 0..self.seats.len() {
            let s = &mut self.seats[i];
            for k in 0..FRAME_SAMPLES {
                mix[k] = soft_limit(total[k] - s.now[k]);
            }
            let Ok(n) = s.enc.encode_float(&mix, &mut packet) else { continue };
            let seq = s.seq_out;
            s.seq_out = s.seq_out.wrapping_add(1);
            let addr = s.addr;
            let p = Packet::Audio { seq, data: packet[..n].to_vec() };
            self.send(&p, addr);
        }
        // each player on their own, for the players who asked (encoded once each)
        if self.seats.iter().any(|s| s.separate) {
            let wants: Vec<(SocketAddr, u8)> = self.seats.iter().filter(|s| s.separate).map(|s| (s.addr, s.id)).collect();
            for j in 0..self.seats.len() {
                let s = &mut self.seats[j];
                let Ok(n) = s.solo.encode_float(&s.now, &mut packet) else { continue };
                let p = Packet::PlayerAudio { from: s.id, seq: s.solo_seq, data: packet[..n].to_vec() };
                s.solo_seq = s.solo_seq.wrapping_add(1);
                for &(addr, id) in &wants {
                    if id != p_from(&p) {
                        self.send(&p, addr);
                    }
                }
            }
        }
    }

    fn housekeeping(&mut self) {
        let before = self.seats.len();
        let mut gone = Vec::new();
        self.seats.retain(|s| {
            let keep = s.last_heard.elapsed() < TIMEOUT;
            if !keep {
                gone.push(s.name.clone());
            }
            keep
        });
        for g in gone {
            (self.log)(format!("{g} timed out"));
        }
        let t_us = self.epoch.elapsed().as_micros() as u64;
        let addrs: Vec<SocketAddr> = self.seats.iter().map(|s| s.addr).collect();
        for a in addrs {
            self.send(&Packet::Ping { t_us }, a);
        }
        if before != self.seats.len() || !self.seats.is_empty() {
            self.send_roster();
        }
    }

    /// Runs until `stop` is set.
    pub fn run(mut self, stop: Arc<AtomicBool>) {
        timely_thread();
        let frame = Duration::from_micros((FRAME as u64 * 1_000_000) / RATE as u64);
        let mut next_tick = Instant::now() + frame;
        let mut next_house = Instant::now();
        let mut rx = [0u8; 2048];
        let _ = self.sock.set_nonblocking(true);
        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now >= next_tick {
                self.tick();
                next_tick += frame;
                if now > next_tick + frame * 20 {
                    next_tick = now + frame; // fell far behind (machine asleep?): start again
                }
                continue;
            }
            if now >= next_house {
                self.housekeeping();
                next_house = now + Duration::from_secs(1);
            }
            let mut got = false;
            loop {
                let (n, from) = match self.sock.recv_from(&mut rx) {
                    Ok(r) => r,
                    // Windows reports a player who vanished here; the others' packets are still waiting
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => continue,
                    Err(_) => break,
                };
                got = true;
                if let Some(p) = Packet::decode(&rx[..n]) {
                    self.handle(p, from);
                }
            }
            if !got {
                // socket timeouts can be coarse (8 ms on some kernels), so poll and sleep briefly instead
                std::thread::sleep(next_tick.saturating_duration_since(Instant::now()).min(Duration::from_micros(500)));
            }
        }
    }
}

/// A server running on its own thread; stops when dropped.
pub struct Hosted {
    stop: Arc<AtomicBool>,
    pub port: u16,
}

impl Drop for Hosted {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn spawn(port: u16, code: &str, log: Box<dyn FnMut(String) + Send>) -> std::io::Result<Hosted> {
    let sock = UdpSocket::bind(("0.0.0.0", port))?;
    let port = sock.local_addr()?.port();
    let stop = Arc::new(AtomicBool::new(false));
    let server = Server::new(sock, code.trim().to_string(), log);
    let st = stop.clone();
    std::thread::Builder::new().name("ouroboros-jam-server".into()).spawn(move || server.run(st))?;
    Ok(Hosted { stop, port })
}

fn p_from(p: &Packet) -> u8 {
    match p {
        Packet::PlayerAudio { from, .. } => *from,
        _ => 0,
    }
}
