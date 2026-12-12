//! The sequencer, voices and the MPD218 controls. A port of BeatPad's
//! `engine.py` and `controller.py`, with the clock driven by the host:
//! step g starts at beat g/4 (plus swing on the off-steps), so BeatPad
//! always lines up with the bars in Bitwig.

use super::model::*;
use super::sounds::{self, Sound, SR};
use std::collections::HashSet;

const MAX_VOICES: usize = 64;
const FLAM_SEC: f64 = 0.018;
const FADE_SEC: f64 = 0.002;
/// How long MIDI-out notes are held.
const NOTE_LEN_SEC: f64 = 0.05;
/// A host position this far (in beats) from where we expected means the
/// playhead jumped (a loop, or the user moved it).
const JUMP_TOL: f64 = 0.02;

/// Bank C pads 13–16 (0-based).
pub const PAD_PLAY: usize = 12;
pub const PAD_REC: usize = 13;
pub const PAD_FILL: usize = 14;
pub const PAD_SHIFT: usize = 15;

struct Voice {
    inst: usize,
    buf: Sound,
    delay: i64,             // samples until it starts
    u: f64,                 // position, in 48 kHz samples of the tuned sound
    du: f64,                // advance per output sample
    ratio: f64,             // tuning: read speed through the raw sound
    u_end: f64,
    fade_from: f64,         // decay fade starts here
    gl: f32,
    gr: f32,
    choke_in: Option<i64>,  // samples until a choke fade begins
    fade_left: Option<u32>, // choke fade in progress
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Midi {
    On(u8, u8),
    Off(u8),
}

pub struct Engine {
    pub p: Project,
    pub sounds: Vec<Sound>,
    voices: Vec<Voice>,
    sr: f64,
    // sequencer state (same meaning as in engine.py)
    pub recording: bool,
    pub step: usize,
    pub tick: usize,
    pub last_tick: usize,
    pub next_step: usize,
    pub queued_pattern: Option<usize>,
    pub chain_pos: usize,
    pub fill_held: bool,
    pub fill_req: bool,
    pub in_fill: bool,
    pub main_pattern: usize,
    skip: HashSet<(usize, usize)>,
    rng: u64,
    // clock
    pub running: bool,
    pub host_playing: bool,
    pub internal_play: bool,
    internal_ppq: f64,
    expected_ppq: f64,
    next_g: i64,
    pub tempo: f64,
    // MIDI out, in samples from the start of the current block
    pending: Vec<(i64, Midi)>,
    // controller state
    pub selected: usize,
    pub page: usize,
    pub bank: usize,
    pub clipboard: Option<Pattern>,
    shift: bool,
    shift_used: bool,
    /// Bumped on every hit of each sound, so the screen can flash it.
    pub hits: [u32; N_INST],
    pub status: Option<String>,
}

impl Engine {
    pub fn new(p: Project) -> Self {
        let sounds = compute_sounds(&p.kit);
        let bank = p.current / BANK_SIZE;
        Self {
            p, sounds, voices: Vec::with_capacity(MAX_VOICES + 8), sr: SR,
            recording: false, step: 0, tick: 0, last_tick: 0, next_step: 0,
            queued_pattern: None, chain_pos: 0, fill_held: false, fill_req: false,
            in_fill: false, main_pattern: 0, skip: HashSet::new(), rng: 0x2545F4914F6CDD1D,
            running: false, host_playing: false, internal_play: false, internal_ppq: 0.0,
            expected_ppq: f64::NAN, next_g: 0, tempo: 120.0, pending: Vec::with_capacity(256),
            selected: 0, page: 0, bank, clipboard: None, shift: false, shift_used: false,
            hits: [0; N_INST], status: None,
        }
    }

    pub fn set_sample_rate(&mut self, sr: f64) {
        self.sr = sr;
        self.voices.clear();
        self.pending.clear();
    }

    pub fn reset(&mut self) {
        self.voices.clear();
        self.pending.clear();
        self.running = false;
        self.expected_ppq = f64::NAN;
    }

    /// Swap in a new project (and its sounds, worked out beforehand).
    pub fn set_project(&mut self, p: Project, sounds: Vec<Sound>) {
        self.p = p;
        self.sounds = sounds;
        self.selected = self.selected.min(N_INST - 1);
        self.bank = self.p.current / BANK_SIZE;
        self.in_fill = false;
        self.fill_req = false;
        self.queued_pattern = None;
        self.expected_ppq = f64::NAN; // re-sync the position
    }

