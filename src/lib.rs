//! Ouroboros: a six-track live looper in the style of the BOSS RC-600, as a
//! CLAP/VST3 plugin and a standalone app, built to be played from a
//! MIDI footswitch or controller (with a ready-made bank for the Morningstar MC6 Pro).

mod gui;
pub mod inputs;
mod tutor;
pub use ouroboros_engine::{beatpad, edit, fx, looper, mc6, memory, platform, rhythm};
pub use ouroboros_jam as jam;
mod support;
pub mod midi_io;

use looper::{Action, ClockSource, Config, ExtClock, Looper, MemoryRequest, Pool, TState, TrackSettings, N_TRACKS};
use mc6::Mapping;
use midi_io::{ClockFollower, Midi, MidiSettings, Out};
use nih_plug::params::persist::PersistentField;
use nih_plug::prelude::*;
use nih_plug_egui::EguiState;
use parking_lot::Mutex;
use rhythm::{Rhythm, RhythmSettings};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Set by the standalone app before it starts.
pub static STANDALONE: AtomicBool = AtomicBool::new(false);

/// Everything the screen, the audio thread and the helper threads share.
pub struct Shared {
    pub looper: Mutex<Looper>,
    pub midi: Arc<Midi>,
    /// all the inputs the app has, for tracks with one of their own
    pub inputs: inputs::Inputs,
    pub memory_names: Mutex<Vec<String>>,
    pub memory_name: Mutex<String>,
    pub rhythm_request: Mutex<Option<RhythmSettings>>,
    pub status: Mutex<Option<(String, Instant)>>,
    pub jam: Mutex<JamState>,
    /// hands new jam audio ends (or none, to stop) to the audio thread
    pub jam_swap: Mutex<Option<Option<jam::client::AudioEnds>>>,
    /// send and listen levels, as f32 bits
    pub jam_send: AtomicU32,
    pub jam_listen: AtomicU32,
    worker_started: AtomicBool,
    changed: AtomicBool,
}

/// Jam settings kept between runs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct JamSettings {
    pub server: String,
    pub code: String,
    pub name: String,
    pub host_port: u16,
    pub send: f32,
    pub listen: f32,
}

impl Default for JamSettings {
    fn default() -> Self {
        Self {
            server: String::new(),
            code: String::new(),
            name: std::env::var("USER").unwrap_or_default(),
            host_port: jam::DEFAULT_PORT,
            send: 1.0,
            listen: 1.0,
        }
    }
}

/// The jam as the screen sees it.
#[derive(Default)]
pub struct JamState {
    pub settings: JamSettings,
    pub client: Option<jam::client::Client>,
    pub hosted: Option<jam::server::Hosted>,
    pub log: Arc<Mutex<Vec<String>>>,
}

impl Shared {
    /// Joins a session (hosting one here first when `host` is set).
    pub fn jam_start(&self, host: bool) {
        let mut j = self.jam.lock();
        j.client = None;
        j.hosted = None;
        let s = j.settings.clone();
        let server = if host {
            let log = j.log.clone();
            let logger = Box::new(move |m: String| {
                let mut l = log.lock();
                l.push(m);
                let n = l.len();
                if n > 50 {
                    l.drain(..n - 50);
                }
            });
            match jam::server::spawn(s.host_port, &s.code, logger) {
                Ok(h) => {
                    let addr = format!("127.0.0.1:{}", h.port);
                    j.hosted = Some(h);
                    addr
                }
                Err(e) => {
                    drop(j);
                    self.say(format!("Couldn't host on port {}: {e}", s.host_port));
                    return;
                }
            }
        } else {
            s.server.clone()
        };
        let (client, ends) = jam::client::join(&server, &s.code, &s.name);
        j.client = Some(client);
        *self.jam_swap.lock() = Some(Some(ends));
    }

    pub fn jam_stop(&self) {
        let mut j = self.jam.lock();
        j.client = None;
        j.hosted = None;
        *self.jam_swap.lock() = Some(None);
    }

    pub fn jam_levels(&self, send: f32, listen: f32) {
        self.jam_send.store(send.to_bits(), Ordering::Relaxed);
        self.jam_listen.store(listen.to_bits(), Ordering::Relaxed);
    }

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
    pub jam: JamSettings,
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
            jam: sh.jam.lock().settings.clone(),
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
        sh.jam_levels(self.jam.send, self.jam.listen);
        sh.jam.lock().settings = self.jam;
        if let Some(m) = self.mapping {
            *sh.midi.mapping.lock() = m;
        }
    }

    fn app_file() -> std::path::PathBuf {
        platform::config_home().join("ouroboros").join("app.json")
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
}

/// The plugin, or, with `ALL`, the app, which has all of the audio interface's inputs as well.
pub struct Looping<const ALL: bool> {
    params: Arc<OuroborosParams>,
    shared: Arc<Shared>,
    follower: ClockFollower,
    was_running: bool,
    jam: Option<jam::client::AudioEnds>,
}

/// The plugin.
pub type Ouroboros = Looping<false>;
/// The app.
pub type App = Looping<true>;

