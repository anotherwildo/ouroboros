//! Patterns, kit settings and the project. Reads and writes the same
//! `beatpad-2` JSON as the BeatPad app, so projects move freely between them.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

pub const N_INST: usize = 16;
pub const BANK_SIZE: usize = 16;
pub const N_BANKS: usize = 4;
pub const N_PATTERNS: usize = BANK_SIZE * N_BANKS;
pub const BANK_NAMES: [char; 4] = ['A', 'B', 'C', 'D'];
pub const MAX_STEPS: usize = 64;
pub const DEFAULT_VEL: u8 = 100;
pub const ACCENT_VEL: u8 = 127;
pub const SOFT_VEL: u8 = 60;
pub const MAX_RATCHET: u32 = 4;

/// Pad 1 (bottom-left on the MPD218) to pad 16: name and GM drum note.
pub const BUILTIN: [(&str, u8); N_INST] = [
    ("Kick", 36), ("Snare", 38), ("Clap", 39), ("Rim", 37),
    ("Closed Hat", 42), ("Open Hat", 46), ("Low Tom", 41), ("Mid Tom", 45),
    ("High Tom", 48), ("Crash", 49), ("Ride", 51), ("Cowbell", 56),
    ("Clave", 75), ("Shaker", 70), ("Low Conga", 64), ("High Conga", 63),
];

pub fn pattern_label(n: usize) -> String {
    format!("{}{}", BANK_NAMES[n / BANK_SIZE], n % BANK_SIZE + 1)
}

pub fn parse_pattern(tok: &str) -> Option<usize> {
    let t = tok.trim().to_uppercase();
    let mut chars = t.chars();
    let first = chars.next()?;
    if let Some(b) = BANK_NAMES.iter().position(|&c| c == first) {
        let k: usize = chars.as_str().parse().ok()?;
        return (1..=BANK_SIZE).contains(&k).then(|| b * BANK_SIZE + k - 1);
    }
    let k: usize = t.parse().ok()?;
    (1..=N_PATTERNS).contains(&k).then(|| k - 1)
}

pub fn parse_chain(text: &str) -> Vec<usize> {
    text.replace(',', " ").split_whitespace().filter_map(parse_pattern).collect()
}

pub fn format_chain(chain: &[usize]) -> String {
    chain.iter().map(|&n| pattern_label(n)).collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Instrument {
    pub name: String,
    pub sample: String,
    pub voice: String,
    pub level: f32,
    pub tune: f32,
    pub decay: f32,
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    pub choke: i32,
    pub midi_note: u8,
}

impl Default for Instrument {
    fn default() -> Self {
        Self {
            name: String::new(), sample: String::new(), voice: String::new(), level: 0.8,
            tune: 0.0, decay: 1.0, pan: 0.0, mute: false, solo: false, choke: 0, midi_note: 36,
        }
    }
}

pub fn default_kit() -> Vec<Instrument> {
    let mut kit: Vec<Instrument> = BUILTIN
        .iter()
        .map(|&(n, note)| Instrument { name: n.into(), midi_note: note, ..Default::default() })
        .collect();
    kit[4].choke = 1;
    kit[5].choke = 1;
    kit[4].pan = 0.15;
    kit[5].pan = 0.15;
    kit[6].pan = -0.3;
    kit[8].pan = 0.3;
    kit[14].pan = -0.25;
    kit[15].pan = 0.25;
    kit
}

/// Settings a single step can override. Defaults: prob 100, ratchet 1, no
/// flam, tune 0, decay = the sound's own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lock {
    pub prob: f32,
    pub ratchet: u32,
    pub flam: bool,
    pub tune: f32,
    pub decay: Option<f32>,
}

impl Default for Lock {
    fn default() -> Self {
        Self { prob: 100.0, ratchet: 1, flam: false, tune: 0.0, decay: None }
    }
}

impl Lock {
    pub fn is_default(&self) -> bool {
        *self == Lock::default()
    }

    fn to_json(self) -> Value {
        let mut m = Map::new();
        if self.prob != 100.0 {
            m.insert("prob".into(), json!(self.prob.round() as i64));
        }
        if self.ratchet != 1 {
            m.insert("ratchet".into(), json!(self.ratchet));
        }
        if self.flam {
            m.insert("flam".into(), json!(true));
        }
        if self.tune != 0.0 {
            m.insert("tune".into(), json!(self.tune));
        }
        if let Some(d) = self.decay {
            m.insert("decay".into(), json!(d));
        }
        Value::Object(m)
    }

