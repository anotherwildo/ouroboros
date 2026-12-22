//! A player's side of a jam: a network thread that encodes what you play and
//! sends it to the server, and plays back the mix of everyone else. The audio
//! thread only touches two lock-free ring buffers ([`AudioEnds`]).

use super::proto::{Packet, Player, VERSION};
use super::*;
use parking_lot::Mutex;
use rtrb::{Consumer, Producer, RingBuffer};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How the connection is doing, for the Jam tab.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub connecting: bool,
    pub connected: bool,
    pub my_id: u8,
    pub players: Vec<Player>,
    /// round trip to the server, ms
    pub rtt_ms: f32,
    /// what we hold back to smooth out the network, ms
    pub buffer_ms: f32,
    pub lost: u32,
    pub underruns: u32,
    /// the longest the network thread has recently gone without running, ms
    pub wake_ms: f32,
    pub error: Option<String>,
    /// With separate streams: which player id each partner slot holds (0 = empty).
    pub partner_slots: [u8; MAX_PLAYERS],
}

impl Status {
    /// Roughly how late you hear the others, in ms: the network both ways,
    /// the buffering, a frame at each end, and the audio block.
    /// (Measured on one machine: 24 ms heard, against 28 ms estimated.)
    pub fn delay_ms(&self, block: u32) -> f32 {
        self.rtt_ms + self.buffer_ms + self.wake_ms + FRAME_MS * 2.0 + block as f32 * 1000.0 / RATE as f32
    }
}

/// Counters the audio thread updates.
#[derive(Default)]
pub struct AudioStats {
    pub block: AtomicU32,
    pub rate: AtomicU32,
    pub starved: AtomicU32,
}

/// The audio thread's ends of the jam.
pub struct AudioEnds {
    to_net: Producer<f32>,
    from_net: Consumer<f32>,
    /// each partner on their own (with separate streams), by slot
    partners: Vec<Consumer<f32>>,
    pub stats: Arc<AudioStats>,
}

impl AudioEnds {
    /// Sends what's in `l`/`r` (scaled by `send`) and adds the others (scaled by `listen`).
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], rate: f32, send: f32, listen: f32) {
        self.stats.block.store(l.len() as u32, Ordering::Relaxed);
        self.stats.rate.store(rate as u32, Ordering::Relaxed);
        if rate as u32 != RATE {
            return;
        }
        let mut starved = false;
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            if self.to_net.slots() >= 2 {
                let _ = self.to_net.push(*a * send);
                let _ = self.to_net.push(*b * send);
            }
            if self.from_net.slots() >= 2 {
                let x = self.from_net.pop().unwrap_or(0.0);
                let y = self.from_net.pop().unwrap_or(0.0);
                *a += x * listen;
                *b += y * listen;
            } else {
                starved = true;
            }
        }
        if starved {
            self.stats.starved.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl AudioEnds {
    /// Partner `slot`'s sound for this block (silence when the slot is empty or
    /// the network is behind). Only with [`join_separate`].
    pub fn partner(&mut self, slot: usize, l: &mut [f32], r: &mut [f32]) {
        let Some(c) = self.partners.get_mut(slot) else {
            l.fill(0.0);
            r.fill(0.0);
            return;
        };
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            if c.slots() >= 2 {
                *a = c.pop().unwrap_or(0.0);
                *b = c.pop().unwrap_or(0.0);
            } else {
                *a = 0.0;
                *b = 0.0;
            }
        }
    }
}

/// The GUI's end: drop it (or call [`Client::leave`]) to leave the session.
pub struct Client {
    stop: Arc<AtomicBool>,
    pub status: Arc<Mutex<Status>>,
    pub stats: Arc<AudioStats>,
}

impl Client {
    pub fn leave(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.leave();
    }
}

/// Starts joining `server` ("host" or "host:port"). Returns at once; watch
/// `status` for how it goes.
pub fn join(server: &str, code: &str, name: &str) -> (Client, AudioEnds) {
    join_with(server, code, name, false)
}

/// Like [`join`], and also asks for each other player on their own
/// ([`AudioEnds::partner`], with [`Status::partner_slots`] saying who's where).
pub fn join_separate(server: &str, code: &str, name: &str) -> (Client, AudioEnds) {
    join_with(server, code, name, true)
}

