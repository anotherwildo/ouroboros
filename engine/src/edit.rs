//! Loop editing, WAV import/export, mixdowns and performance recording.
//! Audio here is interleaved stereo `Vec<f32>`; these run off the audio thread.

use std::path::{Path, PathBuf};

/// An edit to a loop's audio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edit {
    /// Keep only frames start..end.
    Trim(usize, usize),
    /// Silence frames start..end.
    Silence(usize, usize),
    Normalize,
    Reverse,
    /// Fade in over the first n frames.
    FadeIn(usize),
    /// Fade out over the last n frames.
    FadeOut(usize),
    /// Multiply by a gain in decibels.
    Gain(f32),
    /// Keep the first half.
    Halve,
    /// Play it twice.
    Double,
    /// Start the loop at this frame instead (wraps around).
    Rotate(usize),
}

impl Edit {
    /// How the loop's length in beats changes (new / old), so synced loops stay in time.
    pub fn length_ratio(self, frames: usize) -> f64 {
        match self {
            Edit::Trim(a, b) if frames > 0 => (b.min(frames).saturating_sub(a)) as f64 / frames as f64,
            Edit::Halve => 0.5,
            Edit::Double => 2.0,
            _ => 1.0,
        }
    }
}

/// Apply an edit; returns the new audio.
pub fn apply(mut a: Vec<f32>, e: Edit) -> Vec<f32> {
    let n = a.len() / 2;
    match e {
        Edit::Trim(s, t) => {
            let (s, t) = (s.min(n), t.min(n));
            if t > s {
                a = a[s * 2..t * 2].to_vec();
            }
        }
        Edit::Silence(s, t) => {
            for x in &mut a[s.min(n) * 2..t.min(n) * 2] {
                *x = 0.0;
            }
        }
        Edit::Normalize => {
            let peak = a.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            if peak > 1e-6 {
                let g = 0.98 / peak;
                a.iter_mut().for_each(|x| *x *= g);
            }
        }
        Edit::Reverse => {
            let mut out = Vec::with_capacity(a.len());
            for f in (0..n).rev() {
                out.push(a[f * 2]);
                out.push(a[f * 2 + 1]);
            }
            a = out;
        }
        Edit::FadeIn(m) => {
            let m = m.min(n).max(1);
            for f in 0..m {
                let g = f as f32 / m as f32;
                a[f * 2] *= g;
                a[f * 2 + 1] *= g;
            }
        }
        Edit::FadeOut(m) => {
            let m = m.min(n).max(1);
            for i in 0..m {
                let f = n - m + i;
                let g = 1.0 - (i + 1) as f32 / m as f32;
                a[f * 2] *= g;
                a[f * 2 + 1] *= g;
            }
        }
        Edit::Gain(db) => {
            let g = 10f32.powf(db / 20.0);
            a.iter_mut().for_each(|x| *x *= g);
        }
        Edit::Halve => {
            let h = (n / 2).max(1);
            a.truncate(h * 2);
        }
        Edit::Double => {
            let c = a.clone();
            a.extend_from_slice(&c);
        }
        Edit::Rotate(k) => {
            if n > 0 {
                a.rotate_left((k % n) * 2);
            }
        }
    }
    a
}

/// Peaks for drawing: `buckets` (min, max) pairs of the mono mix, sampled
/// sparsely so it stays quick on long loops.
pub fn peaks(read: impl Fn(usize) -> (f32, f32), frames: usize, buckets: usize) -> Vec<(f32, f32)> {
    let mut out = Vec::with_capacity(buckets);
    if frames == 0 || buckets == 0 {
        return out;
    }
    for b in 0..buckets {
        let s = b * frames / buckets;
        let e = ((b + 1) * frames / buckets).max(s + 1).min(frames);
        let step = ((e - s) / 48).max(1);
        let (mut lo, mut hi) = (0.0f32, 0.0f32);
        let mut f = s;
        while f < e {
            let (l, r) = read(f);
            let m = 0.5 * (l + r);
            lo = lo.min(m);
            hi = hi.max(m);
            f += step;
        }
        out.push((lo, hi));
    }
    out
}

// ---------------------------------------------------------------- files

pub fn write_wav(path: &Path, data: &[f32], sr: f64) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: sr.round() as u32,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    for s in data {
        w.write_sample(*s).map_err(|e| e.to_string())?;
    }
    w.finalize().map_err(|e| e.to_string())
}

