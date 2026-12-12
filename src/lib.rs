//! Ouroboros: a six-track live looper in the style of the BOSS RC-600, as a
//! CLAP/VST3 plugin and a standalone app, built to be played from a
//! Morningstar MC6 Pro (or any MIDI footswitch).

pub mod beatpad;
pub mod fx;
mod gui;
pub mod looper;
pub mod mc6;
pub mod memory;
pub mod midi_io;
pub mod rhythm;

use looper::{Action, ClockSource, Config, ExtClock, Looper, MemoryRequest, Pool, TState, TrackSettings, N_TRACKS};
use mc6::Mapping;
use midi_io::{ClockFollower, Midi, MidiSettings, Out};
use nih_plug::params::persist::PersistentField;
use nih_plug::prelude::*;
use nih_plug_egui::EguiState;
use parking_lot::Mutex;
use rhythm::{Rhythm, RhythmSettings};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Set by the standalone app before it starts.
pub static STANDALONE: AtomicBool = AtomicBool::new(false);

/// Everything the screen, the audio thread and the helper threads share.
pub struct Shared {
    pub looper: Mutex<Looper>,
    pub midi: Arc<Midi>,
    pub memory_names: Mutex<Vec<String>>,
    pub memory_name: Mutex<String>,
    pub rhythm_request: Mutex<Option<RhythmSettings>>,
    pub status: Mutex<Option<(String, Instant)>>,
    worker_started: AtomicBool,
    changed: AtomicBool,
}

impl Shared {
    pub fn say(&self, s: impl Into<String>) {
        *self.status.lock() = Some((s.into(), Instant::now()));
    }

    pub fn touch(&self) {
        self.changed.store(true, Ordering::Relaxed);
    }
}

/// The settings saved with a DAW project (and by the app between runs).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    pub config: Config,
    pub tracks: Vec<TrackSettings>,
    pub rhythm: RhythmSettings,
    pub midi: MidiSettings,
    pub mapping: Option<Mapping>,
    pub memory: usize,
}

impl AppState {
    fn capture(sh: &Shared) -> Self {
        let l = sh.looper.lock();
        Self {
            config: l.cfg.clone(),
            tracks: l.tracks.iter().map(|t| t.s.clone()).collect(),
            rhythm: l.rhythm.s.clone(),
            midi: sh.midi.settings.lock().clone(),
            mapping: Some(sh.midi.mapping.lock().clone()),
            memory: l.memory,
        }
    }

    fn restore(self, sh: &Shared) {
        let built = Rhythm::build(&self.rhythm).ok();
        {
            let mut l = sh.looper.lock();
            l.cfg = self.config;
            for (t, s) in l.tracks.iter_mut().zip(self.tracks) {
                t.s = s;
            }
            l.memory = self.memory.min(memory::N_MEMORIES - 1);
            if let Some((p, names)) = built {
                l.rhythm.install(self.rhythm, p, names);
            }
        }
        *sh.midi.settings.lock() = self.midi;
        if let Some(m) = self.mapping {
            *sh.midi.mapping.lock() = m;
        }
    }

    fn app_file() -> std::path::PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
        base.join("ouroboros").join("app.json")
    }
}

/// Saves the settings inside the DAW's project.
pub struct StateField(pub Arc<Shared>);

impl<'a> PersistentField<'a, String> for StateField {
    fn set(&self, text: String) {
        if let Ok(s) = serde_json::from_str::<AppState>(&text) {
            s.restore(&self.0);
        }
    }

    fn map<F, R>(&self, f: F) -> R
    where
        F: Fn(&String) -> R,
    {
        let text = serde_json::to_string(&AppState::capture(&self.0)).unwrap_or_default();
        f(&text)
    }
}

#[derive(Params)]
pub struct OuroborosParams {
    #[persist = "editor-state"]
    editor_state: Arc<EguiState>,

    #[persist = "state"]
    state: StateField,

    #[id = "master"]
    pub master: FloatParam,
}

pub struct Ouroboros {
    params: Arc<OuroborosParams>,
    shared: Arc<Shared>,
    follower: ClockFollower,
    was_running: bool,
}