    fn from_json(v: &Value) -> Self {
        let mut l = Lock::default();
        if let Some(x) = v.get("prob").and_then(Value::as_f64) {
            l.prob = x as f32;
        }
        if let Some(x) = v.get("ratchet").and_then(Value::as_f64) {
            l.ratchet = (x as u32).clamp(1, MAX_RATCHET);
        }
        if let Some(x) = v.get("flam").and_then(Value::as_bool) {
            l.flam = x;
        }
        if let Some(x) = v.get("tune").and_then(Value::as_f64) {
            l.tune = x as f32;
        }
        if let Some(x) = v.get("decay").and_then(Value::as_f64) {
            l.decay = Some(x as f32);
        }
        l
    }
}

#[derive(Clone, Debug)]
pub struct Pattern {
    pub length: usize,
    pub steps: [[u8; MAX_STEPS]; N_INST],
    pub accent: [bool; MAX_STEPS],
    pub track_len: [u8; N_INST],
    pub locks: HashMap<(usize, usize), Lock>,
    pub fill: i32,
}

impl Default for Pattern {
    fn default() -> Self {
        Self::new(16)
    }
}

impl Pattern {
    pub fn new(length: usize) -> Self {
        Self {
            length,
            steps: [[0; MAX_STEPS]; N_INST],
            accent: [false; MAX_STEPS],
            track_len: [0; N_INST],
            locks: HashMap::new(),
            fill: -1,
        }
    }

