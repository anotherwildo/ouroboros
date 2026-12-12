//! Built-in sounds (rendered from BeatPad's own synthesis code and embedded),
//! WAV loading, and the kits.

use super::model::{default_kit, Instrument, N_INST};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// Sample rate the built-in sounds and loaded samples are stored at.
pub const SR: f64 = 48000.0;

pub type Sound = Arc<Vec<f32>>;

static BANK: &[u8] = include_bytes!("../../assets/voices.bin.gz");

fn bank() -> &'static HashMap<String, Sound> {
    static B: OnceLock<HashMap<String, Sound>> = OnceLock::new();
    B.get_or_init(|| {
        let mut raw = Vec::new();
        flate2::read::GzDecoder::new(BANK).read_to_end(&mut raw).expect("voice bank");
        let mut out = HashMap::new();
        assert_eq!(&raw[..4], b"BPV1");
        let count = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        let mut p = 8;
        for _ in 0..count {
            let nl = u16::from_le_bytes(raw[p..p + 2].try_into().unwrap()) as usize;
            let name = String::from_utf8_lossy(&raw[p + 2..p + 2 + nl]).into_owned();
            p += 2 + nl;
            let n = u32::from_le_bytes(raw[p..p + 4].try_into().unwrap()) as usize;
            p += 4;
            let v: Vec<f32> = raw[p..p + 2 * n]
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32767.0)
                .collect();
            p += 2 * n;
            out.insert(name, Arc::new(v));
        }
        out
    })
}

/// The built-in sound for pad `i`, or a machine voice such as "808/kick".
pub fn builtin(i: usize, voice: &str) -> Sound {
    let b = bank();
    if !voice.is_empty() {
        if let Some(s) = b.get(voice) {
            return s.clone();
        }
    }
    b.get(&format!("beatpad/{i}")).cloned().unwrap_or_else(|| Arc::new(vec![0.0]))
}

/// The sound an instrument plays: its sample if it has one that loads.
pub fn sound_for(i: usize, inst: &Instrument) -> (Sound, bool) {
    if !inst.sample.is_empty() {
        if let Ok(s) = load_wav(Path::new(&inst.sample)) {
            return (Arc::new(s), true);
        }
        return (builtin(i, &inst.voice), false);
    }
    (builtin(i, &inst.voice), true)
}

/// Load a WAV (PCM 8/16/24/32-bit or float) as mono at 48 kHz.
pub fn load_wav(path: &Path) -> Result<Vec<f32>, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let (mut pos, mut fmt, mut raw) = (12usize, None, None);
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let end = (pos + 8 + size).min(data.len());
        match id {
            b"fmt " => fmt = Some(&data[pos + 8..end]),
            b"data" => raw = Some(&data[pos + 8..end]),
            _ => {}
        }
        pos += 8 + size + (size & 1);
    }
    let (fmt, raw) = match (fmt, raw) {
        (Some(f), Some(r)) if f.len() >= 16 => (f, r),
        _ => return Err("missing fmt or data chunk".into()),
    };
    let u16at = |o: usize| u16::from_le_bytes([fmt[o], fmt[o + 1]]);
    let mut tag = u16at(0);
    let ch = u16at(2).max(1) as usize;
    let rate = u32::from_le_bytes(fmt[4..8].try_into().unwrap()) as f64;
    let bits = u16at(14);
    if tag == 0xFFFE && fmt.len() >= 26 {
        tag = u16at(24);
    }
    let w = (bits / 8) as usize;
    if w == 0 {
        return Err("bad WAV".into());
    }
    let frames = raw.len() / (w * ch);
    let sample = |k: usize| -> Option<f64> {
        let b = &raw[k * w..k * w + w];
        Some(match (tag, bits) {
            (1, 8) => (b[0] as f64 - 128.0) / 128.0,
            (1, 16) => i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0,
            (1, 24) => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f64 / 8388608.0,
            (1, 32) => i32::from_le_bytes(b.try_into().ok()?) as f64 / 2147483648.0,
            (3, 32) => f32::from_le_bytes(b.try_into().ok()?) as f64,
            (3, 64) => f64::from_le_bytes(b.try_into().ok()?),
            _ => return None,
        })
    };
    let mut x = Vec::with_capacity(frames);
    for f in 0..frames {
        let mut s = 0.0;
        for c in 0..ch {
            s += sample(f * ch + c).ok_or(format!("unsupported WAV encoding ({tag}, {bits}-bit)"))?;
        }
        x.push(s / ch as f64);
    }
    if (rate - SR).abs() > 0.5 && x.len() > 1 {
        let n = (x.len() as f64 * SR / rate) as usize;
        let step = (x.len() - 1) as f64 / (n.max(2) - 1) as f64;
        x = (0..n)
            .map(|k| {
                let t = k as f64 * step;
                let i = t as usize;
                let fr = t - i as f64;
                x[i] * (1.0 - fr) + x[(i + 1).min(x.len() - 1)] * fr
            })
            .collect();
    }
    Ok(x.into_iter().map(|v| v as f32).collect())
}