/// Read a WAV (any bit depth, mono or more channels) as stereo at `sr`.
pub fn read_wav(path: &Path, sr: f64) -> Result<Vec<f32>, String> {
    let mut r = hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample.max(1) - 1)) as f32;
            r.samples::<i32>().filter_map(Result::ok).map(|s| s as f32 * scale).collect()
        }
    };
    let mut out = Vec::with_capacity(raw.len() / ch * 2);
    for f in raw.chunks(ch) {
        let l = f[0];
        let rr = if ch > 1 { f[1] } else { l };
        out.push(l);
        out.push(rr);
    }
    let file_sr = spec.sample_rate as f64;
    Ok(if (file_sr - sr).abs() > 0.5 { resample(&out, file_sr, sr) } else { out })
}

pub fn resample(data: &[f32], from: f64, to: f64) -> Vec<f32> {
    let n = data.len() / 2;
    if n == 0 {
        return vec![];
    }
    let m = ((n as f64) * to / from).round() as usize;
    let mut out = Vec::with_capacity(m * 2);
    for j in 0..m {
        let x = j as f64 * from / to;
        let i = x as usize;
        let fr = (x - i as f64) as f32;
        for c in 0..2 {
            let a = data[i.min(n - 1) * 2 + c];
            let b = data[(i + 1).min(n - 1) * 2 + c];
            out.push(a + (b - a) * fr);
        }
    }
    out
}

/// A track's audio for a mixdown, with its level and pan.
pub struct MixTrack {
    pub audio: Vec<f32>,
    pub level: f32,
    pub pan: f32,
}

/// Mix tracks to one stereo file as long as the longest loop, repeating
/// shorter loops (the way they play together). Effects aren't included.
pub fn mixdown(tracks: &[MixTrack], master: f32) -> Vec<f32> {
    let n = tracks.iter().map(|t| t.audio.len() / 2).max().unwrap_or(0);
    let mut out = vec![0.0f32; n * 2];
    for t in tracks {
        let m = t.audio.len() / 2;
        if m == 0 {
            continue;
        }
        let pan = t.pan.clamp(-1.0, 1.0);
        let gl = t.level * (1.0 - pan).min(1.0) * master;
        let gr = t.level * (1.0 + pan).min(1.0) * master;
        for f in 0..n {
            let s = f % m;
            out[f * 2] += t.audio[s * 2] * gl;
            out[f * 2 + 1] += t.audio[s * 2 + 1] * gr;
        }
    }
    out
}

/// Where exports and performance recordings go by default: ~/Music/Ouroboros.
pub fn default_dir() -> PathBuf {
    crate::platform::music_dir().join("Ouroboros")
}

/// A file name with the date and time, e.g. "Ouroboros 2026-12-15 22-30-05".
pub fn stamp(prefix: &str) -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    // local time via the C library
    let t = secs as libc_time::time_t;
    let mut tm = libc_time::tm::default();
    unsafe { libc_time::localtime_r(&t, &mut tm) };
    format!(
        "{prefix} {:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec
    )
}

#[allow(non_camel_case_types)]
mod libc_time {
    pub type time_t = i64;
    #[repr(C)]
    #[derive(Default)]
    pub struct tm {
        pub tm_sec: i32,
        pub tm_min: i32,
        pub tm_hour: i32,
        pub tm_mday: i32,
        pub tm_mon: i32,
        pub tm_year: i32,
        pub tm_wday: i32,
        pub tm_yday: i32,
        pub tm_isdst: i32,
        pub tm_gmtoff: i64,
        pub tm_zone: usize,
    }
    #[cfg(not(windows))]
    extern "C" {
        pub fn localtime_r(t: *const time_t, out: *mut tm) -> *mut tm;
    }
    // Windows has the same thing under another name, with the arguments swapped
    // (its struct is this one without the last two fields)
    #[cfg(windows)]
    extern "C" {
        fn _localtime64_s(out: *mut tm, t: *const time_t) -> i32;
    }
    #[cfg(windows)]
    pub unsafe fn localtime_r(t: *const time_t, out: *mut tm) -> *mut tm {
        _localtime64_s(out, t);
        out
    }
}

// ---------------------------------------------------------------- recorder

/// Records the looper's output to a WAV file. The audio thread hands blocks
/// to a writer thread, which reuses the buffers it gets back.
pub struct Recorder {
    tx: std::sync::mpsc::Sender<Vec<f32>>,
    spare: std::sync::mpsc::Receiver<Vec<f32>>,
    pub path: PathBuf,
    pub frames: u64,
    sr: f64,
}

