//! Ouroboros Jam: playing live with other people over the internet.
//!
//! Each player sends their sound to a jam server in 5 ms Opus frames over UDP.
//! The server mixes everyone and sends each player the mix of everyone else
//! (the way Jamulus works), so each player only ever receives one stream.

pub mod client;
pub mod proto;
pub mod server;

use std::collections::BTreeMap;

/// Opus runs at 48 kHz; the jam needs the looper at 48 kHz too.
pub const RATE: u32 = 48_000;
/// 5 ms frames.
pub const FRAME: usize = 240;
pub const CHANNELS: usize = 2;
pub const FRAME_SAMPLES: usize = FRAME * CHANNELS;
pub const FRAME_MS: f32 = FRAME as f32 * 1000.0 / RATE as f32;
pub const DEFAULT_PORT: u16 = 22150;
/// Longest Opus packet we send.
pub const MAX_PACKET: usize = 1275;
pub const BITRATE: i32 = 160_000;
/// The most players in one session.
pub const MAX_PLAYERS: usize = 8;

pub type Frame = [f32; FRAME_SAMPLES];

/// Asks the system to wake this thread on time. On macOS, threads that don't
/// say so can have their short sleeps stretched to several milliseconds (timer
/// coalescing), which is far too coarse for 5 ms audio frames.
pub fn timely_thread() {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
        }
        const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
        unsafe {
            pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
        }
    }
}

pub fn encoder() -> opus::Encoder {
    let mut e = opus::Encoder::new(RATE, opus::Channels::Stereo, opus::Application::LowDelay).expect("Opus encoder");
    let _ = e.set_bitrate(opus::Bitrate::Bits(BITRATE));
    let _ = e.set_complexity(6);
    e
}

pub fn decoder() -> opus::Decoder {
    opus::Decoder::new(RATE, opus::Channels::Stereo).expect("Opus decoder")
}

/// What a jitter buffer handed out.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Pulled {
    /// a frame that arrived
    Real,
    /// a frame that never came, made up by Opus from the ones around it
    Concealed,
    /// nothing to play yet (still filling, or the stream stopped)
    Empty,
}

/// Holds incoming frames for a moment so that packets arriving unevenly still
/// play back evenly. It grows when the network is shaky and shrinks again when
/// it settles.
pub struct Jitter {
    packets: BTreeMap<u32, Vec<u8>>,
    next: Option<u32>,
    /// frames to hold before starting to play
    pub target: usize,
    pub underruns: u32,
    pub lost: u32,
    steady_ticks: u32,
    over_ticks: u32,
}

pub const MIN_TARGET: usize = 1;
pub const MAX_TARGET: usize = 20;

impl Default for Jitter {
    fn default() -> Self {
        Self { packets: BTreeMap::new(), next: None, target: 1, underruns: 0, lost: 0, steady_ticks: 0, over_ticks: 0 }
    }
}

/// `a` is before `b`, allowing for the counter wrapping round.
fn before(a: u32, b: u32) -> bool {
    (b.wrapping_sub(a) as i32) > 0
}

impl Jitter {
    pub fn push(&mut self, seq: u32, data: Vec<u8>) {
        if let Some(n) = self.next {
            if before(seq, n) {
                return; // too late
            }
        }
        self.packets.insert(seq, data);
        // something went badly wrong (a long stall): keep only the newest
        while self.packets.len() > MAX_TARGET * 3 {
            let first = *self.packets.keys().next().unwrap();
            self.packets.remove(&first);
            self.next = None;
        }
    }

    pub fn depth(&self) -> usize {
        self.packets.len()
    }