// ------------------------------------------------------------------- kits
type Layout = [(&'static str, &'static str, u8); N_INST];

const K808: Layout = [
    ("Kick", "808/kick", 36), ("Snare", "808/snare", 38), ("Clap", "808/clap", 39),
    ("Rim", "808/rim", 37), ("Closed Hat", "808/closed_hat", 42),
    ("Open Hat", "808/open_hat", 46), ("Low Tom", "808/low_tom", 41),
    ("Mid Tom", "808/mid_tom", 45), ("High Tom", "808/high_tom", 48),
    ("Cymbal", "808/cymbal", 49), ("Short Cymbal", "808/cymbal_short", 51),
    ("Cowbell", "808/cowbell", 56), ("Clave", "808/clave", 75),
    ("Maracas", "808/maracas", 70), ("Low Conga", "808/low_conga", 64),
    ("High Conga", "808/high_conga", 63),
];
const K909: Layout = [
    ("Kick", "909/kick", 36), ("Snare", "909/snare", 38), ("Clap", "909/clap", 39),
    ("Rim", "909/rim", 37), ("Closed Hat", "909/closed_hat", 42),
    ("Open Hat", "909/open_hat", 46), ("Low Tom", "909/low_tom", 41),
    ("Mid Tom", "909/mid_tom", 45), ("High Tom", "909/high_tom", 48),
    ("Crash", "909/crash", 49), ("Ride", "909/ride", 51),
    ("Cowbell", "909/cowbell", 56), ("Clave", "909/clave", 75),
    ("Maracas", "909/maracas", 70), ("Low Conga", "909/low_conga", 64),
    ("High Conga", "909/high_conga", 63),
];
const KCR78: Layout = [
    ("Kick", "cr78/kick", 36), ("Snare", "cr78/snare", 38), ("Guiro", "cr78/guiro", 73),
    ("Rim", "cr78/rim", 37), ("Closed Hat", "cr78/closed_hat", 42),
    ("Open Hat", "cr78/open_hat", 46), ("Low Bongo", "cr78/low_bongo", 61),
    ("High Bongo", "cr78/high_bongo", 60), ("Metal Beat", "cr78/metal_beat", 81),
    ("Cymbal", "cr78/cymbal", 49), ("Tambourine", "cr78/tambourine", 54),
    ("Cowbell", "cr78/cowbell", 56), ("Clave", "cr78/clave", 75),
    ("Maracas", "cr78/maracas", 70), ("Low Conga", "cr78/low_conga", 64),
    ("High Conga", "cr78/high_conga", 63),
];
const KLINN: Layout = [
    ("Kick", "linn/kick", 36), ("Snare", "linn/snare", 38), ("Clap", "linn/clap", 39),
    ("Sidestick", "linn/sidestick", 37), ("Closed Hat", "linn/closed_hat", 42),
    ("Open Hat", "linn/open_hat", 46), ("Low Tom", "linn/low_tom", 41),
    ("Mid Tom", "linn/mid_tom", 45), ("High Tom", "linn/high_tom", 48),
    ("Crash", "linn/crash", 49), ("Ride", "linn/ride", 51),
    ("Cowbell", "linn/cowbell", 56), ("Tambourine", "linn/tambourine", 54),
    ("Cabasa", "linn/cabasa", 69), ("Low Conga", "linn/low_conga", 64),
    ("High Conga", "linn/high_conga", 63),
];

