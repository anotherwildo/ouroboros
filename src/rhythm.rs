//! The rhythm guide: BeatPad's drum engine, following the looper's clock.
//! It comes with a set of guide beats, plays BeatPad's kits (including kits
//! saved in BeatPad), and can open BeatPad project files to use their patterns.

use crate::beatpad::engine::{compute_sounds, Engine};
use crate::beatpad::model::{pattern_label, Pattern, Project, N_PATTERNS};
use crate::beatpad::sounds;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RhythmSettings {
    pub level: f32,
    pub pattern: usize,
    pub kit: String,
    /// A BeatPad project file whose patterns to use (empty = built-in beats).
    pub project: String,
}

impl Default for RhythmSettings {
    fn default() -> Self {
        Self { level: 0.6, pattern: 1, kit: "TR-808 style".into(), project: String::new() }
    }
}

pub struct Rhythm {
    pub engine: Engine,
    pub playing: bool,
    pub s: RhythmSettings,
    /// Names for the patterns (built-in beats, or BeatPad's A1, A2 ...).
    pub names: Vec<String>,
    bl: Vec<f32>,
    br: Vec<f32>,
}

const K: usize = 0; // kick
const SN: usize = 1;
const RIM: usize = 3;
const CH: usize = 4;
const OH: usize = 5;
const RIDE: usize = 10;
const SHK: usize = 13;
const CLAVE: usize = 12;

/// (name, steps per pattern, hits as (instrument, steps, velocity))
fn guide_beats() -> Vec<(&'static str, usize, Vec<(usize, Vec<usize>, u8)>)> {
    let all = |n: usize, every: usize| (0..n).step_by(every).collect::<Vec<_>>();
    vec![
        ("Metronome", 16, vec![(RIM, vec![0], 127), (CLAVE, vec![4, 8, 12], 90)]),
        ("Rock", 16, vec![(K, vec![0, 8, 10], 120), (SN, vec![4, 12], 115), (CH, all(16, 2), 90)]),
        ("Pop", 16, vec![(K, vec![0, 6, 8], 120), (SN, vec![4, 12], 110), (CH, all(16, 1), 70), (OH, vec![14], 80)]),
        ("Funk", 16, vec![(K, vec![0, 3, 10], 120), (SN, vec![4, 7, 12, 15], 100), (CH, all(16, 1), 75)]),
        ("Hip-hop", 16, vec![(K, vec![0, 7, 10], 125), (SN, vec![4, 12], 115), (CH, all(16, 2), 80), (OH, vec![15], 70)]),
        ("Four on the floor", 16, vec![(K, vec![0, 4, 8, 12], 125), (SN, vec![4, 12], 100), (OH, vec![2, 6, 10, 14], 85)]),
        ("Shuffle", 12, vec![(K, vec![0, 6], 120), (SN, vec![3, 9], 110), (RIDE, vec![0, 2, 3, 5, 6, 8, 9, 11], 85)]),
        ("Half-time", 16, vec![(K, vec![0, 10], 120), (SN, vec![8], 120), (CH, all(16, 2), 80)]),
        ("Bossa", 16, vec![(K, vec![0, 3, 4, 7, 8, 11, 12, 15], 100), (RIM, vec![0, 3, 6, 10, 13], 100), (SHK, all(16, 1), 60)]),
        ("Reggae (one drop)", 16, vec![(K, vec![8], 120), (RIM, vec![8], 110), (CH, all(16, 2), 80)]),
        ("Waltz (3/4)", 12, vec![(K, vec![0], 120), (SN, vec![4, 8], 90), (CH, all(12, 2), 70)]),
        ("Drum & bass", 16, vec![(K, vec![0, 10], 125), (SN, vec![4, 12], 120), (CH, all(16, 2), 80)]),
    ]
}

/// The built-in guide beats as a BeatPad project.
fn guide_project(kit: &str) -> (Project, Vec<String>) {
    let mut p = Project::default();
    let mut names = vec![];
    for (i, (name, len, hits)) in guide_beats().into_iter().enumerate() {
        let mut pat = Pattern::new(len);
        for (inst, steps, vel) in hits {
            for s in steps {
                pat.steps[inst][s] = vel;
            }
        }
        pat.accent[0] = true;
        p.patterns[i] = pat;
        names.push(name.to_string());
    }
    set_kit(&mut p, kit);
    (p, names)
}