    /// Next frame to play, decoded into `out`.
    pub fn pull(&mut self, dec: &mut opus::Decoder, out: &mut Frame) -> Pulled {
        let next = match self.next {
            Some(n) => n,
            None => {
                if self.packets.len() < self.target {
                    return Pulled::Empty;
                }
                *self.packets.keys().next().unwrap()
            }
        };
        if self.packets.is_empty() {
            // ran dry: wait to refill, and hold a little more from now on
            self.next = None;
            self.underruns += 1;
            self.target = (self.target + 1).min(MAX_TARGET);
            self.steady_ticks = 0;
            return Pulled::Empty;
        }
        // shrink the delay again once things have been steady for a while
        self.steady_ticks += 1;
        if self.steady_ticks > 2000 {
            self.steady_ticks = 0;
            self.target = (self.target - 1).max(MIN_TARGET);
        }
        let mut seq = next;
        // more is waiting than needed (a burst, or a backlog): if that lasts a
        // tenth of a second, skip a frame to catch up
        if self.packets.len() > self.target {
            self.over_ticks += 1;
        } else {
            self.over_ticks = 0;
        }
        if self.over_ticks > 20 || self.packets.len() > self.target + 8 {
            self.over_ticks = 0;
            seq = seq.wrapping_add(1);
            self.packets.remove(&next);
        }
        self.next = Some(seq.wrapping_add(1));
        match self.packets.remove(&seq) {
            Some(data) => match dec.decode_float(&data, out, false) {
                Ok(n) if n == FRAME => Pulled::Real,
                _ => {
                    out.fill(0.0);
                    Pulled::Concealed
                }
            },
            None => {
                self.lost += 1;
                if !matches!(dec.decode_float(&[], out, false), Ok(n) if n == FRAME) {
                    out.fill(0.0);
                }
                Pulled::Concealed
            }
        }
    }
}

/// Keeps a mix from going past full scale without hard clipping.
pub fn soft_limit(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.9 {
        x
    } else {
        let over = a - 0.9;
        x.signum() * (0.9 + 0.1 * (over / (over + 0.1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(seq: u32, enc: &mut opus::Encoder) -> Vec<u8> {
        let mut f = [0.0f32; FRAME_SAMPLES];
        for i in 0..FRAME {
            let t = (seq as usize * FRAME + i) as f32 / RATE as f32;
            let v = (t * 440.0 * std::f32::consts::TAU).sin() * 0.5;
            f[2 * i] = v;
            f[2 * i + 1] = v;
        }
        let mut out = vec![0u8; MAX_PACKET];
        let n = enc.encode_float(&f, &mut out).unwrap();
        out.truncate(n);
        out
    }

    #[test]
    fn plays_in_order_and_fills_gaps() {
        let mut enc = encoder();
        let mut dec = decoder();
        let mut j = Jitter::default();
        let mut out = [0.0; FRAME_SAMPLES];
        assert_eq!(j.pull(&mut dec, &mut out), Pulled::Empty);
        // arrive out of order, with 3 missing
        for s in [1u32, 0, 2, 4, 5] {
            j.push(s, tone(s, &mut enc));
        }
        let got: Vec<Pulled> = (0..6).map(|_| j.pull(&mut dec, &mut out)).collect();
        assert_eq!(got[..5], [Pulled::Real, Pulled::Real, Pulled::Real, Pulled::Concealed, Pulled::Real]);
        assert_eq!(j.lost, 1);
        // frame 5 played, then nothing left: an underrun that raises the target
        assert_eq!(got[5], Pulled::Real);
        assert_eq!(j.pull(&mut dec, &mut out), Pulled::Empty);
        assert_eq!(j.underruns, 1);
        assert_eq!(j.target, 2);
        // a late packet is dropped
        j.push(2, tone(2, &mut enc));
        assert_eq!(j.depth(), 1);
    }

    #[test]
    fn sequence_wraps() {
        assert!(before(u32::MAX, 0));
        assert!(!before(0, u32::MAX));
    }

    #[test]
    fn limiter_stays_in_range() {
        for x in [-5.0f32, -1.0, -0.5, 0.0, 0.5, 0.95, 1.0, 3.0] {
            let y = soft_limit(x);
            assert!(y.abs() < 1.0);
            assert_eq!(y.signum(), if x == 0.0 { 1.0 } else { x.signum() });
        }
        assert_eq!(soft_limit(0.5), 0.5);
    }
}
