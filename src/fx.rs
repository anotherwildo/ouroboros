//! Effects for the input and for each track, in the spirit of the RC-505 and
//! RC-600's input and track FX. Each unit holds the state for every effect
//! (allocated once, when the sample rate is known) and runs the one selected.

use serde::{Deserialize, Serialize};
use std::f32::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FxKind {
    #[default]
    LowPass,
    HighPass,
    BandPass,
    Isolator,
    Phaser,
    Flanger,
    Chorus,
    Tremolo,
    Slicer,
    Delay,
    TapeEcho,
    Reverb,
    BeatRepeat,
    PitchShift,
    Octave,
    Distortion,
    LoFi,
    Compressor,
}

impl FxKind {
    pub const ALL: [FxKind; 18] = [
        FxKind::LowPass, FxKind::HighPass, FxKind::BandPass, FxKind::Isolator, FxKind::Phaser,
        FxKind::Flanger, FxKind::Chorus, FxKind::Tremolo, FxKind::Slicer, FxKind::Delay,
        FxKind::TapeEcho, FxKind::Reverb, FxKind::BeatRepeat, FxKind::PitchShift, FxKind::Octave,
        FxKind::Distortion, FxKind::LoFi, FxKind::Compressor,
    ];

    pub fn name(self) -> &'static str {
        match self {
            FxKind::LowPass => "Low-pass filter",
            FxKind::HighPass => "High-pass filter",
            FxKind::BandPass => "Band-pass filter",
            FxKind::Isolator => "Isolator",
            FxKind::Phaser => "Phaser",
            FxKind::Flanger => "Flanger",
            FxKind::Chorus => "Chorus",
            FxKind::Tremolo => "Tremolo",
            FxKind::Slicer => "Slicer",
            FxKind::Delay => "Delay",
            FxKind::TapeEcho => "Tape echo",
            FxKind::Reverb => "Reverb",
            FxKind::BeatRepeat => "Beat repeat",
            FxKind::PitchShift => "Pitch shift",
            FxKind::Octave => "Octave",
            FxKind::Distortion => "Distortion",
            FxKind::LoFi => "Lo-fi",
            FxKind::Compressor => "Compressor",
        }
    }

    /// Labels for the two knobs.
    pub fn knobs(self) -> (&'static str, &'static str) {
        match self {
            FxKind::LowPass | FxKind::HighPass | FxKind::BandPass => ("Cutoff", "Resonance"),
            FxKind::Isolator => ("Low/Mid/High", "Depth"),
            FxKind::Phaser | FxKind::Flanger | FxKind::Chorus => ("Rate", "Depth"),
            FxKind::Tremolo => ("Rate (beats)", "Depth"),
            FxKind::Slicer => ("Pattern", "Depth"),
            FxKind::Delay | FxKind::TapeEcho => ("Time (beats)", "Feedback"),
            FxKind::Reverb => ("Size", "Tone"),
            FxKind::BeatRepeat => ("Length (beats)", "Hold"),
            FxKind::PitchShift => ("Semitones", "Grain"),
            FxKind::Octave => ("Down 1/2", "Level"),
            FxKind::Distortion => ("Drive", "Tone"),
            FxKind::LoFi => ("Bits", "Rate"),
            FxKind::Compressor => ("Sustain", "Attack"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FxSettings {
    pub on: bool,
    pub kind: FxKind,
    pub a: f32,
    pub b: f32,
    pub mix: f32,
}

impl Default for FxSettings {
    fn default() -> Self {
        Self { on: false, kind: FxKind::LowPass, a: 0.5, b: 0.3, mix: 1.0 }
    }
}

/// A pair of one-pole/state-variable filters per channel.
#[derive(Default, Clone, Copy)]
struct Svf {
    ic1: [f32; 2],
    ic2: [f32; 2],
}

impl Svf {
    /// Returns (low, band, high) for channel `c`.
    #[inline]
    fn run(&mut self, c: usize, x: f32, g: f32, k: f32) -> (f32, f32, f32) {
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        let v3 = x - self.ic2[c];
        let v1 = a1 * self.ic1[c] + a2 * v3;
        let v2 = self.ic2[c] + a2 * self.ic1[c] + a3 * v3;
        self.ic1[c] = 2.0 * v1 - self.ic1[c];
        self.ic2[c] = 2.0 * v2 - self.ic2[c];
        (v2, v1, x - k * v1 - v2)
    }
}

struct Ring {
    buf: Vec<f32>, // interleaved stereo
    w: usize,
}

impl Ring {
    fn new(frames: usize) -> Self {
        Self { buf: vec![0.0; frames.max(4) * 2], w: 0 }
    }
    fn frames(&self) -> usize {
        self.buf.len() / 2
    }
    fn push(&mut self, l: f32, r: f32) {
        self.buf[self.w * 2] = l;
        self.buf[self.w * 2 + 1] = r;
        self.w = (self.w + 1) % self.frames();
    }
    /// Read `d` frames back (fractional), channel c.
    fn tap(&self, d: f32, c: usize) -> f32 {
        let n = self.frames();
        let d = d.clamp(1.0, n as f32 - 2.0);
        let pos = self.w as f32 - d;
        let pos = if pos < 0.0 { pos + n as f32 } else { pos };
        let i = pos as usize;
        let f = pos - i as f32;
        let a = self.buf[(i % n) * 2 + c];
        let b = self.buf[((i + 1) % n) * 2 + c];
        a + (b - a) * f
    }
    fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}

struct Comb {
    buf: Vec<f32>,
    i: usize,
    store: f32,
}
impl Comb {
    fn new(n: usize) -> Self {
        Self { buf: vec![0.0; n.max(1)], i: 0, store: 0.0 }
    }
    #[inline]
    fn run(&mut self, x: f32, fb: f32, damp: f32) -> f32 {
        let y = self.buf[self.i];
        self.store = y * (1.0 - damp) + self.store * damp;
        self.buf[self.i] = x + self.store * fb;
        self.i = (self.i + 1) % self.buf.len();
        y
    }
}
struct Allpass {
    buf: Vec<f32>,
    i: usize,
}
impl Allpass {
    fn new(n: usize) -> Self {
        Self { buf: vec![0.0; n.max(1)], i: 0 }
    }
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let b = self.buf[self.i];
        self.buf[self.i] = x + b * 0.5;
        self.i = (self.i + 1) % self.buf.len();
        b - x
    }
}

pub struct FxUnit {
    sr: f32,
    svf: Svf,
    svf2: Svf,
    ap: [[f32; 2]; 6], // phaser all-pass states (x1) per stage per channel
    ap_y: [[f32; 2]; 6],
    lfo: f32,
    delay: Ring,
    echo_lp: [f32; 2],
    combs: Vec<Comb>,  // 8 per channel
    alls: Vec<Allpass>, // 4 per channel
    rep: Ring,
    rep_len: usize,
    rep_pos: usize,
    rep_start: usize,
    rep_active: bool,
    grain: Ring,
    gphase: f32,
    oct_flip: [f32; 2],
    oct_prev: [f32; 2],
    oct_div: [bool; 2],
    oct_div2: [bool; 2],
    oct_lp: [f32; 2],
    crush_hold: [f32; 2],
    crush_ctr: f32,
    env: f32,
    last_kind: Option<FxKind>,
}

impl FxUnit {
    pub fn new(sr: f32) -> Self {
        let s = sr / 44100.0;
        let tun = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
        let mut combs = vec![];
        for c in 0..2 {
            for t in tun {
                combs.push(Comb::new(((t + c * 23) as f32 * s) as usize));
            }
        }
        let mut alls = vec![];
        for c in 0..2 {
            for t in [556, 441, 341, 225] {
                alls.push(Allpass::new(((t + c * 23) as f32 * s) as usize));
            }
        }
        Self {
            sr,
            svf: Svf::default(),
            svf2: Svf::default(),
            ap: [[0.0; 2]; 6],
            ap_y: [[0.0; 2]; 6],
            lfo: 0.0,
            delay: Ring::new((sr * 4.0) as usize),
            echo_lp: [0.0; 2],
            combs,
            alls,
            rep: Ring::new((sr * 4.0) as usize),
            rep_len: 1,
            rep_pos: 0,
            rep_start: 0,
            rep_active: false,
            grain: Ring::new((sr * 0.5) as usize),
            gphase: 0.0,
            oct_flip: [1.0; 2],
            oct_prev: [0.0; 2],
            oct_div: [false; 2],
            oct_div2: [false; 2],
            oct_lp: [0.0; 2],
            crush_hold: [0.0; 2],
            crush_ctr: 0.0,
            env: 0.0,
            last_kind: None,
        }
    }

    pub fn reset(&mut self) {
        self.svf = Svf::default();
        self.svf2 = Svf::default();
        self.ap = [[0.0; 2]; 6];
        self.ap_y = [[0.0; 2]; 6];
        self.delay.clear();
        self.rep.clear();
        self.grain.clear();
        self.rep_active = false;
        for c in &mut self.combs {
            c.buf.fill(0.0);
            c.store = 0.0;
        }
        for a in &mut self.alls {
            a.buf.fill(0.0);
        }
        self.env = 0.0;
    }

    /// Process a stereo block in place. `tempo` in BPM and `beat` is the
    /// position (in beats) at the start of the block, for synced effects.
    pub fn process(&mut self, s: &FxSettings, l: &mut [f32], r: &mut [f32], tempo: f64, beat: f64) {
        if !s.on {
            if self.last_kind.is_some() {
                self.last_kind = None;
                self.reset();
            }
            return;
        }
        if self.last_kind != Some(s.kind) {
            self.reset();
            self.last_kind = Some(s.kind);
        }
        let sr = self.sr;
        let n = l.len();
        let spb = (sr as f64 * 60.0 / tempo.max(20.0)) as f32; // samples per beat
        let bps = 1.0 / spb as f64;
        let (a, b, mix) = (s.a.clamp(0.0, 1.0), s.b.clamp(0.0, 1.0), s.mix.clamp(0.0, 1.0));
        for i in 0..n {
            let (xl, xr) = (l[i], r[i]);
            let beat_i = beat + i as f64 * bps;
            let (yl, yr) = match s.kind {
                FxKind::LowPass | FxKind::HighPass | FxKind::BandPass => {
                    let fc = 30.0 * (18000.0f32 / 30.0).powf(a);
                    let g = (PI * fc.min(sr * 0.45) / sr).tan();
                    let k = 2.0 - 1.95 * b;
                    let ol = self.svf.run(0, xl, g, k);
                    let or = self.svf.run(1, xr, g, k);
                    match s.kind {
                        FxKind::LowPass => (ol.0, or.0),
                        FxKind::HighPass => (ol.2, or.2),
                        _ => (ol.1 * k, or.1 * k),
                    }
                }
                FxKind::Isolator => {
                    // a picks the band to cut (low/mid/high), b how much
                    let g1 = (PI * 250.0 / sr).tan();
                    let g2 = (PI * 3500.0 / sr).tan();
                    let mut out = [0.0; 2];
                    for (c, x) in [xl, xr].into_iter().enumerate() {
                        let (lo, _, rest) = self.svf.run(c, x, g1, 1.4);
                        let (mid, _, hi) = self.svf2.run(c, rest, g2, 1.4);
                        let cut = 1.0 - b;
                        let (gl, gm, gh) = if a < 0.34 { (cut, 1.0, 1.0) } else if a < 0.67 { (1.0, cut, 1.0) } else { (1.0, 1.0, cut) };
                        out[c] = lo * gl + mid * gm + hi * gh;
                    }
                    (out[0], out[1])
                }
                FxKind::Phaser => {
                    self.lfo = (self.lfo + (0.05 + a * 4.0) / sr).fract();
                    let m = 0.5 + 0.5 * (2.0 * PI * self.lfo).sin();
                    let fc = 200.0 + m * b * 3000.0;
                    let t = (PI * fc / sr).tan();
                    let coef = (t - 1.0) / (t + 1.0);
                    let mut out = [xl, xr];
                    for c in 0..2 {
                        let mut x = out[c];
                        for st in 0..6 {
                            let y = coef * x + self.ap[st][c] - coef * self.ap_y[st][c];
                            self.ap[st][c] = x;
                            self.ap_y[st][c] = y;
                            x = y;
                        }
                        out[c] = 0.5 * (out[c] + x);
                    }
                    (out[0], out[1])
                }
                FxKind::Flanger | FxKind::Chorus => {
                    let (base, depth, fb) = if s.kind == FxKind::Flanger {
                        (0.001, 0.004 * b, 0.6)
                    } else {
                        (0.012, 0.008 * b, 0.0)
                    };
                    self.lfo = (self.lfo + (0.05 + a * 3.0) / sr).fract();
                    let ph = 2.0 * PI * self.lfo;
                    let dl = (base + depth * (0.5 + 0.5 * ph.sin())) * sr;
                    let dr = (base + depth * (0.5 + 0.5 * (ph + PI / 2.0).sin())) * sr;
                    let wl = self.delay.tap(dl, 0);
                    let wr = self.delay.tap(dr, 1);
                    self.delay.push(xl + wl * fb, xr + wr * fb);
                    (0.7 * (xl + wl), 0.7 * (xr + wr))
                }
                FxKind::Tremolo => {
                    let beats = [0.25, 0.5, 1.0, 2.0][((a * 3.99) as usize).min(3)];
                    let ph = (beat_i / beats).fract() as f32;
                    let g = 1.0 - b * (0.5 + 0.5 * (2.0 * PI * ph).cos());
                    (xl * g, xr * g)
                }
                FxKind::Slicer => {
                    // 16th-note gate patterns
                    const PATS: [u16; 8] = [
                        0b1010_1010_1010_1010, 0b1101_1011_0110_1101, 0b1111_0000_1111_0000,
                        0b1001_0010_0100_1001, 0b1110_1110_1110_1010, 0b1011_0101_1011_0110,
                        0b1000_1000_1000_1000, 0b1100_1101_1001_1111,
                    ];
                    let p = PATS[((a * 7.99) as usize).min(7)];
                    let step16 = (beat_i * 4.0).rem_euclid(16.0);
                    let st = step16 as u32;
                    let within = (step16.fract()) as f32;
                    let on = (p >> (15 - st)) & 1 == 1;
                    let env = if on { if within < 0.02 { within / 0.02 } else if within > 0.85 { (1.0 - within) / 0.15 } else { 1.0 } } else { 0.0 };
                    let g = 1.0 - b + b * env;
                    (xl * g, xr * g)
                }
                FxKind::Delay | FxKind::TapeEcho => {
                    let beats = [0.25, 1.0 / 3.0, 0.5, 0.75, 1.0, 1.5, 2.0][((a * 6.99) as usize).min(6)];
                    let d = (beats * spb).min(self.delay.frames() as f32 - 4.0);
                    let wobble = if s.kind == FxKind::TapeEcho {
                        self.lfo = (self.lfo + 0.6 / sr).fract();
                        1.0 + 0.002 * (2.0 * PI * self.lfo).sin()
                    } else {
                        1.0
                    };
                    let mut wl = self.delay.tap(d * wobble, 0);
                    let mut wr = self.delay.tap(d * wobble, 1);
                    let fb = b * 0.95;
                    if s.kind == FxKind::TapeEcho {
                        self.echo_lp[0] += 0.25 * (wl - self.echo_lp[0]);
                        self.echo_lp[1] += 0.25 * (wr - self.echo_lp[1]);
                        wl = (self.echo_lp[0] * 1.2).tanh();
                        wr = (self.echo_lp[1] * 1.2).tanh();
                        self.delay.push(xl + wl * fb, xr + wr * fb);
                        (xl + wl, xr + wr)
                    } else {
                        // ping-pong
                        self.delay.push(xl + wr * fb, xr + wl * fb);
                        (xl + wl, xr + wr)
                    }
                }
                FxKind::Reverb => {
                    let fb = 0.7 + 0.28 * a;
                    let damp = 0.05 + 0.6 * (1.0 - b);
                    let inp = (xl + xr) * 0.015;
                    let mut out = [0.0; 2];
                    for c in 0..2 {
                        let mut acc = 0.0;
                        for k in 0..8 {
                            acc += self.combs[c * 8 + k].run(inp, fb, damp);
                        }
                        for k in 0..4 {
                            acc = self.alls[c * 4 + k].run(acc);
                        }
                        out[c] = acc;
                    }
                    (xl + out[0], xr + out[1])
                }
                FxKind::BeatRepeat => {
                    // Repeats the last slice heard at each boundary; with Hold
                    // (b > 0.5) it keeps repeating the same slice.
                    let beats: f64 = [0.125, 0.25, 0.5, 1.0][((a * 3.99) as usize).min(3)];
                    let n = self.rep.frames();
                    let len = ((beats as f32 * spb) as usize).clamp(16, n / 2);
                    let at_boundary = (beat_i / beats).fract() < bps / beats;
                    let hold = b > 0.5;
                    if !(hold && self.rep_active) {
                        self.rep.push(xl, xr);
                    }
                    if (!self.rep_active || (at_boundary && !hold)) && at_boundary {
                        self.rep_active = true;
                        self.rep_len = len;
                        self.rep_pos = 0;
                        self.rep_start = (self.rep.w + n - len) % n;
                    }
                    if self.rep_active {
                        let i = (self.rep_start + self.rep_pos) % n;
                        self.rep_pos = (self.rep_pos + 1) % self.rep_len;
                        (self.rep.buf[i * 2], self.rep.buf[i * 2 + 1])
                    } else {
                        (xl, xr)
                    }
                }
                FxKind::PitchShift => {
                    let semis = (a * 24.0 - 12.0).round();
                    let ratio = 2f32.powf(semis / 12.0);
                    let win = (0.03 + 0.12 * b) * sr;
                    self.grain.push(xl, xr);
                    self.gphase = (self.gphase + (1.0 - ratio) / win).rem_euclid(1.0);
                    let p2 = (self.gphase + 0.5).fract();
                    let g1 = (PI * self.gphase).sin();
                    let g2 = (PI * p2).sin();
                    let d1 = 2.0 + self.gphase * win;
                    let d2 = 2.0 + p2 * win;
                    (
                        self.grain.tap(d1, 0) * g1 + self.grain.tap(d2, 0) * g2,
                        self.grain.tap(d1, 1) * g1 + self.grain.tap(d2, 1) * g2,
                    )
                }
                FxKind::Octave => {
                    // analog-style octave divider (flip-flop on zero crossings)
                    let two = a > 0.5;
                    let mut out = [0.0; 2];
                    for (c, x) in [xl, xr].into_iter().enumerate() {
                        self.oct_lp[c] += 0.02 * (x - self.oct_lp[c]);
                        let v = self.oct_lp[c];
                        if self.oct_prev[c] <= 0.0 && v > 0.0 {
                            self.oct_div[c] = !self.oct_div[c];
                            if self.oct_div[c] {
                                self.oct_div2[c] = !self.oct_div2[c];
                            }
                        }
                        self.oct_prev[c] = v;
                        let sq = if two { self.oct_div2[c] } else { self.oct_div[c] };
                        self.oct_flip[c] = if sq { 1.0 } else { -1.0 };
                        out[c] = x + b * 1.5 * v.abs() * self.oct_flip[c] * 2.0;
                    }
                    (out[0], out[1])
                }
                FxKind::Distortion => {
                    let drive = 1.0 + a * 40.0;
                    let g = (PI * (800.0 + b * 9000.0) / sr).tan();
                    let dl = (xl * drive).tanh() * 0.6;
                    let dr = (xr * drive).tanh() * 0.6;
                    (self.svf.run(0, dl, g, 1.4).0, self.svf.run(1, dr, g, 1.4).0)
                }
                FxKind::LoFi => {
                    let bits = 2.0 + (1.0 - a) * 14.0;
                    let q = 2f32.powf(bits - 1.0);
                    let hold = 1.0 + b * 30.0;
                    self.crush_ctr += 1.0;
                    if self.crush_ctr >= hold {
                        self.crush_ctr -= hold;
                        self.crush_hold = [(xl * q).round() / q, (xr * q).round() / q];
                    }
                    (self.crush_hold[0], self.crush_hold[1])
                }
                FxKind::Compressor => {
                    let lvl = xl.abs().max(xr.abs());
                    let att = (-1.0 / ((0.0005 + 0.03 * b) * sr)).exp();
                    let rel = (-1.0 / (0.15 * sr)).exp();
                    let c = if lvl > self.env { att } else { rel };
                    self.env = lvl + c * (self.env - lvl);
                    let thr = 0.5 - 0.47 * a;
                    let gain = if self.env > thr { (thr / self.env).powf(0.75) } else { 1.0 };
                    let makeup = 1.0 + a * 2.5;
                    (xl * gain * makeup, xr * gain * makeup)
                }
            };
            l[i] = xl + (yl - xl) * mix;
            r[i] = xr + (yr - xr) * mix;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_effect_stays_finite() {
        for k in FxKind::ALL {
            let mut u = FxUnit::new(48000.0);
            let s = FxSettings { on: true, kind: k, a: 0.7, b: 0.8, mix: 1.0 };
            let mut l: Vec<f32> = (0..48000).map(|i| (i as f32 * 0.05).sin() * 0.8).collect();
            let mut r = l.clone();
            for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
                u.process(&s, cl, cr, 120.0, 0.0);
            }
            assert!(l.iter().chain(r.iter()).all(|x| x.is_finite() && x.abs() < 20.0), "{k:?}");
        }
    }
}