fn set_kit(p: &mut Project, kit: &str) {
    if let Some(k) = sounds::builtin_kit(kit).or_else(|| sounds::load_kit(kit)) {
        p.kit = k;
        p.kit_name = kit.into();
    }
}

/// Kits to choose from: BeatPad's built-in ones and any saved in BeatPad.
pub fn kit_names() -> Vec<String> {
    let mut v: Vec<String> = sounds::BUILTIN_KITS.iter().map(|s| s.to_string()).collect();
    for (n, _) in sounds::saved_kits() {
        if !v.contains(&n) {
            v.push(n);
        }
    }
    v
}

impl Rhythm {
    pub fn new() -> Self {
        let s = RhythmSettings::default();
        let (p, names) = guide_project(&s.kit);
        let mut engine = Engine::new(p);
        engine.p.current = s.pattern;
        Self { engine, playing: false, s, names, bl: vec![0.0; 8192], br: vec![0.0; 8192] }
    }

    pub fn set_sample_rate(&mut self, sr: f64) {
        self.engine.set_sample_rate(sr);
    }

    /// Rebuild from settings (built-in beats or a BeatPad project, plus kit).
    /// Called off the audio thread; returns the project to install.
    pub fn build(s: &RhythmSettings) -> Result<(Project, Vec<String>), String> {
        if s.project.is_empty() {
            return Ok(guide_project(&s.kit));
        }
        let text = std::fs::read_to_string(&s.project).map_err(|e| e.to_string())?;
        let mut p = Project::from_json(&text)?;
        if !s.kit.is_empty() && s.kit != p.kit_name {
            set_kit(&mut p, &s.kit);
        }
        let names = (0..N_PATTERNS)
            .filter(|&i| !p.patterns[i].is_empty())
            .map(pattern_label)
            .collect::<Vec<_>>();
        Ok((p, names))
    }

    /// Swap in a project built with `build` (cheap; sounds are prepared here,
    /// so call with the project already built).
    pub fn install(&mut self, s: RhythmSettings, p: Project, names: Vec<String>) {
        let sounds = compute_sounds(&p.kit);
        self.engine.set_project(p, sounds);
        self.s = s;
        self.names = names;
        self.select(self.s.pattern);
    }

    /// The pattern list position → BeatPad pattern number.
    fn slot(&self, idx: usize) -> usize {
        if self.s.project.is_empty() {
            return idx.min(N_PATTERNS - 1);
        }
        let used: Vec<usize> = (0..N_PATTERNS).filter(|&i| !self.engine.p.patterns[i].is_empty()).collect();
        used.get(idx).copied().unwrap_or(0)
    }

    pub fn select(&mut self, idx: usize) {
        self.s.pattern = idx;
        let n = self.slot(idx);
        if self.playing {
            self.engine.queue_pattern(n);
        } else {
            self.engine.p.current = n;
        }
    }

    /// Mix the rhythm into the block. `ppq` may be negative during a count-in.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], ppq: f64, tempo: f64, run: bool) {
        let n = l.len().min(self.bl.len());
        // keep BeatPad's position positive; patterns are whole measures
        let p = ppq + 64.0 * 12.0;
        self.engine.process(&mut self.bl[..n], &mut self.br[..n], (run, Some(p), tempo), self.s.level);
        for i in 0..n {
            l[i] += self.bl[i];
            r[i] += self.br[i];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_beats_make_sound() {
        let mut r = Rhythm::new();
        r.set_sample_rate(48000.0);
        r.playing = true;
        let mut peak = 0.0f32;
        let mut ppq = 0.0;
        for _ in 0..200 {
            let mut l = vec![0.0; 256];
            let mut rr = vec![0.0; 256];
            r.process(&mut l, &mut rr, ppq, 120.0, true);
            ppq += 256.0 * 2.0 / 48000.0;
            peak = l.iter().fold(peak, |a, b| a.max(b.abs()));
        }
        assert!(peak > 0.05, "peak {peak}");
        assert_eq!(r.names.len(), guide_beats().len());
    }
}