fn join_with(server: &str, code: &str, name: &str, separate: bool) -> (Client, AudioEnds) {
    // a second of audio each way is far more than ever needed
    let (to_net, from_audio) = RingBuffer::<f32>::new(RATE as usize * CHANNELS);
    let (to_audio, from_net) = RingBuffer::<f32>::new(RATE as usize * CHANNELS);
    let stats = Arc::new(AudioStats::default());
    let status = Arc::new(Mutex::new(Status { connecting: true, ..Default::default() }));
    let stop = Arc::new(AtomicBool::new(false));
    let (mut to_partners, mut partners) = (vec![], vec![]);
    for _ in 0..if separate { MAX_PLAYERS } else { 0 } {
        let (p, c) = RingBuffer::<f32>::new(RATE as usize * CHANNELS / 2);
        to_partners.push(p);
        partners.push(c);
    }
    let net = Net {
        separate,
        to_partners,
        server: server.trim().to_string(),
        code: code.trim().to_string(),
        name: name.trim().to_string(),
        from_audio,
        to_audio,
        stats: stats.clone(),
        status: status.clone(),
        stop: stop.clone(),
    };
    let _ = std::thread::Builder::new().name("ouroboros-jam".into()).spawn(move || net.run());
    (Client { stop, status, stats: stats.clone() }, AudioEnds { to_net, from_net, partners, stats })
}

struct Net {
    separate: bool,
    to_partners: Vec<Producer<f32>>,
    server: String,
    code: String,
    name: String,
    from_audio: Consumer<f32>,
    to_audio: Producer<f32>,
    stats: Arc<AudioStats>,
    status: Arc<Mutex<Status>>,
    stop: Arc<AtomicBool>,
}

fn resolve(server: &str) -> Result<SocketAddr, String> {
    let with_port = if server.rsplit_once(':').map(|(_, p)| p.parse::<u16>().is_ok()).unwrap_or(false) {
        server.to_string()
    } else {
        format!("{server}:{DEFAULT_PORT}")
    };
    with_port
        .to_socket_addrs()
        .map_err(|e| format!("Couldn't find {server}: {e}"))?
        .find(|a| a.is_ipv4())
        .ok_or_else(|| format!("Couldn't find {server}"))
}

impl Net {
    fn fail(&self, msg: String) {
        let mut s = self.status.lock();
        s.connecting = false;
        s.connected = false;
        s.error = Some(msg);
    }

    fn run(mut self) {
        timely_thread();
        let addr = match resolve(&self.server) {
            Ok(a) => a,
            Err(e) => return self.fail(e),
        };
        let sock = match UdpSocket::bind(("0.0.0.0", 0)).and_then(|s| s.connect(addr).map(|_| s)) {
            Ok(s) => s,
            Err(e) => return self.fail(format!("Couldn't open a network connection: {e}")),
        };
        let epoch = Instant::now();
        let mut buf = Vec::with_capacity(1500);
        let mut rx = [0u8; 2048];
        let send = |p: &Packet, buf: &mut Vec<u8>| {
            p.encode(buf);
            let _ = sock.send(buf);
        };

        // knock until the server answers
        let _ = sock.set_read_timeout(Some(Duration::from_millis(250)));
        let hello = Packet::Hello { version: VERSION, code: self.code.clone(), name: self.name.clone() };
        let started = Instant::now();
        let my_id = loop {
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            if started.elapsed() > Duration::from_secs(6) {
                return self.fail(format!(
                    "No answer from {addr}. Check the address, that the session is running, \
                     and that UDP port {} is open on the host's router.",
                    addr.port()
                ));
            }
            send(&hello, &mut buf);
            match sock.recv(&mut rx) {
                Ok(n) => match Packet::decode(&rx[..n]) {
                    Some(Packet::Welcome { id }) => break id,
                    Some(Packet::Refused { reason }) => return self.fail(reason),
                    _ => {}
                },
                Err(_) => continue,
            }
        };
        {
            let mut s = self.status.lock();
            s.connecting = false;
            s.connected = true;
            s.my_id = my_id;
            s.error = None;
        }

        if self.separate {
            send(&Packet::Separate { on: true }, &mut buf);
        }
        // each partner: (player id, jitter buffer, decoder), by slot
        let mut partner: Vec<Option<(u8, Jitter, opus::Decoder)>> = (0..self.to_partners.len()).map(|_| None).collect();

        // forget what was played while connecting, so we start without a backlog
        while self.from_audio.pop().is_ok() {}
        let starved_at_start = self.stats.starved.load(Ordering::Relaxed);
        let mut enc = encoder();
        let mut dec = decoder();
        let mut jitter = Jitter::default();
        let mut seq: u32 = 0;
        let mut frame = [0.0f32; FRAME_SAMPLES];
        let mut packet = vec![0u8; MAX_PACKET];
        let mut last_heard = Instant::now();
        let mut next_ping = Instant::now();
        let mut rtt = 0.0f32;
        // socket timeouts can be coarse (8 ms on some kernels), so poll and sleep briefly instead
        let _ = sock.set_nonblocking(true);
        // how long a pass of this loop really takes: short sleeps can last much
        // longer than asked (busy or virtual machines), and the audio thread must
        // have enough queued to last until the next pass
        let mut last_pass = Instant::now();
        let mut slow_pass = 0.0f32; // seconds, decays slowly
        // extra frames kept ready for the audio thread: grows when it runs dry
        // (an audio callback that comes in bursts), shrinks after a steady spell
        let mut cushion = 0usize;
        let mut starved_seen = starved_at_start;
        let mut steady_since = Instant::now();
        let mut flowing_since: Option<Instant> = None;
        let mut last_grow = Instant::now();

        while !self.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_micros(500));
            let now = Instant::now();
            let pass = (now - last_pass).as_secs_f32();
            last_pass = now;
            slow_pass = if pass > slow_pass { pass } else { slow_pass * 0.999 + pass * 0.001 };
            // what you play → server
            while self.from_audio.slots() >= FRAME_SAMPLES {
                for v in frame.iter_mut() {
                    *v = self.from_audio.pop().unwrap_or(0.0);
                }
                if let Ok(n) = enc.encode_float(&frame, &mut packet) {
                    send(&Packet::Audio { seq, data: packet[..n].to_vec() }, &mut buf);
                    seq = seq.wrapping_add(1);
                }
            }