    pub fn pattern(&self) -> &Pattern {
        &self.p.patterns[self.p.current]
    }

    pub fn pattern_mut(&mut self) -> &mut Pattern {
        let c = self.p.current;
        &mut self.p.patterns[c]
    }

    pub fn track_step(&self, i: usize) -> usize {
        self.last_tick % self.pattern().length_of(i)
    }

    // -------------------------------------------------------- transport
    pub fn queue_pattern(&mut self, n: usize) {
        let n = n.min(N_PATTERNS - 1);
        if self.running {
            self.queued_pattern = Some(n);
        } else {
            self.p.current = n;
        }
    }

    pub fn fill_press(&mut self) {
        self.fill_held = true;
        if self.running && !self.in_fill {
            self.fill_req = true;
        }
    }

    pub fn fill_release(&mut self) {
        self.fill_held = false;
    }

    fn stopped(&mut self) {
        self.running = false;
        self.recording = false;
        if self.in_fill {
            self.p.current = self.main_pattern;
        }
        self.in_fill = false;
        self.fill_req = false;
        if let Some(q) = self.queued_pattern.take() {
            self.p.current = q;
        }
    }

    fn step_start(&self, g: i64) -> f64 {
        let sw = self.p.swing.clamp(0.0, 0.5) as f64;
        g as f64 * 0.25 + if g.rem_euclid(2) == 1 { sw * 0.25 } else { 0.0 }
    }

    /// The playhead jumped to beat `ppq`: work out where in the pattern (or
    /// song) that is.
    fn relocate(&mut self, ppq: f64) {
        let mut g = (ppq * 4.0).floor() as i64 - 1;
        while self.step_start(g) < ppq - 1e-9 {
            g += 1;
        }
        self.next_g = g;
        if self.in_fill {
            self.p.current = self.main_pattern;
            self.in_fill = false;
        }
        self.fill_req = false;
        if let Some(q) = self.queued_pattern.take() {
            self.p.current = q;
        }
        let gs = g.max(0) as usize;
        if self.p.song_mode && !self.p.chain.is_empty() {
            let total: usize = self.p.chain.iter().map(|&c| self.p.patterns[c].length).sum();
            let mut r = gs % total.max(1);
            for (k, &c) in self.p.chain.iter().enumerate() {
                let len = self.p.patterns[c].length;
                if r < len {
                    self.chain_pos = k;
                    self.p.current = c;
                    break;
                }
                r -= len;
            }
            self.next_step = r;
        } else {
            self.next_step = gs % self.pattern().length;
        }
        self.tick = self.next_step;
        self.last_tick = self.tick;
        self.skip.clear();
    }

    fn advance_bar(&mut self) -> bool {
        let before = self.p.current;
        if self.in_fill {
            if self.fill_held {
                return false;
            }
            self.in_fill = false;
            self.p.current = self.main_pattern;
        } else if self.fill_req {
            self.fill_req = false;
            let f = self.pattern().fill;
            if f >= 0 && (f as usize) < N_PATTERNS && f as usize != self.p.current {
                self.main_pattern = self.p.current;
                self.p.current = f as usize;
                self.in_fill = true;
                return true;
            }
        }
        if let Some(q) = self.queued_pattern.take() {
            self.p.current = q;
        } else if self.p.song_mode && !self.p.chain.is_empty() {
            self.chain_pos = (self.chain_pos + 1) % self.p.chain.len();
            self.p.current = self.p.chain[self.chain_pos];
        }
        self.p.current != before
    }

    fn random(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64
    }

    fn audible(&self, i: usize) -> bool {
        let kit = &self.p.kit;
        if kit.iter().any(|k| k.solo) {
            kit[i].solo
        } else {
            !kit[i].mute
        }
    }