    pub fn length_of(&self, inst: usize) -> usize {
        match self.track_len[inst] {
            0 => self.length,
            n => n as usize,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.steps.iter().all(|r| r.iter().all(|&v| v == 0)) && !self.accent.iter().any(|&a| a)
    }

    pub fn set_step(&mut self, inst: usize, step: usize, vel: u8) {
        self.steps[inst][step] = vel.min(127);
        if vel == 0 {
            self.locks.remove(&(inst, step));
        }
    }

    pub fn clear(&mut self) {
        *self = Pattern { length: self.length, fill: self.fill, ..Pattern::new(self.length) };
    }

    pub fn clear_track(&mut self, inst: usize) {
        self.steps[inst] = [0; MAX_STEPS];
        self.locks.retain(|k, _| k.0 != inst);
    }

    pub fn copy_from(&mut self, other: &Pattern) {
        let fill = self.fill;
        *self = other.clone();
        self.fill = fill;
    }

    pub fn double(&mut self) -> bool {
        let n = self.length;
        if n * 2 > MAX_STEPS {
            return false;
        }
        for row in self.steps.iter_mut() {
            row.copy_within(0..n, n);
        }
        self.accent.copy_within(0..n, n);
        let add: Vec<_> = self
            .locks
            .iter()
            .filter(|((i, s), _)| *s < n && self.track_len[*i] == 0)
            .map(|(&(i, s), &v)| ((i, s + n), v))
            .collect();
        self.locks.extend(add);
        self.length = n * 2;
        true
    }

    pub fn to_json(&self) -> Value {
        let mut rows = Map::new();
        for i in 0..N_INST {
            let mut r = Map::new();
            for s in 0..MAX_STEPS {
                if self.steps[i][s] > 0 {
                    r.insert(s.to_string(), json!(self.steps[i][s]));
                }
            }
            if !r.is_empty() {
                rows.insert(i.to_string(), Value::Object(r));
            }
        }
        let mut d = Map::new();
        d.insert("length".into(), json!(self.length));
        d.insert("steps".into(), Value::Object(rows));
        let acc: Vec<usize> = (0..MAX_STEPS).filter(|&s| self.accent[s]).collect();
        if !acc.is_empty() {
            d.insert("accent".into(), json!(acc));
        }
        if self.track_len.iter().any(|&v| v > 0) {
            let m: BTreeMap<String, u8> = (0..N_INST)
                .filter(|&i| self.track_len[i] > 0)
                .map(|i| (i.to_string(), self.track_len[i]))
                .collect();
            d.insert("track_len".into(), json!(m));
        }
        if !self.locks.is_empty() {
            let mut keys: Vec<_> = self.locks.keys().copied().collect();
            keys.sort();
            let mut m = Map::new();
            for k in keys {
                m.insert(format!("{}:{}", k.0, k.1), self.locks[&k].to_json());
            }
            d.insert("locks".into(), Value::Object(m));
        }
        if self.fill >= 0 {
            d.insert("fill".into(), json!(self.fill));
        }
        Value::Object(d)
    }

    pub fn from_json(d: &Value) -> Self {
        let len = d.get("length").and_then(Value::as_u64).unwrap_or(16).clamp(1, MAX_STEPS as u64);
        let mut p = Pattern::new(len as usize);
        let num = |s: &str| s.parse::<usize>().ok();
        if let Some(rows) = d.get("steps").and_then(Value::as_object) {
            for (i, row) in rows {
                let Some(i) = num(i).filter(|&i| i < N_INST) else { continue };
                for (s, v) in row.as_object().into_iter().flatten() {
                    if let (Some(s), Some(v)) = (num(s).filter(|&s| s < MAX_STEPS), v.as_u64()) {
                        p.steps[i][s] = v.min(127) as u8;
                    }
                }
            }
        }
        for s in d.get("accent").and_then(Value::as_array).into_iter().flatten() {
            if let Some(s) = s.as_u64().filter(|&s| (s as usize) < MAX_STEPS) {
                p.accent[s as usize] = true;
            }
        }
        for (i, v) in d.get("track_len").and_then(Value::as_object).into_iter().flatten() {
            if let (Some(i), Some(v)) = (num(i).filter(|&i| i < N_INST), v.as_u64()) {
                p.track_len[i] = v.min(MAX_STEPS as u64) as u8;
            }
        }
        for (k, v) in d.get("locks").and_then(Value::as_object).into_iter().flatten() {
            let mut it = k.split(':').filter_map(num);
            if let (Some(i), Some(s)) = (it.next(), it.next()) {
                if i < N_INST && s < MAX_STEPS && v.is_object() {
                    p.locks.insert((i, s), Lock::from_json(v));
                }
            }
        }
        let f = d.get("fill").and_then(Value::as_i64).unwrap_or(-1);
        p.fill = if (0..N_PATTERNS as i64).contains(&f) { f as i32 } else { -1 };
        p
    }
}

#[derive(Clone, Debug)]
pub struct Project {
    pub bpm: f32,
    pub swing: f32,
    pub accent_amount: f32,
    pub master: f32,
    pub kit_name: String,
    pub kit: Vec<Instrument>,
    pub patterns: Vec<Pattern>,
    pub current: usize,
    pub chain: Vec<usize>,
    pub song_mode: bool,
    pub bank_a: u8,
    pub bank_b: u8,
    pub bank_c: u8,
    pub knob_ccs: Vec<u8>,
    pub midi_channel: u8,
    pub theme: String,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            bpm: 100.0, swing: 0.0, accent_amount: 0.5, master: 0.8, kit_name: "BeatPad".into(),
            kit: default_kit(), patterns: (0..N_PATTERNS).map(|_| Pattern::default()).collect(),
            current: 0, chain: vec![], song_mode: false, bank_a: 36, bank_b: 52, bank_c: 68,
            knob_ccs: vec![3, 9, 12, 13, 14, 15], midi_channel: 10, theme: "dark".into(),
        }
    }
}