pub const BUILTIN_KITS: [&str; 5] =
    ["BeatPad", "TR-808 style", "TR-909 style", "CR-78 style", "LinnDrum style"];

pub fn builtin_kit(name: &str) -> Option<Vec<Instrument>> {
    let layout = match name {
        "BeatPad" => None,
        "TR-808 style" => Some(&K808),
        "TR-909 style" => Some(&K909),
        "CR-78 style" => Some(&KCR78),
        "LinnDrum style" => Some(&KLINN),
        _ => return None,
    };
    let mut kit = default_kit();
    if let Some(l) = layout {
        for (inst, &(label, voice, note)) in kit.iter_mut().zip(l.iter()) {
            inst.name = label.into();
            inst.voice = voice.into();
            inst.midi_note = note;
        }
    }
    Some(kit)
}

/// The same kits folder the BeatPad app uses, so saved kits are shared.
pub fn kits_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    base.join("beatpad").join("kits")
}

const KIT_FIELDS: [&str; 9] =
    ["name", "sample", "voice", "level", "tune", "decay", "pan", "choke", "midi_note"];

pub fn saved_kits() -> Vec<(String, PathBuf)> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(kits_dir()) {
        let mut files: Vec<_> = rd.flatten().map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
        files.sort();
        for f in files {
            if let Ok((name, _)) = load_kit_file(&f) {
                out.push((name, f));
            }
        }
    }
    out
}

pub fn load_kit_file(path: &Path) -> Result<(String, Vec<Instrument>), String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let d: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let mut kit = default_kit();
    for (i, s) in d.get("sounds").and_then(|v| v.as_array()).into_iter().flatten().take(N_INST).enumerate() {
        let mut m = serde_json::to_value(&kit[i]).unwrap();
        if let (Some(m), Some(o)) = (m.as_object_mut(), s.as_object()) {
            for k in KIT_FIELDS {
                if let Some(v) = o.get(k).filter(|v| !v.is_null()) {
                    m.insert(k.into(), v.clone());
                }
            }
        }
        if let Ok(inst) = serde_json::from_value(m) {
            kit[i] = inst;
        }
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let name = d.get("name").and_then(|v| v.as_str()).map(String::from).unwrap_or(stem);
    Ok((name, kit))
}

pub fn save_kit(name: &str, kit: &[Instrument]) -> Result<PathBuf, String> {
    let dir = kits_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let safe: String = name.chars().filter(|c| c.is_alphanumeric() || " _.-".contains(*c)).collect();
    let safe = if safe.trim().is_empty() { "Kit".to_string() } else { safe.trim().to_string() };
    let sounds: Vec<serde_json::Value> = kit
        .iter()
        .map(|i| {
            let v = serde_json::to_value(i).unwrap();
            let o = v.as_object().unwrap();
            serde_json::Value::Object(KIT_FIELDS.iter().map(|k| (k.to_string(), o[*k].clone())).collect())
        })
        .collect();
    let d = serde_json::json!({"format": "beatpad-kit-1", "name": name, "sounds": sounds});
    let path = dir.join(format!("{safe}.json"));
    std::fs::write(&path, serde_json::to_string_pretty(&d).unwrap()).map_err(|e| e.to_string())?;
    Ok(path)
}

pub fn load_kit(name: &str) -> Option<Vec<Instrument>> {
    builtin_kit(name).or_else(|| {
        saved_kits().into_iter().find(|(n, _)| n == name)
            .and_then(|(_, p)| load_kit_file(&p).ok()).map(|(_, k)| k)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bank_has_every_voice() {
        for name in BUILTIN_KITS {
            for (i, inst) in builtin_kit(name).unwrap().iter().enumerate() {
                let s = builtin(i, &inst.voice);
                assert!(s.len() > 1000, "{name} {i}");
                if !inst.voice.is_empty() {
                    assert!(bank().contains_key(&inst.voice), "{}", inst.voice);
                }
            }
        }
    }
}