impl Default for Ouroboros {
    fn default() -> Self {
        let looper = Looper::new(48000.0, Pool::start(96));
        let midi = Midi::new();
        let shared = Arc::new(Shared {
            looper: Mutex::new(looper),
            midi,
            memory_names: Mutex::new(memory::names()),
            memory_name: Mutex::new(String::new()),
            rhythm_request: Mutex::new(None),
            status: Mutex::new(None),
            worker_started: AtomicBool::new(false),
            changed: AtomicBool::new(false),
        });
        if STANDALONE.load(Ordering::Relaxed) {
            shared.looper.lock().cfg.clock = ClockSource::Internal;
            if let Ok(text) = std::fs::read_to_string(AppState::app_file()) {
                if let Ok(s) = serde_json::from_str::<AppState>(&text) {
                    s.restore(&shared);
                }
            }
        }
        let params = Arc::new(OuroborosParams {
            editor_state: EguiState::from_size(gui::WIDTH, gui::HEIGHT),
            state: StateField(shared.clone()),
            master: FloatParam::new("Master", 1.0, FloatRange::Linear { min: 0.0, max: 1.5 })
                .with_smoother(SmoothingStyle::Linear(20.0))
                .with_unit(" %")
                .with_value_to_string(formatters::v2s_f32_percentage(0))
                .with_string_to_value(formatters::s2v_f32_percentage()),
        });
        Self { params, shared, follower: ClockFollower::default(), was_running: false }
    }
}

/// Memory loads/saves, rhythm changes and (in the app) saving settings, done
/// away from the audio thread.
fn start_worker(sh: &Arc<Shared>) {
    if sh.worker_started.swap(true, Ordering::Relaxed) {
        return;
    }
    let weak = Arc::downgrade(sh);
    let _ = std::thread::Builder::new().name("ouroboros-worker".into()).spawn(move || {
        let mut last_save = Instant::now();
        let mut last_state = String::new();
        loop {
            std::thread::sleep(Duration::from_millis(20));
            let Some(sh) = weak.upgrade() else { return };
            let (req, sr) = {
                let mut l = sh.looper.lock();
                (l.memory_request.take(), l.sample_rate())
            };
            match req {
                Some(MemoryRequest::Load(n)) => match memory::read(n, sr) {
                    Ok(m) => {
                        let name = m.meta.name.clone();
                        memory::apply(&mut sh.looper.lock(), m);
                        *sh.memory_name.lock() = name.clone();
                        sh.say(format!("Memory {:02} loaded: {}", n + 1, name));
                    }
                    Err(e) => {
                        // an empty memory clears the tracks, like selecting an empty memory on the RC-600
                        let mut l = sh.looper.lock();
                        let busy = l.tracks.iter().any(|t| matches!(t.state, TState::Recording | TState::Overdubbing));
                        if !busy {
                            for t in 0..N_TRACKS {
                                l.action(Action::Clear(t));
                            }
                        }
                        drop(l);
                        sh.memory_name.lock().clear();
                        sh.say(format!("Memory {:02}: {e}", n + 1));
                    }
                },
                Some(MemoryRequest::Write(n)) => {
                    let name = {
                        let nm = sh.memory_name.lock().clone();
                        if nm.trim().is_empty() { format!("Memory {:02}", n + 1) } else { nm }
                    };
                    let (meta, audio) = memory::snapshot(&sh.looper.lock(), &name);
                    match memory::write(n, &meta, &audio) {
                        Ok(()) => {
                            *sh.memory_names.lock() = memory::names();
                            sh.say(format!("Saved to memory {:02}", n + 1));
                        }
                        Err(e) => sh.say(format!("Couldn't save: {e}")),
                    }
                }
                None => {}
            }
            if let Some(rs) = sh.rhythm_request.lock().take() {
                match Rhythm::build(&rs) {
                    Ok((p, names)) => {
                        let sounds = beatpad::engine::compute_sounds(&p.kit);
                        let mut l = sh.looper.lock();
                        l.rhythm.engine.set_project(p, sounds);
                        l.rhythm.s = rs;
                        l.rhythm.names = names;
                        let idx = l.rhythm.s.pattern.min(l.rhythm.names.len().saturating_sub(1));
                        l.rhythm.select(idx);
                        sh.touch();
                    }
                    Err(e) => sh.say(format!("Couldn't open the BeatPad project: {e}")),
                }
            }
            if let Some(msg) = sh.looper.lock().message.take() {
                sh.say(msg);
            }
            if STANDALONE.load(Ordering::Relaxed) && last_save.elapsed() > Duration::from_secs(3) {
                last_save = Instant::now();
                let text = serde_json::to_string_pretty(&AppState::capture(&sh)).unwrap_or_default();
                if text != last_state {
                    let f = AppState::app_file();
                    let _ = std::fs::create_dir_all(f.parent().unwrap());
                    if std::fs::write(&f, &text).is_ok() {
                        last_state = text;
                    }
                }
            }
        }
    });
}