    // ----------------------------------------------------------- voices
    fn trigger(&mut self, i: usize, vel: u8, offset: i64, lock: Option<Lock>, boost: f32) {
        let inst = &self.p.kit[i];
        if inst.choke != 0 {
            let group = inst.choke;
            for v in self.voices.iter_mut() {
                if v.inst != i && self.p.kit[v.inst].choke == group && v.delay <= offset && v.choke_in.is_none() {
                    v.choke_in = Some(offset);
                }
            }
        }
        let lk = lock.unwrap_or_default();
        let tune = (inst.tune + lk.tune) as f64;
        let decay = lk.decay.unwrap_or(inst.decay).clamp(0.05, 1.0) as f64;
        let buf = self.sounds[i].clone();
        let ratio = 2f64.powf(tune / 12.0);
        let full = if tune.abs() > 1e-3 { (buf.len() as f64 / ratio).floor().max(1.0) } else { buf.len() as f64 };
        let (u_end, fade_from) = if decay < 0.999 {
            let n = (full * decay).floor().max(64.0);
            let f = (n * 0.35).floor().max(32.0);
            (n, n - f)
        } else {
            (full, f64::INFINITY)
        };
        let g = inst.level * (vel as f32 / 127.0).powf(1.4) * boost;
        let ang = (inst.pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::PI / 4.0;
        self.voices.push(Voice {
            inst: i, buf, delay: offset.max(0), u: 0.0, du: SR / self.sr, ratio, u_end, fade_from,
            gl: g * ang.cos() * 1.41, gr: g * ang.sin() * 1.41, choke_in: None, fade_left: None,
        });
        if self.voices.len() > MAX_VOICES {
            self.voices.remove(0);
        }
        let note = inst.midi_note.min(127);
        let v = ((vel as f32 * boost) as u32).clamp(1, 127) as u8;
        self.pending.push((offset, Midi::On(note, v)));
        self.pending.push((offset + (NOTE_LEN_SEC * self.sr) as i64, Midi::Off(note)));
        self.hits[i] = self.hits[i].wrapping_add(1);
    }

    fn fire(&mut self, offset: i64, step_len: f64) {
        let c = self.p.current;
        let boost = if self.p.patterns[c].accent[self.step] {
            1.0 + self.p.accent_amount.clamp(0.0, 1.0)
        } else {
            1.0
        };
        for i in 0..N_INST {
            let pat = &self.p.patterns[c];
            let s = self.tick % pat.length_of(i);
            let vel = pat.steps[i][s];
            if vel == 0 {
                continue;
            }
            let lock = pat.locks.get(&(i, s)).copied();
            if self.skip.remove(&(i, s)) || !self.audible(i) {
                continue;
            }
            let Some(lk) = lock else {
                self.trigger(i, vel, offset, None, boost);
                continue;
            };
            if lk.prob < 100.0 && self.random() * 100.0 >= lk.prob as f64 {
                continue;
            }
            let n = lk.ratchet.clamp(1, MAX_RATCHET);
            for k in 0..n {
                let mut at = offset + (k as f64 * step_len / n as f64) as i64;
                let v = if k == 0 { vel } else { ((vel as f32 * (0.9 - 0.08 * k as f32)) as u8).max(1) };
                if k == 0 && lk.flam {
                    self.trigger(i, ((vel as f32 * 0.55) as u8).max(1), at, Some(lk), boost);
                    at += (FLAM_SEC * self.sr) as i64;
                }
                self.trigger(i, v, at, Some(lk), boost);
            }
        }
    }

    fn do_step(&mut self, offset: i64, step_len: f64) {
        if self.next_step >= self.pattern().length {
            self.next_step = 0;
            if self.advance_bar() {
                self.tick = 0;
            }
        }
        self.step = self.next_step;
        self.last_tick = self.tick;
        self.fire(offset, step_len);
        self.next_step += 1;
        self.tick += 1;
    }

    // ------------------------------------------------------ pads & knobs
    /// A pad or note played live (offset: samples into the block).
    pub fn hit(&mut self, inst: usize, vel: u8, offset: i64, at_ppq: Option<f64>) {
        self.trigger(inst, vel, offset, None, 1.0);
        if self.running && self.recording {
            self.record(inst, vel, at_ppq);
        }
    }

    fn record(&mut self, inst: usize, vel: u8, at: Option<f64>) {
        let prev = self.step_start(self.next_g - 1);
        let next = self.step_start(self.next_g);
        let t = at.unwrap_or(prev);
        let c = self.p.current;
        let len = self.p.patterns[c].length_of(inst);
        let s = if next - t > (next - prev) / 2.0 {
            self.last_tick % len
        } else {
            let s = self.tick % len;
            self.skip.insert((inst, s));
            s
        };
        self.p.patterns[c].steps[inst][s] = vel.clamp(1, 127);
    }

    pub fn toggle_step(&mut self, inst: usize, step: usize, vel: u8) {
        let pat = self.pattern_mut();
        if step >= pat.length_of(inst) {
            return;
        }
        let v = if pat.steps[inst][step] > 0 { 0 } else { vel };
        pat.set_step(inst, step, v);
    }

    pub fn note_on(&mut self, note: u8, vel: u8, offset: i64, at_ppq: Option<f64>) {
        let (a, b, c) = (self.p.bank_a as i32, self.p.bank_b as i32, self.p.bank_c as i32);
        let n = note as i32;
        if (0..16).contains(&(n - a)) {
            let i = (n - a) as usize;
            self.hit(i, vel, offset, at_ppq);
            self.selected = i;
        } else if (0..16).contains(&(n - b)) {
            let step = self.page * 16 + (n - b) as usize;
            self.toggle_step(self.selected, step, DEFAULT_VEL);
        } else if (0..16).contains(&(n - c)) {
            self.bank_c((n - c) as usize);
        }
    }

    pub fn note_off(&mut self, note: u8) {
        let n = note as i32 - self.p.bank_c as i32;
        if n == PAD_FILL as i32 {
            self.fill_release();
        } else if n == PAD_SHIFT as i32 {
            self.shift = false;
        }
    }

    pub fn toggle_play(&mut self) {
        self.internal_play = !self.internal_play;
        if self.internal_play && !self.host_playing {
            self.internal_ppq = 0.0;
        }
    }

    fn bank_c(&mut self, n: usize) {
        if self.shift && n != PAD_SHIFT {
            self.shift_used = true;
            self.shifted(n);
        } else if n < 12 {
            self.queue_pattern(self.bank * BANK_SIZE + n);
        } else if n == PAD_PLAY {
            self.toggle_play();
        } else if n == PAD_REC {
            self.recording = !self.recording;
            if self.recording && !self.running && !self.host_playing {
                self.internal_play = true;
                self.internal_ppq = 0.0;
            }
        } else if n == PAD_FILL {
            self.fill_press();
        } else if n == PAD_SHIFT {
            self.shift = true;
            self.shift_used = false;
        }
    }

    fn shifted(&mut self, n: usize) {
        match n {
            0..=3 => self.bank = n,
            4 => self.copy(),
            5 => {
                self.paste();
            }
            6 => {
                let s = self.selected;
                self.pattern_mut().clear_track(s);
            }
            7 => {
                self.pattern_mut().double();
            }
            8..=11 => self.queue_pattern(self.bank * BANK_SIZE + 12 + n - 8),
            _ => {}
        }
    }

    pub fn copy(&mut self) {
        self.clipboard = Some(self.pattern().clone());
        self.status = Some("Pattern copied".into());
    }

    pub fn paste(&mut self) -> bool {
        match self.clipboard.clone() {
            Some(c) => {
                self.pattern_mut().copy_from(&c);
                true
            }
            None => {
                self.status = Some("Nothing copied yet".into());
                false
            }
        }
    }

    /// Knobs 2–5 of the MPD218: swing, and the selected sound's level, tune
    /// and decay. (Tempo comes from the host, and volume is the plugin's
    /// Master parameter.)
    pub fn cc(&mut self, cc: u8, val: u8) {
        let Some(k) = self.p.knob_ccs.iter().position(|&c| c == cc) else { return };
        let x = val as f32 / 127.0;
        let sel = self.selected;
        let inst = &mut self.p.kit[sel];
        match k {
            1 => self.p.swing = (x * 0.5 * 1000.0).round() / 1000.0,
            2 => inst.level = (x * 1.5 * 100.0).round() / 100.0,
            3 => inst.tune = (-12.0 + x * 24.0).round(),
            4 => inst.decay = ((0.1 + 0.9 * x) * 100.0).round() / 100.0,
            _ => {}
        }
    }

    // ----------------------------------------------------------- render
    /// Render one block. `host`: (playing, position in beats, tempo).
    pub fn process(&mut self, out_l: &mut [f32], out_r: &mut [f32], host: (bool, Option<f64>, f64), master: f32) {
        let n = out_l.len();
        let (hp, ppq, tempo) = host;
        self.tempo = tempo.clamp(20.0, 999.0);
        if hp && !self.host_playing {
            self.internal_play = false; // the host took over
        }
        self.host_playing = hp;
        let bps = self.tempo / 60.0 / self.sr;
        let p0 = if hp {
            ppq
        } else if self.internal_play {
            Some(self.internal_ppq)
        } else {
            None
        };
        match p0 {
            Some(p0) => {
                if !self.running || !((p0 - self.expected_ppq).abs() <= JUMP_TOL) {
                    self.relocate(p0);
                }
                self.running = true;
                let p1 = p0 + n as f64 * bps;
                loop {
                    let t = self.step_start(self.next_g);
                    if t >= p1 {
                        break;
                    }
                    let offset = ((t - p0) / bps + 1e-6).max(0.0) as i64;
                    let len = (self.step_start(self.next_g + 1) - t) / bps;
                    self.do_step(offset.min(n as i64 - 1), len);
                    self.next_g += 1;
                }
                self.expected_ppq = p1;
                if !hp {
                    self.internal_ppq = p1;
                }
            }
            None => {
                if self.running {
                    self.stopped();
                }
            }
        }
        self.mix(out_l, out_r, master);
    }

    fn mix(&mut self, out_l: &mut [f32], out_r: &mut [f32], master: f32) {
        let n = out_l.len();
        out_l.fill(0.0);
        out_r.fill(0.0);
        let fade_len = (FADE_SEC * self.sr).max(1.0) as u32;
        self.voices.retain_mut(|v| {
            let buf = &v.buf;
            let last = buf.len().saturating_sub(1);
            for j in 0..n {
                if let Some(c) = v.choke_in {
                    if c <= 0 {
                        if v.delay > 0 {
                            return false; // cut before it began
                        }
                        v.choke_in = None;
                        v.fade_left = Some(fade_len);
                    } else {
                        v.choke_in = Some(c - 1);
                    }
                }
                if v.delay > 0 {
                    v.delay -= 1;
                    continue;
                }
                if v.u >= v.u_end {
                    return false;
                }
                let x = v.u * v.ratio;
                let i = x as usize;
                if i > last {
                    return false;
                }
                let fr = (x - i as f64) as f32;
                let mut s = if i == last { buf[i] } else { buf[i] + (buf[i + 1] - buf[i]) * fr };
                if v.u >= v.fade_from {
                    let f = v.u_end - v.fade_from;
                    let g = ((v.u_end - v.u) / f).clamp(0.0, 1.0) as f32;
                    s *= g * g;
                }
                if let Some(fl) = v.fade_left {
                    if fl == 0 {
                        return false;
                    }
                    s *= fl as f32 / fade_len as f32;
                    v.fade_left = Some(fl - 1);
                }
                out_l[j] += s * v.gl;
                out_r[j] += s * v.gr;
                v.u += v.du;
            }
            true
        });
        let g = master * 1.2;
        for j in 0..n {
            out_l[j] = (out_l[j] * g).tanh();
            out_r[j] = (out_r[j] * g).tanh();
        }
    }

    /// MIDI-out events due in this block (sorted), keeping later ones.
    pub fn take_midi(&mut self, n: usize, mut emit: impl FnMut(u32, Midi)) {
        self.pending.sort_by_key(|&(t, m)| (t, matches!(m, Midi::On(..))));
        let mut k = 0;
        while k < self.pending.len() && self.pending[k].0 < n as i64 {
            let (t, m) = self.pending[k];
            emit(t.max(0) as u32, m);
            k += 1;
        }
        self.pending.drain(..k);
        for e in self.pending.iter_mut() {
            e.0 -= n as i64;
        }
        if self.pending.len() > 512 {
            self.pending.drain(..self.pending.len() - 512);
        }
    }
}

/// Work out every pad's sound (reads sample files, so not on the audio thread).
pub fn compute_sounds(kit: &[Instrument]) -> Vec<Sound> {
    kit.iter().enumerate().map(|(i, inst)| sounds::sound_for(i, inst).0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Engine {
        let mut e = Engine::new(starter_project());
        e.set_sample_rate(48000.0);
        e
    }

    /// Run the host for `beats` at `tempo`, returning (sample, note) for every
    /// note-on sent.
    fn run(e: &mut Engine, beats: f64, tempo: f64, block: usize) -> Vec<(i64, u8)> {
        let mut out = vec![];
        let (mut l, mut r) = (vec![0.0; block], vec![0.0; block]);
        let bps = tempo / 60.0 / 48000.0;
        let total = (beats / bps) as usize;
        let mut pos = 0usize;
        while pos < total {
            e.process(&mut l, &mut r, (true, Some(pos as f64 * bps), tempo), 0.8);
            e.take_midi(block, |t, m| {
                if let Midi::On(note, _) = m {
                    out.push((pos as i64 + t as i64, note));
                }
            });
            pos += block;
        }
        out
    }

    #[test]
    fn steps_land_on_exact_samples() {
        let mut e = engine();
        let hits = run(&mut e, 4.0, 120.0, 128);
        let kicks: Vec<i64> = hits.iter().filter(|h| h.1 == 36).map(|h| h.0).collect();
        // 120 BPM: a 16th is 6000 samples; kick on steps 0, 8 and 10
        assert_eq!(kicks, vec![0, 48000, 60000]);
    }

    #[test]
    fn swing_delays_off_steps() {
        let mut e = engine();
        e.p.swing = 0.2;
        let hits = run(&mut e, 1.0, 120.0, 64);
        let hats: Vec<i64> = hits.iter().filter(|h| h.1 == 42).map(|h| h.0).collect();
        assert_eq!(hats, vec![0, 12000]); // hats on even steps: unaffected
        let mut e = engine();
        e.p.swing = 0.2;
        e.p.patterns[0].steps[12][1] = 100;
        let hits = run(&mut e, 1.0, 120.0, 64);
        let clave: Vec<i64> = hits.iter().filter(|h| h.1 == 75).map(|h| h.0).collect();
        assert_eq!(clave, vec![6000 + 1200]);
    }

    #[test]
    fn same_result_at_any_block_size() {
        let a = run(&mut engine(), 8.0, 133.0, 32);
        let b = run(&mut engine(), 8.0, 133.0, 1024);
        assert_eq!(a, b);
    }

    #[test]
    fn fill_and_queue_happen_at_bar_end() {
        let mut e = engine();
        let _ = run(&mut e, 1.0, 120.0, 256);
        e.fill_press();
        e.fill_release();
        let _ = run_from(&mut e, 1.0, 4.1, 120.0);
        assert!(e.in_fill && e.p.current == 1);
        let _ = run_from(&mut e, 4.0, 8.1, 120.0);
        assert!(!e.in_fill && e.p.current == 0);
        e.queue_pattern(5);
        assert_eq!(e.p.current, 0);
        let _ = run_from(&mut e, 8.0, 12.5, 120.0);
        assert_eq!(e.p.current, 5);
    }

    fn run_from(e: &mut Engine, from: f64, to: f64, tempo: f64) {
        let block = 256;
        let (mut l, mut r) = (vec![0.0; block], vec![0.0; block]);
        let bps = tempo / 60.0 / 48000.0;
        let mut pos = (from / bps) as usize;
        pos -= pos % block;
        while (pos as f64) * bps < to {
            e.process(&mut l, &mut r, (true, Some(pos as f64 * bps), tempo), 0.8);
            e.take_midi(block, |_, _| {});
            pos += block;
        }
    }

    #[test]
    fn jump_relocates_into_song() {
        let mut e = engine();
        e.p.song_mode = true;
        e.p.chain = vec![0, 2, 3];
        e.p.patterns[2].length = 32;
        run_from(&mut e, 4.0 + 2.0, 4.0 + 2.5, 120.0); // beat 6 = step 24: inside pattern 3 (chain item 2)
        assert_eq!(e.p.current, 2);
        assert_eq!(e.chain_pos, 1);
    }

    #[test]
    fn choke_cuts_open_hat() {
        let mut e = engine();
        let (mut l, mut r) = (vec![0.0; 4800], vec![0.0; 4800]);
        e.hit(5, 120, 0, None); // open hat
        e.process(&mut l, &mut r, (false, None, 120.0), 0.8);
        assert!(l[4000].abs() > 1e-4);
        e.p.kit[4].level = 0.0; // silent closed hat chokes it
        e.hit(4, 100, 0, None);
        e.process(&mut l, &mut r, (false, None, 120.0), 0.8);
        assert!(l[4000..].iter().all(|x| x.abs() < 1e-6));
    }

    #[test]
    fn decay_and_tune_shorten() {
        let mut e = engine();
        e.p.kit[0].decay = 0.25;
        e.p.kit[0].tune = 12.0;
        e.hit(0, 127, 0, None);
        let v = &e.voices[0];
        let raw = e.sounds[0].len() as f64;
        assert!((v.u_end - (raw / 2.0 * 0.25).floor()).abs() < 2.0);
    }

    #[test]
    fn internal_play_runs_when_host_stopped() {
        let mut e = engine();
        e.toggle_play();
        let (mut l, mut r) = (vec![0.0; 6000], vec![0.0; 6000]);
        let mut ons = 0;
        for _ in 0..8 {
            e.process(&mut l, &mut r, (false, None, 120.0), 0.8);
            e.take_midi(6000, |_, m| if matches!(m, Midi::On(..)) { ons += 1 });
        }
        assert_eq!(ons, 6); // kick, snare and 4 hats in the first 8 steps
        e.toggle_play();
        e.process(&mut l, &mut r, (false, None, 120.0), 0.8);
        assert!(!e.running);
    }
}