impl<const ALL: bool> Default for Looping<ALL> {
    fn default() -> Self {
        let looper = Looper::new(48000.0, Pool::start(96));
        let midi = Midi::new();
        let shared = Arc::new(Shared {
            looper: Mutex::new(looper),
            midi,
            inputs: Default::default(),
            memory_names: Mutex::new(memory::names()),
            memory_name: Mutex::new(String::new()),
            rhythm_request: Mutex::new(None),
            status: Mutex::new(None),
            jam: Mutex::new(JamState::default()),
            jam_swap: Mutex::new(None),
            jam_send: AtomicU32::new(1.0f32.to_bits()),
            jam_listen: AtomicU32::new(1.0f32.to_bits()),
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
        });
        Self { params, shared, follower: ClockFollower::default(), was_running: false, jam: None }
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
        let mut watch = inputs::Watch::default();
        let mut looked = Instant::now();
        let testing = std::env::var_os("OUROBOROS_AUDIO_TEST").is_some();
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
            if STANDALONE.load(Ordering::Relaxed) && looked.elapsed() > Duration::from_millis(250) {
                looked = Instant::now();
                watch.look(&sh.inputs);
                if testing {
                    let on: Vec<String> = (0..inputs::N).map(|c| format!("{:.2}", sh.inputs.peak(c))).collect();
                    nih_log!("Inputs: {}, main {:?}", on.join(" "), sh.inputs.main());
                }
                sh.inputs.fall();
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

const STEREO: AudioIOLayout = AudioIOLayout {
    main_input_channels: NonZeroU32::new(2),
    main_output_channels: NonZeroU32::new(2),
    ..AudioIOLayout::const_default()
};

/// Stereo, plus the interface's inputs just as they are.
const ALL_INPUTS: AudioIOLayout = AudioIOLayout {
    aux_input_ports: &[new_nonzero_u32(inputs::N as u32)],
    names: PortNames { aux_inputs: &["Track inputs"], ..PortNames::const_default() },
    ..STEREO
};

impl<const ALL: bool> Plugin for Looping<ALL> {
    const NAME: &'static str = "Ouroboros";
    const VENDOR: &'static str = "William Maitland";
    const URL: &'static str = "https://github.com/anotherwildo/ouroboros";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = if ALL { &[ALL_INPUTS] } else { &[STEREO] };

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
        memory::set_sample_rate(&mut self.shared.looper.lock(), cfg.sample_rate as f64, cfg.max_buffer_size as usize);
        self.shared.midi.start();
        start_worker(&self.shared);
        true
    }

    fn reset(&mut self) {
        self.follower = ClockFollower::default();
    }

    fn deactivate(&mut self) {}

    fn process(&mut self, buffer: &mut Buffer, aux: &mut AuxiliaryBuffers, ctx: &mut impl ProcessContext<Self>) -> ProcessStatus {
        let n = buffer.samples();
        let t = ctx.transport();
        let sr = t.sample_rate as f64;
        let host = ExtClock { playing: t.playing, ppq: t.pos_beats(), tempo: t.tempo };
        let midi = self.shared.midi.clone();
        let direct = midi.settings.try_lock().map(|s| s.direct).unwrap_or(true);
        while let Some(ev) = ctx.next_event() {
            if direct {
                continue;
            }
            match ev {
                NoteEvent::MidiCC { channel, cc, value, .. } => {
                    midi.host_msg(mc6::Kind::Cc, channel + 1, cc, (value * 127.0).round() as u8)
                }
                NoteEvent::NoteOn { channel, note, velocity, .. } => {
                    midi.host_msg(mc6::Kind::Note, channel + 1, note, (velocity * 127.0).round().max(1.0) as u8)
                }
                NoteEvent::MidiProgramChange { channel, program, .. } => {
                    midi.host_msg(mc6::Kind::Program, channel + 1, program, 127)
                }
                _ => {}
            }
        }

        let mut l = self.shared.looper.lock();
        midi.take_actions(|a, v| l.control(a, v));
        let ext = match l.cfg.clock {
            ClockSource::Host => host,
            ClockSource::MidiClock => self.follower.next(midi.clock(), n, sr),
            ClockSource::Internal => ExtClock::default(),
        };
        // the interface's inputs, in the app
        let mut all: [&[f32]; inputs::N] = [&[]; inputs::N];
        if let Some(b) = aux.inputs.first_mut() {
            for (a, c) in all.iter_mut().zip(b.as_slice_immutable()) {
                *a = c;
            }
            self.shared.inputs.listen(&all);
        }
        let all = looper::Inputs { channels: &all, at: 0, main: self.shared.inputs.main() };
        let chans = buffer.as_slice();
        if let Some(mut swap) = self.shared.jam_swap.try_lock() {
            if let Some(ends) = swap.take() {
                self.jam = ends;
            }
        }
        let send = f32::from_bits(self.shared.jam_send.load(Ordering::Relaxed));
        let listen = f32::from_bits(self.shared.jam_listen.load(Ordering::Relaxed));
        if chans.len() >= 2 {
            let (a, b) = chans.split_at_mut(1);
            l.process_with(a[0], b[0], ext, &all);
            // the jam: send what you hear of yourself, then add the others
            if let Some(j) = self.jam.as_mut() {
                j.process(a[0], b[0], sr as f32, send, listen);
            }
        } else if let Some(c) = chans.first_mut() {
            let mut r = c.to_vec();
            l.process_with(c, &mut r, ext, &all);
            if let Some(j) = self.jam.as_mut() {
                j.process(c, &mut r, sr as f32, send, listen);
            }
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

impl<const ALL: bool> Drop for Looping<ALL> {
    fn drop(&mut self) {
        self.shared.midi.shutdown();
    }
}

impl ClapPlugin for Ouroboros {
    const CLAP_ID: &'static str = "net.williammaitland.ouroboros";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Six-track live looper (RC-600 style) for any MIDI controller");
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