impl Plugin for Ouroboros {
    const NAME: &'static str = "Ouroboros";
    const VENDOR: &'static str = "William Maitland";
    const URL: &'static str = "https://github.com/anotherwildo/ouroboros";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(2),
            main_output_channels: NonZeroU32::new(2),
            ..AudioIOLayout::const_default()
        },
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(1),
            main_output_channels: NonZeroU32::new(2),
            ..AudioIOLayout::const_default()
        },
    ];

    const MIDI_INPUT: MidiConfig = MidiConfig::MidiCCs;
    const MIDI_OUTPUT: MidiConfig = MidiConfig::None;
    const SAMPLE_ACCURATE_AUTOMATION: bool = false;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        gui::create(self.shared.clone(), self.params.editor_state.clone())
    }

    fn initialize(&mut self, _layout: &AudioIOLayout, cfg: &BufferConfig, _ctx: &mut impl InitContext<Self>) -> bool {
        self.shared.looper.lock().set_sample_rate(cfg.sample_rate as f64, cfg.max_buffer_size as usize);
        self.shared.midi.start();
        start_worker(&self.shared);
        true
    }

    fn reset(&mut self) {
        self.follower = ClockFollower::default();
    }

    fn deactivate(&mut self) {}

    fn process(&mut self, buffer: &mut Buffer, _aux: &mut AuxiliaryBuffers, ctx: &mut impl ProcessContext<Self>) -> ProcessStatus {
        let n = buffer.samples();
        let t = ctx.transport();
        let sr = t.sample_rate as f64;
        let host = ExtClock { playing: t.playing, ppq: t.pos_beats(), tempo: t.tempo };
        let midi = self.shared.midi.clone();
        let direct = midi.settings.try_lock().map(|s| s.direct).unwrap_or(true);
        while let Some(ev) = ctx.next_event() {
            if let NoteEvent::MidiCC { channel, cc, value, .. } = ev {
                if !direct {
                    midi.host_cc(channel + 1, cc, (value * 127.0).round() as u8);
                }
            }
        }
        let master = self.params.master.smoothed.next_step(n as u32);

        let mut l = self.shared.looper.lock();
        midi.take_actions(|a| l.action(a));
        let ext = match l.cfg.clock {
            ClockSource::Host => host,
            ClockSource::MidiClock => self.follower.next(midi.clock(), n, sr),
            ClockSource::Internal => ExtClock::default(),
        };
        let chans = buffer.as_slice();
        if chans.len() >= 2 {
            let (a, b) = chans.split_at_mut(1);
            l.process(a[0], b[0], ext);
            for (x, y) in a[0].iter_mut().zip(b[0].iter_mut()) {
                *x *= master;
                *y *= master;
            }
        } else if let Some(c) = chans.first_mut() {
            let mut r = c.to_vec();
            l.process(c, &mut r, ext);
        }

        // MIDI clock out
        if l.cfg.send_clock {
            if l.clock_started || (l.running && !self.was_running) {
                midi.out(Out::Start);
            }
            for &tk in &l.clock_ticks {
                midi.out(Out::Clock(tk));
            }
            if l.clock_stopped || (!l.running && self.was_running) {
                midi.out(Out::Stop);
            }
        }
        self.was_running = l.running;
        l.clock_started = false;
        l.clock_stopped = false;

        // what the footswitch LEDs show
        if let Some(mut f) = midi.feedback.try_lock() {
            f.tracks = l.views();
            f.any_playing = l.tracks.iter().any(|t| matches!(t.state, TState::Playing | TState::Overdubbing | TState::Recording));
            f.can_undo_last = f.tracks.iter().any(|v| v.can_undo || v.can_redo);
            f.rhythm = l.rhythm.playing;
            f.beat_flash = l.running && l.ppq.rem_euclid(1.0) < 0.15;
        }
        ProcessStatus::KeepAlive
    }
}

impl Drop for Ouroboros {
    fn drop(&mut self) {
        self.shared.midi.shutdown();
    }
}

impl ClapPlugin for Ouroboros {
    const CLAP_ID: &'static str = "net.williammaitland.ouroboros";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Six-track live looper (RC-600 style) for the Morningstar MC6 Pro");
    const CLAP_MANUAL_URL: Option<&'static str> = Some(Self::URL);
    const CLAP_SUPPORT_URL: Option<&'static str> = Some(Self::URL);
    const CLAP_FEATURES: &'static [ClapFeature] = &[ClapFeature::AudioEffect, ClapFeature::Stereo, ClapFeature::Sampler, ClapFeature::Delay];
}

impl Vst3Plugin for Ouroboros {
    const VST3_CLASS_ID: [u8; 16] = *b"OuroborosLooper1";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[Vst3SubCategory::Fx, Vst3SubCategory::Delay];
}

nih_export_clap!(Ouroboros);
nih_export_vst3!(Ouroboros);