            // server → us
            while let Ok(n) = sock.recv(&mut rx) {
                last_heard = Instant::now();
                match Packet::decode(&rx[..n]) {
                    Some(Packet::Audio { seq, data }) => jitter.push(seq, data),
                    Some(Packet::PlayerAudio { from, seq, data }) => {
                        let at = match partner.iter().position(|p| p.as_ref().map(|p| p.0) == Some(from)) {
                            Some(i) => Some(i),
                            None => partner.iter().position(|p| p.is_none()).inspect(|&i| {
                                partner[i] = Some((from, Jitter::default(), decoder()));
                            }),
                        };
                        if let Some(i) = at {
                            partner[i].as_mut().unwrap().1.push(seq, data);
                        }
                    }
                    Some(Packet::Ping { t_us }) => send(&Packet::Pong { t_us }, &mut buf),
                    Some(Packet::Pong { t_us }) => {
                        let now = epoch.elapsed().as_micros() as u64;
                        let ms = now.saturating_sub(t_us) as f32 / 1000.0;
                        rtt = if rtt == 0.0 { ms } else { rtt * 0.8 + ms * 0.2 };
                    }
                    Some(Packet::Roster { players }) => {
                        // a partner who left frees their slot
                        for p in partner.iter_mut() {
                            if p.as_ref().is_some_and(|q| !players.iter().any(|x| x.id == q.0)) {
                                *p = None;
                            }
                        }
                        self.status.lock().players = players;
                    }
                    Some(Packet::Refused { reason }) => {
                        return self.fail(reason);
                    }
                    _ => {}
                }
                if self.stop.load(Ordering::Relaxed) {
                    break;
                }
            }

            // keep the audio thread fed: a block's worth plus one frame
            let block = self.stats.block.load(Ordering::Relaxed).max(64) as usize;
            let pass_frames = (slow_pass * RATE as f32).ceil() as usize;
            let starved = self.stats.starved.load(Ordering::Relaxed);
            // only once audio has been flowing for a moment (before that the audio
            // thread is always dry), and at most a step every 100 ms
            let settled = flowing_since.map(|t| t.elapsed() > Duration::from_millis(200)).unwrap_or(false);
            if starved != starved_seen && !settled {
                starved_seen = starved;
            } else if starved != starved_seen {
                starved_seen = starved;
                if last_grow.elapsed() > Duration::from_millis(100) {
                    cushion = (cushion + 1).min(MAX_TARGET);
                    last_grow = Instant::now();
                }
                steady_since = Instant::now();
            } else if cushion > 0 && steady_since.elapsed() > Duration::from_secs(10) {
                cushion -= 1;
                steady_since = Instant::now();
            }
            let want = (block + FRAME * (1 + cushion) + pass_frames) * CHANNELS;
            let have = self.to_audio.buffer().capacity() - self.to_audio.slots();
            if have < want {
                let mut f = [0.0f32; FRAME_SAMPLES];
                for _ in 0..(want - have).div_ceil(FRAME_SAMPLES) {
                    if jitter.pull(&mut dec, &mut f) == Pulled::Empty {
                        break;
                    }
                    if self.to_audio.slots() < FRAME_SAMPLES {
                        break;
                    }
                    for v in f {
                        let _ = self.to_audio.push(v);
                    }
                    flowing_since.get_or_insert_with(Instant::now);
                }
            }