impl Project {
    pub fn to_json(&self) -> String {
        let d = json!({
            "bpm": self.bpm, "swing": self.swing, "accent_amount": self.accent_amount,
            "master": self.master, "kit_name": self.kit_name, "current": self.current,
            "chain": self.chain, "song_mode": self.song_mode, "bank_a": self.bank_a,
            "bank_b": self.bank_b, "bank_c": self.bank_c, "knob_ccs": self.knob_ccs,
            "midi_channel": self.midi_channel, "theme": self.theme,
            "kit": self.kit,
            "patterns": self.patterns.iter().map(Pattern::to_json).collect::<Vec<_>>(),
            "format": "beatpad-2",
        });
        serde_json::to_string_pretty(&d).unwrap_or_default()
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let d: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if !d.is_object() {
            return Err("not a BeatPad project".into());
        }
        let mut p = Project::default();
        let f = |k: &str| d.get(k).and_then(Value::as_f64).map(|x| x as f32);
        let u = |k: &str| d.get(k).and_then(Value::as_u64);
        if let Some(x) = f("bpm") { p.bpm = x; }
        if let Some(x) = f("swing") { p.swing = x.clamp(0.0, 0.5); }
        if let Some(x) = f("accent_amount") { p.accent_amount = x.clamp(0.0, 1.0); }
        if let Some(x) = f("master") { p.master = x; }
        if let Some(x) = d.get("kit_name").and_then(Value::as_str) { p.kit_name = x.into(); }
        if let Some(x) = u("current") { p.current = (x as usize).min(N_PATTERNS - 1); }
        if let Some(x) = d.get("song_mode").and_then(Value::as_bool) { p.song_mode = x; }
        if let Some(x) = u("bank_a") { p.bank_a = x as u8; }
        if let Some(x) = u("bank_b") { p.bank_b = x as u8; }
        if let Some(x) = u("bank_c") { p.bank_c = x as u8; }
        if let Some(x) = u("midi_channel") { p.midi_channel = (x as u8).clamp(1, 16); }
        if let Some(x) = d.get("theme").and_then(Value::as_str) { p.theme = x.into(); }
        if let Some(a) = d.get("knob_ccs").and_then(Value::as_array) {
            p.knob_ccs = a.iter().filter_map(Value::as_u64).map(|x| x as u8).collect();
        }
        if let Some(a) = d.get("chain").and_then(Value::as_array) {
            p.chain = a.iter().filter_map(Value::as_u64).map(|x| x as usize)
                .filter(|&x| x < N_PATTERNS).collect();
        }
        if let Some(a) = d.get("kit").and_then(Value::as_array) {
            let base = default_kit();
            for (i, inst) in a.iter().take(N_INST).enumerate() {
                let mut m = serde_json::to_value(&base[i]).unwrap();
                if let (Some(m), Some(o)) = (m.as_object_mut(), inst.as_object()) {
                    for (k, v) in o {
                        if m.contains_key(k) && !v.is_null() {
                            m.insert(k.clone(), v.clone());
                        }
                    }
                }
                p.kit[i] = serde_json::from_value(m).unwrap_or_else(|_| base[i].clone());
            }
        }
        if let Some(a) = d.get("patterns").and_then(Value::as_array) {
            for (i, pd) in a.iter().take(N_PATTERNS).enumerate() {
                p.patterns[i] = Pattern::from_json(pd);
            }
        }
        Ok(p)
    }
}

/// A simple beat in A1 with A2 as its fill, so there's something to hear.
pub fn starter_project() -> Project {
    let mut p = Project::default();
    {
        let s = &mut p.patterns[0].steps;
        for st in [0, 8, 10] { s[0][st] = 120; }
        for st in [4, 12] { s[1][st] = 110; }
        for st in (0..16).step_by(2) { s[4][st] = if st % 4 == 0 { 127 } else { 80 }; }
        s[5][14] = 90;
    }
    p.patterns[0].accent[0] = true;
    p.patterns[0].accent[8] = true;
    let mut fill = Pattern::new(16);
    fill.steps = p.patterns[0].steps;
    fill.steps[2][12] = 115;
    fill.steps[6][13] = 100;
    fill.steps[7][14] = 105;
    fill.steps[8][15] = 110;
    p.patterns[1] = fill;
    p.patterns[0].fill = 1;
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trip() {
        let mut p = starter_project();
        p.patterns[0].locks.insert((0, 8), Lock { ratchet: 3, decay: Some(0.4), ..Lock::default() });
        p.patterns[3].track_len[2] = 12;
        p.chain = vec![0, 0, 1, 17];
        let q = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(q.patterns[0].steps, p.patterns[0].steps);
        assert_eq!(q.patterns[0].locks, p.patterns[0].locks);
        assert_eq!(q.patterns[3].track_len[2], 12);
        assert_eq!(q.patterns[0].fill, 1);
        assert_eq!(q.chain, p.chain);
        assert_eq!(q.kit, p.kit);
    }

    #[test]
    fn labels() {
        assert_eq!(pattern_label(17), "B2");
        assert_eq!(parse_chain("A1 b2, 17"), vec![0, 17, 16]);
    }
}