impl Recorder {
    pub fn start(path: PathBuf, sr: f64) -> Result<Self, String> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let spec = hound::WavSpec { channels: 2, sample_rate: sr.round() as u32, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
        let mut w = hound::WavWriter::create(&path, spec).map_err(|e| e.to_string())?;
        let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
        let (back, spare) = std::sync::mpsc::channel::<Vec<f32>>();
        for _ in 0..64 {
            let _ = back.send(Vec::with_capacity(8192 * 2));
        }
        std::thread::Builder::new()
            .name("ouroboros-recorder".into())
            .spawn(move || {
                while let Ok(mut buf) = rx.recv() {
                    for s in &buf {
                        let _ = w.write_sample(*s);
                    }
                    buf.clear();
                    let _ = back.send(buf);
                }
                let _ = w.finalize();
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { tx, spare, path, frames: 0, sr })
    }

    /// Called from the audio thread with the output block.
    pub fn push(&mut self, l: &[f32], r: &[f32]) {
        let mut buf = self.spare.try_recv().unwrap_or_else(|_| Vec::with_capacity(l.len() * 2));
        for i in 0..l.len() {
            buf.push(l[i]);
            buf.push(r[i]);
        }
        self.frames += l.len() as u64;
        let _ = self.tx.send(buf);
    }

    pub fn seconds(&self) -> f64 {
        self.frames as f64 / self.sr
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize) -> Vec<f32> {
        (0..n).flat_map(|i| [i as f32, -(i as f32)]).collect()
    }

    #[test]
    fn edits() {
        let a = ramp(10);
        assert_eq!(apply(a.clone(), Edit::Trim(2, 5)), vec![2.0, -2.0, 3.0, -3.0, 4.0, -4.0]);
        assert_eq!(apply(a.clone(), Edit::Reverse)[..2], [9.0, -9.0]);
        assert_eq!(apply(a.clone(), Edit::Rotate(3))[..2], [3.0, -3.0]);
        assert_eq!(apply(a.clone(), Edit::Halve).len(), 10);
        assert_eq!(apply(a.clone(), Edit::Double).len(), 40);
        let n = apply(a.clone(), Edit::Normalize);
        assert!((n.iter().fold(0.0f32, |m, x| m.max(x.abs())) - 0.98).abs() < 1e-6);
        let f = apply(vec![1.0; 40], Edit::FadeOut(10));
        assert_eq!(f[38], 0.0);
        assert_eq!(f[0], 1.0);
        let s = apply(vec![1.0; 20], Edit::Silence(2, 4));
        assert_eq!(&s[3..9], &[1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
        assert!((Edit::Trim(0, 5).length_ratio(10) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn wav_round_trip_and_mono_import() {
        let dir = std::env::temp_dir().join(format!("ouro-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a: Vec<f32> = (0..2000).map(|i| (i as f32 * 0.01).sin() * 0.5).collect();
        let p = dir.join("t.wav");
        write_wav(&p, &a, 48000.0).unwrap();
        assert_eq!(read_wav(&p, 48000.0).unwrap(), a);
        // a mono 16-bit file at 44.1 kHz comes in as stereo at 48 kHz
        let spec = hound::WavSpec { channels: 1, sample_rate: 44100, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let m = dir.join("m.wav");
        let mut w = hound::WavWriter::create(&m, spec).unwrap();
        for _ in 0..44100 {
            w.write_sample(16384i16).unwrap();
        }
        w.finalize().unwrap();
        let r = read_wav(&m, 48000.0).unwrap();
        assert_eq!(r.len(), 48000 * 2);
        assert!((r[100] - 0.5).abs() < 1e-3 && (r[101] - 0.5).abs() < 1e-3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mixdown_repeats_short_loops() {
        let long = MixTrack { audio: vec![0.1; 8], level: 1.0, pan: 0.0 };
        let short = MixTrack { audio: vec![1.0, 1.0, 0.0, 0.0], level: 1.0, pan: 0.0 };
        let m = mixdown(&[long, short], 1.0);
        assert_eq!(m.len(), 8);
        assert!((m[0] - 1.1).abs() < 1e-6 && (m[2] - 0.1).abs() < 1e-6 && (m[4] - 1.1).abs() < 1e-6);
    }

    #[test]
    fn stamp_looks_right() {
        let s = stamp("Ouroboros");
        assert!(s.starts_with("Ouroboros 20") && s.len() == "Ouroboros 2026-12-15 22-30-05".len(), "{s}");
    }
}