            // each partner on their own: the same depth as the mix
            for (i, p) in partner.iter_mut().enumerate() {
                let Some((_, pj, pd)) = p.as_mut() else { continue };
                let tx = &mut self.to_partners[i];
                let have = tx.buffer().capacity() - tx.slots();
                if have < want {
                    let mut f = [0.0f32; FRAME_SAMPLES];
                    for _ in 0..(want - have).div_ceil(FRAME_SAMPLES) {
                        if pj.pull(pd, &mut f) == Pulled::Empty || tx.slots() < FRAME_SAMPLES {
                            break;
                        }
                        for v in f {
                            let _ = tx.push(v);
                        }
                    }
                }
            }

            if Instant::now() >= next_ping {
                next_ping = Instant::now() + Duration::from_millis(500);
                if self.separate {
                    // again now and then, in case the server restarted
                    send(&Packet::Separate { on: true }, &mut buf);
                }
                send(&Packet::Ping { t_us: epoch.elapsed().as_micros() as u64 }, &mut buf);
                let rate = self.stats.rate.load(Ordering::Relaxed);
                let mut s = self.status.lock();
                s.rtt_ms = rtt;
                s.buffer_ms = (jitter.target + cushion) as f32 * FRAME_MS;
                s.lost = jitter.lost;
                s.underruns = jitter.underruns + self.stats.starved.load(Ordering::Relaxed);
                s.wake_ms = slow_pass * 1000.0;
                for (k, p) in partner.iter().enumerate() {
                    s.partner_slots[k] = p.as_ref().map(|p| p.0).unwrap_or(0);
                }
                s.error = if rate != 0 && rate != RATE {
                    Some(format!("Jam needs the audio at 48 kHz (it's at {} Hz now)", rate))
                } else if last_heard.elapsed() > Duration::from_secs(3) {
                    Some("Lost touch with the server…".into())
                } else {
                    None
                };
                if last_heard.elapsed() > Duration::from_secs(10) {
                    drop(s);
                    return self.fail("The connection to the session was lost".into());
                }
            }
        }
        send(&Packet::Bye, &mut buf);
        let mut s = self.status.lock();
        s.connected = false;
        s.connecting = false;
        s.players.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Power of `freq` in a block, by Goertzel.
    fn power(x: &[f32], freq: f32) -> f32 {
        let w = std::f32::consts::TAU * freq / RATE as f32;
        let c = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for &v in x {
            let s = v + c * s1 - s2;
            s2 = s1;
            s1 = s;
        }
        (s1 * s1 + s2 * s2 - c * s1 * s2) / (x.len() as f32 * x.len() as f32)
    }

    /// Two players on this machine, each playing a different note: each should
    /// hear the other's note and not their own.
    #[test]
    fn two_players_hear_each_other() {
        let host = server::spawn(0, "test", Box::new(|_| {})).unwrap();
        let addr = format!("127.0.0.1:{}", host.port);
        let (a, mut ea) = join(&addr, "test", "A");
        let (b, mut eb) = join(&addr, "test", "B");
        timely_thread();
        let block = 256;
        let (mut heard_a, mut heard_b) = (Vec::new(), Vec::new());
        let start = Instant::now();
        let mut n = 0usize;
        // 3 s of audio, in real time
        for k in 0..(RATE as usize * 3 / block) {
            let mut la = vec![0.0f32; block];
            let mut lb = vec![0.0f32; block];
            for i in 0..block {
                let t = (n + i) as f32 / RATE as f32;
                la[i] = (t * 440.0 * std::f32::consts::TAU).sin() * 0.4;
                lb[i] = (t * 1000.0 * std::f32::consts::TAU).sin() * 0.4;
            }
            n += block;
            let (mut ra, mut rb) = (la.clone(), lb.clone());
            let (ca, cb) = (la.clone(), lb.clone());
            ea.process(&mut la, &mut ra, RATE as f32, 1.0, 1.0);
            eb.process(&mut lb, &mut rb, RATE as f32, 1.0, 1.0);
            if k > (RATE as usize * 2 / block) {
                // the last second: what came back, minus what we played
                heard_a.extend(la.iter().zip(&ca).map(|(x, y)| x - y));
                heard_b.extend(lb.iter().zip(&cb).map(|(x, y)| x - y));
            }
            let due = start + Duration::from_micros(((k + 1) * block) as u64 * 1_000_000 / RATE as u64);
            if let Some(w) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(w);
            }
        }
        let sa = a.status.lock().clone();
        println!("A: {sa:?}\nB: {:?}", b.status.lock());
        assert!(sa.connected, "{sa:?}");
        assert_eq!(sa.players.len(), 2, "{sa:?}");
        println!(
            "A hears B's 1 kHz at {:.4}, its own 440 Hz at {:.6}; B hears A's 440 Hz at {:.4}, its own 1 kHz at {:.6}",
            power(&heard_a, 1000.0), power(&heard_a, 440.0), power(&heard_b, 440.0), power(&heard_b, 1000.0)
        );
        assert!(power(&heard_a, 1000.0) > 50.0 * power(&heard_a, 440.0), "A should hear B's 1 kHz, not its own 440 Hz");
        assert!(power(&heard_b, 440.0) > 50.0 * power(&heard_b, 1000.0), "B should hear A's 440 Hz, not its own 1 kHz");
        assert!(power(&heard_a, 1000.0) > 0.002, "A heard almost nothing");
        assert!(power(&heard_b, 440.0) > 0.002, "B heard almost nothing");
        drop(b);
        drop(a);
    }

    /// The studio (S) asks for separate streams: it hears A and B each on their
    /// own partner slot, while A and B still get the ordinary mix.
    #[test]
    fn separate_streams_keep_partners_apart() {
        let host = server::spawn(0, "", Box::new(|_| {})).unwrap();
        let addr = format!("127.0.0.1:{}", host.port);
        let (a, mut ea) = join(&addr, "", "A");
        let (b, mut eb) = join(&addr, "", "B");
        let (st, mut es) = join_separate(&addr, "", "Studio");
        timely_thread();
        let block = 256;
        let mut heard: [Vec<f32>; 2] = [vec![], vec![]];
        let mut b_heard = vec![];
        let start = Instant::now();
        let mut n = 0usize;
        for k in 0..(RATE as usize * 3 / block) {
            let tone = |f: f32| -> Vec<f32> { (0..block).map(|i| ((n + i) as f32 / RATE as f32 * f * std::f32::consts::TAU).sin() * 0.4).collect() };
            let (mut la, mut lb) = (tone(440.0), tone(1000.0));
            let (mut ra, mut rb) = (la.clone(), lb.clone());
            let cb = lb.clone();
            n += block;
            ea.process(&mut la, &mut ra, RATE as f32, 1.0, 1.0);
            eb.process(&mut lb, &mut rb, RATE as f32, 1.0, 1.0);
            let (mut ls, mut rs) = (vec![0.0f32; block], vec![0.0f32; block]);
            es.process(&mut ls, &mut rs, RATE as f32, 1.0, 0.0);
            let late = k > RATE as usize * 2 / block;
            for slot in 0..2 {
                let (mut l, mut r) = (vec![0.0f32; block], vec![0.0f32; block]);
                es.partner(slot, &mut l, &mut r);
                if late {
                    heard[slot].extend(l);
                }
            }
            if late {
                b_heard.extend(lb.iter().zip(&cb).map(|(x, y)| x - y));
            }
            let due = start + Duration::from_micros(((k + 1) * block) as u64 * 1_000_000 / RATE as u64);
            if let Some(w) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(w);
            }
        }
        let s = st.status.lock().clone();
        let ids = (a.status.lock().my_id, b.status.lock().my_id);
        println!("studio: {s:?}");
        // which slot holds whom
        let slot_of = |id: u8| s.partner_slots.iter().position(|x| *x == id).expect("partner has no slot");
        let (sa, sb) = (slot_of(ids.0), slot_of(ids.1));
        let p = |v: &[f32], f: f32| power(v, f);
        println!("slot A: 440 {:.4} / 1k {:.6}; slot B: 1k {:.4} / 440 {:.6}", p(&heard[sa], 440.0), p(&heard[sa], 1000.0), p(&heard[sb], 1000.0), p(&heard[sb], 440.0));
        assert!(p(&heard[sa], 440.0) > 0.002 && p(&heard[sa], 440.0) > 50.0 * p(&heard[sa], 1000.0), "A's slot should hold only A");
        assert!(p(&heard[sb], 1000.0) > 0.002 && p(&heard[sb], 1000.0) > 50.0 * p(&heard[sb], 440.0), "B's slot should hold only B");
        // B still hears A in the ordinary mix
        assert!(p(&b_heard, 440.0) > 0.002);
        drop((a, b, st));
    }

    /// A click from A reaches B quickly over this machine's own network.
    #[test]
    fn delay_on_loopback() {
        let host = server::spawn(0, "", Box::new(|_| {})).unwrap();
        let addr = format!("127.0.0.1:{}", host.port);
        let (_a, mut ea) = join(&addr, "", "A");
        let (_b, mut eb) = join(&addr, "", "B");
        timely_thread();
        let block = 128;
        let start = Instant::now();
        let (mut sent_at, mut got_at) = (None, None);
        for k in 0..(RATE as usize * 2 / block) {
            let mut la = vec![0.0f32; block];
            // a burst of tone after one second
            if k * block >= RATE as usize && k * block < RATE as usize + 2400 {
                for (i, v) in la.iter_mut().enumerate() {
                    *v = ((k * block + i) as f32 * 0.2).sin() * 0.5;
                }
                sent_at.get_or_insert(k * block);
            }
            let mut ra = la.clone();
            ea.process(&mut la, &mut ra, RATE as f32, 1.0, 1.0);
            let (mut lb, mut rb) = (vec![0.0f32; block], vec![0.0f32; block]);
            eb.process(&mut lb, &mut rb, RATE as f32, 1.0, 1.0);
            if sent_at.is_some() && got_at.is_none() {
                if let Some(i) = lb.iter().position(|v| v.abs() > 0.1) {
                    got_at = Some(k * block + i);
                }
            }
            let due = start + Duration::from_micros(((k + 1) * block) as u64 * 1_000_000 / RATE as u64);
            if let Some(w) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(w);
            }
        }
        let ms = (got_at.expect("B never heard A") - sent_at.unwrap()) as f32 * 1000.0 / RATE as f32;
        println!("loopback delay A → B: {ms:.1} ms");
        for (n, c) in [("A", &_a), ("B", &_b)] {
            let st = c.status.lock();
            println!("{n}: buffer {:.0} ms, round trip {:.1} ms, lost {}, gaps {}, wake {:.1} ms", st.buffer_ms, st.rtt_ms, st.lost, st.underruns, st.wake_ms);
        }
        // Shared build machines (package builders, CI) stall threads unpredictably,
        // so by default this only catches a runaway backlog. On a quiet machine,
        // run with JAM_DELAY_LIMIT_MS=40 to hold it to live-playing standards.
        let limit = std::env::var("JAM_DELAY_LIMIT_MS").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(250.0);
        assert!(ms < limit, "{ms} ms (limit {limit} ms)");
    }

    /// How long a 0.5 ms sleep really takes here (printed, for diagnosing slow machines).
    #[test]
    fn sleep_precision() {
        timely_thread();
        let n = 200;
        let mut worst = Duration::ZERO;
        let t = Instant::now();
        for _ in 0..n {
            let a = Instant::now();
            std::thread::sleep(Duration::from_micros(500));
            worst = worst.max(a.elapsed());
        }
        println!("0.5 ms sleep: average {:?}, worst {:?}", t.elapsed() / n, worst);
    }

    #[test]
    fn wrong_code_is_refused() {
        let host = server::spawn(0, "right", Box::new(|_| {})).unwrap();
        let (c, _e) = join(&format!("127.0.0.1:{}", host.port), "wrong", "X");
        let t = Instant::now();
        while c.status.lock().connecting && t.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let s = c.status.lock().clone();
        assert!(!s.connected);
        assert_eq!(s.error.as_deref(), Some("Wrong session code"));
    }

    #[test]
    fn addresses() {
        assert_eq!(resolve("127.0.0.1").unwrap().port(), DEFAULT_PORT);
        assert_eq!(resolve("127.0.0.1:9000").unwrap().port(), 9000);
        assert!(resolve("no-such-host.invalid").is_err());
    }
}
