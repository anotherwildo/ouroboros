//! Memories (like the RC-600's): the loops of all six tracks plus their
//! settings and the tempo, saved as WAV files and a small JSON file in
//! ~/.local/share/ouroboros/memories/NN/. 99 of them.

use crate::looper::{Chunk, Looper, Track, TrackSettings, N_TRACKS};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const N_MEMORIES: usize = 99;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackMeta {
    pub settings: TrackSettings,
    pub len: usize,
    pub len_beats: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryMeta {
    pub name: String,
    pub tempo: f64,
    pub beats_per_measure: u32,
    pub sample_rate: f64,
    pub tracks: Vec<TrackMeta>,
}

pub fn data_dir() -> PathBuf {
    crate::platform::data_home().join("ouroboros")
}

pub fn dir(n: usize) -> PathBuf {
    data_dir().join("memories").join(format!("{:02}", n + 1))
}

/// Names of all memories ("" for empty ones).
pub fn names() -> Vec<String> {
    (0..N_MEMORIES)
        .map(|n| {
            std::fs::read_to_string(dir(n).join("memory.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<MemoryMeta>(&t).ok())
                .map(|m| if m.name.is_empty() { "(untitled)".to_string() } else { m.name })
                .unwrap_or_default()
        })
        .collect()
}

/// Copy everything a memory needs out of the looper (quick; under its lock).
pub fn snapshot(l: &Looper, name: &str) -> (MemoryMeta, Vec<Vec<f32>>) {
    let meta = MemoryMeta {
        name: name.to_string(),
        tempo: l.cfg.tempo,
        beats_per_measure: l.cfg.beats_per_measure,
        sample_rate: l.sample_rate(),
        tracks: l.tracks.iter().map(|t| TrackMeta { settings: t.s.clone(), len: t.len, len_beats: t.len_beats }).collect(),
    };
    let audio = l.tracks.iter().map(|t| if t.has_loop() { t.export() } else { vec![] }).collect();
    (meta, audio)
}

pub fn write(n: usize, meta: &MemoryMeta, audio: &[Vec<f32>]) -> Result<(), String> {
    let d = dir(n);
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    for (i, a) in audio.iter().enumerate() {
        let p = d.join(format!("track{}.wav", i + 1));
        if a.is_empty() {
            let _ = std::fs::remove_file(&p);
            continue;
        }
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: meta.sample_rate as u32,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut w = hound::WavWriter::create(&p, spec).map_err(|e| e.to_string())?;
        for s in a {
            w.write_sample(*s).map_err(|e| e.to_string())?;
        }
        w.finalize().map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(meta).map_err(|e| e.to_string())?;
    std::fs::write(d.join("memory.json"), text).map_err(|e| e.to_string())
}

pub struct Loaded {
    pub meta: MemoryMeta,
    pub tracks: Vec<(Vec<Chunk>, usize)>,
}

/// Read a memory and prepare its audio for the looper (off the audio thread).
/// Loops recorded at another sample rate are converted.
pub fn read(n: usize, sr: f64) -> Result<Loaded, String> {
    let d = dir(n);
    let text = std::fs::read_to_string(d.join("memory.json")).map_err(|_| "This memory is empty".to_string())?;
    let mut meta: MemoryMeta = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    meta.tracks.resize(N_TRACKS, TrackMeta::default());
    let mut tracks = vec![];
    for i in 0..N_TRACKS {
        let p = d.join(format!("track{}.wav", i + 1));
        let mut data = match read_wav(&p) {
            Ok((data, file_sr)) => {
                if (file_sr - sr).abs() > 0.5 {
                    resample(&data, file_sr, sr)
                } else {
                    data
                }
            }
            Err(_) => vec![],
        };
        let len = data.len() / 2;
        if len == 0 {
            tracks.push((vec![], 0));
            continue;
        }
        data.truncate(len * 2);
        tracks.push((Track::build_chunks(&data), len));
    }
    Ok(Loaded { meta, tracks })
}

fn read_wav(p: &std::path::Path) -> Result<(Vec<f32>, f64), String> {
    let mut r = hound::WavReader::open(p).map_err(|e| e.to_string())?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().filter_map(Result::ok).map(|s| s as f32 * scale).collect()
        }
    };
    let mut out = Vec::with_capacity(raw.len() / ch * 2);
    for f in raw.chunks(ch) {
        let l = f[0];
        let r = if ch > 1 { f[1] } else { l };
        out.push(l);
        out.push(r);
    }
    Ok((out, spec.sample_rate as f64))
}

fn resample(data: &[f32], from: f64, to: f64) -> Vec<f32> {
    let n = data.len() / 2;
    let m = ((n as f64) * to / from).round() as usize;
    let mut out = Vec::with_capacity(m * 2);
    for j in 0..m {
        let x = j as f64 * from / to;
        let i = x as usize;
        let fr = (x - i as f64) as f32;
        for c in 0..2 {
            let a = data[(i.min(n - 1)) * 2 + c];
            let b = data[((i + 1).min(n - 1)) * 2 + c];
            out.push(a + (b - a) * fr);
        }
    }
    out
}

/// Put a loaded memory into the looper (quick; under its lock).
pub fn apply(l: &mut Looper, m: Loaded) {
    if m.meta.tempo > 0.0 {
        l.cfg.tempo = m.meta.tempo;
    }
    if m.meta.beats_per_measure > 0 {
        l.cfg.beats_per_measure = m.meta.beats_per_measure;
    }
    for (i, (chunks, len)) in m.tracks.into_iter().enumerate() {
        let tm = &m.meta.tracks[i];
        let lb = if len > 0 { tm.len_beats } else { 0.0 };
        l.install(i, chunks, len, lb, tm.settings.clone());
    }
}

/// `Looper::set_sample_rate`, keeping what's recorded at its pitch and speed. When the rate
/// changes with loops in the looper, they're converted and stopped (and their undo steps go).
/// Not for the audio thread.
pub fn set_sample_rate(l: &mut Looper, sr: f64, max_block: usize) {
    let from = l.sample_rate();
    if (from - sr).abs() < 0.5 || !l.has_any_loop() {
        l.set_sample_rate(sr, max_block);
        return;
    }
    let (_, audio) = snapshot(l, "");
    l.set_sample_rate(sr, max_block);
    for (t, a) in audio.into_iter().enumerate() {
        if a.is_empty() {
            continue;
        }
        let a = resample(&a, from, sr);
        let (beats, settings) = (l.tracks[t].len_beats, l.tracks[t].s.clone());
        l.install(t, Track::build_chunks(&a), a.len() / 2, beats, settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::looper::{Action, ClockSource, ExtClock, Pool, Quantize, RecAction, TState};

    #[test]
    fn write_and_read_back() {
        let tmp = std::env::temp_dir().join(format!("ouroboros-test-{}", std::process::id()));
        std::env::set_var("XDG_DATA_HOME", &tmp);
        let mut l = Looper::new(48000.0, Pool::inline());
        l.set_sample_rate(48000.0, 512);
        l.cfg.clock = ClockSource::Internal;
        l.cfg.quantize = Quantize::Off;
        l.cfg.rec_action = RecAction::RecPlay;
        l.action(Action::RecPlay(0));
        for _ in 0..100 {
            let mut a = vec![0.25; 480];
            let mut b = vec![0.5; 480];
            l.process(&mut a, &mut b, ExtClock::default());
        }
        l.action(Action::RecPlay(0));
        let mut a = vec![0.0; 16];
        let mut b = vec![0.0; 16];
        l.process(&mut a, &mut b, ExtClock::default());
        let (meta, audio) = snapshot(&l, "Test");
        write(4, &meta, &audio).unwrap();
        assert_eq!(names()[4], "Test");
        let loaded = read(4, 48000.0).unwrap();
        let mut l2 = Looper::new(48000.0, Pool::inline());
        apply(&mut l2, loaded);
        assert_eq!(l2.tracks[0].state, TState::Stopped);
        assert_eq!(l2.tracks[0].export(), l.tracks[0].export());
        assert_eq!(l2.tracks[0].len_beats, l.tracks[0].len_beats);
        // the same audio, read a chunk at a time
        let t = &l.tracks[0];
        let mut pieces = vec![];
        for i in 0..t.chunk_count() {
            pieces.extend_from_slice(t.chunk(i).unwrap());
        }
        pieces.truncate(t.len * 2);
        assert_eq!(pieces, t.export());
        assert!(t.chunk(t.chunk_count()).is_none());
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn loops_keep_their_pitch_at_a_new_sample_rate() {
        let mut l = Looper::new(48000.0, Pool::inline());
        l.set_sample_rate(48000.0, 512);
        let tone = |sr: f64, n: usize| -> Vec<f32> {
            (0..n).flat_map(|i| [((i as f64 / sr * 220.0 * std::f64::consts::TAU).sin() * 0.5) as f32; 2]).collect()
        };
        l.tracks[2].s.level = 0.7;
        let settings = l.tracks[2].s.clone();
        l.install(2, Track::build_chunks(&tone(48000.0, 96000)), 96000, 4.0, settings);
        set_sample_rate(&mut l, 44100.0, 1024);
        assert_eq!(l.sample_rate(), 44100.0);
        assert_eq!((l.tracks[2].len, l.tracks[2].len_beats, l.tracks[2].s.level), (88200, 4.0, 0.7));
        assert_eq!(l.tracks[2].state, TState::Stopped);
        let worst = l.tracks[2].export().iter().zip(tone(44100.0, 88200)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(worst < 0.01, "{worst}");
        assert!((0..6).filter(|t| *t != 2).all(|t| !l.tracks[t].has_loop()));
    }
}
