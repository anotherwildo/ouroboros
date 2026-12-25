//! The looper: six stereo tracks in the style of the BOSS RC-600, with a
//! shared clock (internal, the host's, or MIDI clock), quantized actions,
//! undo/redo, track and input effects, and a BeatPad rhythm guide.
//!
//! Loop audio lives in fixed-size chunks handed out by a pool that a
//! background thread keeps filled, so recording doesn't allocate on the
//! audio thread. Overdubs save the chunks they change (copy-on-write), which
//! is what undo and redo swap back in.

use crate::edit::Recorder;
use crate::fx::{FxSettings, FxUnit};
use crate::rhythm::Rhythm;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

pub const N_TRACKS: usize = 6;
/// Frames per chunk of loop audio.
pub const CHUNK: usize = 1 << 15;
/// Longest loop, in chunks (about 46 minutes at 48 kHz).
pub const MAX_CHUNKS: usize = 4096;
const UNDO_LEVELS: usize = 8;

pub type Chunk = Box<[f32]>; // CHUNK stereo frames, interleaved

pub fn new_chunk() -> Chunk {
    vec![0.0f32; CHUNK * 2].into_boxed_slice()
}

// ---------------------------------------------------------------- pool

/// Zeroed chunks, made ahead of time by a background thread.
pub struct Pool {
    rx: Receiver<Chunk>,
    back: Sender<Chunk>,
    avail: Arc<AtomicUsize>,
}

impl Pool {
    /// Starts the thread that keeps `target` chunks ready.
    pub fn start(target: usize) -> Self {
        let (tx, rx) = channel::<Chunk>();
        let (back, back_rx) = channel::<Chunk>();
        let avail = Arc::new(AtomicUsize::new(0));
        let a2 = avail.clone();
        std::thread::Builder::new()
            .name("ouroboros-pool".into())
            .spawn(move || loop {
                // recycle what came back
                while let Ok(mut c) = back_rx.try_recv() {
                    if a2.load(Ordering::Relaxed) < target * 2 {
                        c.fill(0.0);
                        if tx.send(c).is_err() {
                            return;
                        }
                        a2.fetch_add(1, Ordering::Relaxed);
                    }
                }
                while a2.load(Ordering::Relaxed) < target {
                    if tx.send(new_chunk()).is_err() {
                        return;
                    }
                    a2.fetch_add(1, Ordering::Relaxed);
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            })
            .expect("pool thread");
        Self { rx, back, avail }
    }

    /// A pool with no thread (tests): it allocates on demand.
    pub fn inline() -> Self {
        let (_tx, rx) = channel::<Chunk>();
        let (back, _r) = channel::<Chunk>();
        std::mem::forget(_r);
        Self { rx, back, avail: Arc::new(AtomicUsize::new(0)) }
    }

    pub fn take(&self) -> Chunk {
        match self.rx.try_recv() {
            Ok(c) => {
                self.avail.fetch_sub(1, Ordering::Relaxed);
                c
            }
            Err(_) => new_chunk(), // pool ran dry: allocate rather than drop audio
        }
    }

    pub fn give(&self, c: Chunk) {
        let _ = self.back.send(c);
    }
}

// ---------------------------------------------------------------- settings

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ClockSource {
    /// The DAW's tempo and transport (plugin only).
    #[default]
    Host,
    /// Own clock: tempo from the first loop, tap tempo, or typed in.
    Internal,
    /// Follow MIDI clock (from BeatPad, the MC6 Pro or anything else).
    MidiClock,
}

/// How the two input channels are used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum InputMode {
    /// Left and right as they come.
    #[default]
    Stereo,
    /// Input 1 (left) on both sides: a guitar or mic in input 1.
    Left,
    /// Input 2 (right) on both sides.
    Right,
    /// Both inputs mixed to mono.
    Mix,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Quantize {
    Off,
    Beat,
    #[default]
    Measure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum RecAction {
    /// REC → DUB → PLAY (the RC-600 default)
    #[default]
    RecDub,
    /// REC → PLAY → DUB
    RecPlay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PlayMode {
    /// Tracks play together.
    #[default]
    Multi,
    /// One track at a time; starting one stops the others.
    Single,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum StartMode {
    #[default]
    Immediate,
    FadeIn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum StopMode {
    #[default]
    Immediate,
    FadeOut,
    /// Finish the loop, then stop.
    LoopEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DubMode {
    #[default]
    Overdub,
    /// Replace what's there while dubbing.
    Replace,
}

/// Loop length: free, auto (whole measures on the clock), or a fixed count of measures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Measures {
    #[default]
    Auto,
    Free,
    Bars(u32),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackSettings {
    pub level: f32,
    pub pan: f32,
    pub reverse: bool,
    pub one_shot: bool,
    /// Lock this track to the clock (RC-600 "loop sync").
    pub sync: bool,
    pub measures: Measures,
    pub start: StartMode,
    pub stop: StopMode,
    pub dub: DubMode,
    /// Record from the input (off = this track ignores the input).
    pub input: bool,
    /// An input of the interface for this track alone; None for the looper's main input.
    pub source: Option<Source>,
    pub fx: FxSettings,
    pub name: String,
}

/// Inputs of the audio interface (in the app, see `Looper::process_with`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// counted from 0
    pub first: usize,
    /// two inputs, left and right; otherwise one, heard on both sides
    pub stereo: bool,
}

impl Source {
    pub fn inputs(self) -> std::ops::Range<usize> {
        self.first..self.first + 1 + self.stereo as usize
    }

    /// "3", or "3+4"
    pub fn label(self) -> String {
        if self.stereo { format!("{}+{}", self.first + 1, self.first + 2) } else { format!("{}", self.first + 1) }
    }
}

impl Default for TrackSettings {
    fn default() -> Self {
        Self {
            level: 0.8, pan: 0.0, reverse: false, one_shot: false, sync: true,
            measures: Measures::Auto, start: StartMode::Immediate, stop: StopMode::Immediate,
            dub: DubMode::Overdub, input: true, source: None, fx: FxSettings::default(), name: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub clock: ClockSource,
    pub tempo: f64,
    pub beats_per_measure: u32,
    pub quantize: Quantize,
    pub rec_action: RecAction,
    pub play_mode: PlayMode,
    /// The first loop sets the tempo (internal clock, nothing else playing).
    pub tempo_from_first_loop: bool,
    /// Pressing record on an empty track waits for you to play.
    pub auto_rec: bool,
    pub auto_rec_threshold: f32,
    /// Stop loops when the DAW or MIDI clock stops, restart them on start.
    pub follow_transport: bool,
    pub monitor_input: bool,
    pub input_mode: InputMode,
    pub input_fx: FxSettings,
    pub master: f32,
    /// Fades last this many beats.
    pub fade_beats: f64,
    /// Count in one measure with the rhythm before the first recording.
    pub count_in: bool,
    pub send_clock: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            clock: ClockSource::Host, tempo: 120.0, beats_per_measure: 4,
            quantize: Quantize::Measure, rec_action: RecAction::RecDub, play_mode: PlayMode::Multi,
            tempo_from_first_loop: true, auto_rec: false, auto_rec_threshold: 0.05,
            follow_transport: true, monitor_input: true, input_mode: InputMode::Stereo, input_fx: FxSettings::default(),
            master: 1.0, fade_beats: 4.0, count_in: false, send_clock: false,
        }
    }
}

// ---------------------------------------------------------------- actions

/// Everything a footswitch, the screen or a MIDI message can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub enum Action {
    RecPlay(usize),
    /// Stop a playing track; on a stopped track, clear it.
    StopClear(usize),
    Stop(usize),
    Clear(usize),
    UndoRedo(usize),
    Reverse(usize),
    TrackFx(usize),
    /// Undo/redo on the last track recorded or dubbed.
    UndoRedoLast,
    AllStartStop,
    StopAll,
    ClearAll,
    TogglePlayMode,
    ToggleRecAction,
    Rhythm,
    CountIn,
    TapTempo,
    InputFx,
    MemoryPrev,
    MemoryNext,
    MemoryWrite,
    /// Continuous (knob, fader, expression pedal): a track's level.
    TrackLevel(usize),
    /// Continuous: a track's FX mix.
    TrackFxMix(usize),
    /// Continuous: the output level.
    MasterLevel,
    /// Continuous: the rhythm guide's level.
    RhythmLevel,
}

impl Action {
    pub fn label(self) -> String {
        match self {
            Action::RecPlay(t) => format!("Rec/Dub/Play {}", t + 1),
            Action::StopClear(t) => format!("Stop/Clear {}", t + 1),
            Action::Stop(t) => format!("Stop {}", t + 1),
            Action::Clear(t) => format!("Clear {}", t + 1),
            Action::UndoRedo(t) => format!("Undo/Redo {}", t + 1),
            Action::Reverse(t) => format!("Reverse {}", t + 1),
            Action::TrackFx(t) => format!("Track FX {}", t + 1),
            Action::UndoRedoLast => "Undo/Redo (last)".into(),
            Action::AllStartStop => "All start/stop".into(),
            Action::StopAll => "Stop all".into(),
            Action::ClearAll => "Clear all".into(),
            Action::TogglePlayMode => "Multi/Single".into(),
            Action::ToggleRecAction => "Rec→Dub / Rec→Play".into(),
            Action::Rhythm => "Rhythm start/stop".into(),
            Action::CountIn => "Count-in on/off".into(),
            Action::TapTempo => "Tap tempo".into(),
            Action::InputFx => "Input FX on/off".into(),
            Action::MemoryPrev => "Memory −".into(),
            Action::MemoryNext => "Memory +".into(),
            Action::MemoryWrite => "Write memory".into(),
            Action::TrackLevel(t) => format!("Level {} (knob/pedal)", t + 1),
            Action::TrackFxMix(t) => format!("FX mix {} (knob/pedal)", t + 1),
            Action::MasterLevel => "Output level (knob/pedal)".into(),
            Action::RhythmLevel => "Rhythm level (knob/pedal)".into(),
        }
    }

    pub fn all() -> Vec<Action> {
        let mut v = vec![];
        for t in 0..N_TRACKS {
            v.extend([Action::RecPlay(t), Action::StopClear(t), Action::Stop(t), Action::Clear(t),
                Action::UndoRedo(t), Action::Reverse(t), Action::TrackFx(t)]);
        }
        v.extend([Action::UndoRedoLast, Action::AllStartStop, Action::StopAll, Action::ClearAll,
            Action::TogglePlayMode, Action::ToggleRecAction, Action::Rhythm, Action::CountIn,
            Action::TapTempo, Action::InputFx, Action::MemoryPrev, Action::MemoryNext, Action::MemoryWrite]);
        for t in 0..N_TRACKS {
            v.push(Action::TrackLevel(t));
        }
        for t in 0..N_TRACKS {
            v.push(Action::TrackFxMix(t));
        }
        v.extend([Action::MasterLevel, Action::RhythmLevel]);
        v
    }

    /// Follows a knob, fader or pedal (0–127) rather than a press.
    pub fn is_continuous(self) -> bool {
        matches!(self, Action::TrackLevel(_) | Action::TrackFxMix(_) | Action::MasterLevel | Action::RhythmLevel)
    }
}

// ---------------------------------------------------------------- tracks

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TState {
    #[default]
    Empty,
    /// Waiting for input above the threshold (auto rec).
    Armed,
    Recording,
    Overdubbing,
    Playing,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Pend {
    StartRec,
    EndRec,
    Dub,
    Play,
    Stop,
}

struct Layer {
    saved: Vec<(usize, Chunk)>,
}

pub struct Track {
    pub s: TrackSettings,
    pub state: TState,
    chunks: Vec<Chunk>,
    /// Loop length in frames (0 = nothing recorded).
    pub len: usize,
    /// Loop length in beats when synced (0 = free).
    pub len_beats: f64,
    /// Clock position where the loop's first frame sits.
    start_ppq: f64,
    synced: bool,
    rec_pos: usize,
    rec_target_beats: Option<f64>,
    rec_end_beats: Option<f64>,
    after_rec: Pend,
    free_pos: f64,
    /// Last position read, 0..1 (for the screen and LEDs).
    pub phase: f32,
    pending: Option<(Pend, f64)>,
    undo: Vec<Layer>,
    redo: Vec<Layer>,
    layer: Option<Layer>,
    touched: Vec<bool>,
    last_was_undo: bool,
    gain: f32,
    gain_to: f32,
    gain_step: f32,
    stop_after_fade: bool,
    /// Stopped by the transport; restart when it starts again.
    resume: bool,
    fx: FxUnit,
    /// the input effects on this track's own input
    in_fx: FxUnit,
    pub peak: f32,
    pub version: u32,
}

impl Track {
    fn new(sr: f32) -> Self {
        Self {
            s: TrackSettings::default(), state: TState::Empty, chunks: Vec::with_capacity(MAX_CHUNKS),
            len: 0, len_beats: 0.0, start_ppq: 0.0, synced: false, rec_pos: 0, rec_target_beats: None,
            rec_end_beats: None, after_rec: Pend::Play,
            free_pos: 0.0, phase: 0.0, pending: None, undo: vec![], redo: vec![],
            layer: None, touched: Vec::with_capacity(MAX_CHUNKS), last_was_undo: false,
            gain: 1.0, gain_to: 1.0, gain_step: 0.0, stop_after_fade: false, resume: false,
            fx: FxUnit::new(sr), in_fx: FxUnit::new(sr), peak: 0.0, version: 0,
        }
    }

    pub fn has_loop(&self) -> bool {
        self.len > 0
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty() || self.layer.is_some()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn is_active(&self) -> bool {
        matches!(self.state, TState::Recording | TState::Overdubbing | TState::Playing | TState::Armed)
    }

    /// One stereo frame of the loop (for drawing waveforms).
    #[inline]
    pub fn sample(&self, f: usize) -> (f32, f32) {
        if f < self.len { self.read(f) } else { (0.0, 0.0) }
    }

    #[inline]
    fn read(&self, f: usize) -> (f32, f32) {
        let c = &self.chunks[f / CHUNK];
        let o = (f % CHUNK) * 2;
        (c[o], c[o + 1])
    }

    #[inline]
    fn read_interp(&self, pos: f64) -> (f32, f32) {
        let i = pos as usize % self.len;
        let fr = (pos - pos.floor()) as f32;
        let a = self.read(i);
        let b = self.read((i + 1) % self.len);
        (a.0 + (b.0 - a.0) * fr, a.1 + (b.1 - a.1) * fr)
    }

    fn clear(&mut self, pool: &Pool) {
        for c in self.chunks.drain(..) {
            pool.give(c);
        }
        for l in self.undo.drain(..).chain(self.redo.drain(..)).chain(self.layer.take()) {
            for (_, c) in l.saved {
                pool.give(c);
            }
        }
        self.state = TState::Empty;
        self.len = 0;
        self.len_beats = 0.0;
        self.pending = None;
        self.rec_target_beats = None;
        self.rec_end_beats = None;
        self.phase = 0.0;
        self.resume = false;
        self.version += 1;
    }

    /// Remember the chunk's current contents before a dub changes it.
    fn touch(&mut self, k: usize, pool: &Pool) {
        if let Some(layer) = &mut self.layer {
            if k < self.touched.len() && !self.touched[k] {
                self.touched[k] = true;
                let mut copy = pool.take();
                copy.copy_from_slice(&self.chunks[k]);
                layer.saved.push((k, copy));
            }
        }
    }

    fn begin_layer(&mut self, pool: &Pool) {
        self.end_layer(pool);
        self.touched.clear();
        self.touched.resize(self.chunks.len(), false);
        self.layer = Some(Layer { saved: Vec::with_capacity(self.chunks.len()) });
    }

    fn end_layer(&mut self, pool: &Pool) {
        if let Some(l) = self.layer.take() {
            if l.saved.is_empty() {
                return;
            }
            for r in self.redo.drain(..) {
                for (_, c) in r.saved {
                    pool.give(c);
                }
            }
            self.undo.push(l);
            if self.undo.len() > UNDO_LEVELS {
                for (_, c) in self.undo.remove(0).saved {
                    pool.give(c);
                }
            }
            self.last_was_undo = false;
        }
    }

    fn swap_layer(&mut self, mut l: Layer) -> Layer {
        for (k, c) in l.saved.iter_mut() {
            if *k < self.chunks.len() {
                std::mem::swap(&mut self.chunks[*k], c);
            }
        }
        self.version += 1;
        l
    }

    fn undo_redo(&mut self, pool: &Pool) {
        if self.state == TState::Overdubbing {
            self.end_layer(pool);
            self.state = TState::Playing;
        }
        if self.last_was_undo && !self.redo.is_empty() {
            let l = self.redo.pop().unwrap();
            let l = self.swap_layer(l);
            self.undo.push(l);
            self.last_was_undo = !self.redo.is_empty();
        } else if let Some(l) = self.undo.pop() {
            let l = self.swap_layer(l);
            self.redo.push(l);
            self.last_was_undo = true;
        } else if !self.redo.is_empty() {
            let l = self.redo.pop().unwrap();
            let l = self.swap_layer(l);
            self.undo.push(l);
        }
    }

    fn fade(&mut self, to: f32, frames: f64) {
        self.gain_to = to;
        self.gain_step = if frames <= 1.0 { 1.0 } else { 1.0 / frames as f32 };
        if frames <= 1.0 {
            self.gain = to;
        }
    }

    /// Copy the loop out as interleaved stereo (saving memories).
    pub fn export(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.len * 2);
        let mut left = self.len;
        for c in &self.chunks {
            let n = left.min(CHUNK);
            out.extend_from_slice(&c[..n * 2]);
            left -= n;
            if left == 0 {
                break;
            }
        }
        out
    }

    /// How many chunks of audio the loop uses.
    pub fn chunk_count(&self) -> usize {
        self.len.div_ceil(CHUNK).min(self.chunks.len())
    }

    /// One chunk of the loop (interleaved stereo, CHUNK frames; the last one is
    /// only filled up to `len`). Lets a host copy a loop out a piece at a time
    /// from the audio thread, without a long lock or allocating there.
    pub fn chunk(&self, i: usize) -> Option<&[f32]> {
        if i < self.chunk_count() {
            self.chunks.get(i).map(|c| &c[..])
        } else {
            None
        }
    }

    /// Build chunk storage from interleaved stereo (loading memories). Runs
    /// off the audio thread; the result is moved in with `install`.
    pub fn build_chunks(data: &[f32]) -> Vec<Chunk> {
        data.chunks(CHUNK * 2)
            .map(|d| {
                let mut c = new_chunk();
                c[..d.len()].copy_from_slice(d);
                c
            })
            .collect()
    }
}

// ---------------------------------------------------------------- clock

/// What the host or the MIDI clock reports for this block.
#[derive(Clone, Copy, Debug, Default)]
pub struct ExtClock {
    pub playing: bool,
    pub ppq: Option<f64>,
    pub tempo: Option<f64>,
}

/// All the inputs of the audio interface, for one block.
#[derive(Clone, Copy, Debug, Default)]
pub struct Inputs<'a> {
    pub channels: &'a [&'a [f32]],
    /// where this block starts in them
    pub at: usize,
    /// which of them the main input is: the first, and how many (0 if it isn't one of them)
    pub main: (usize, usize),
}

impl Inputs<'_> {
    /// Input `c`, or silence if there's no such input.
    fn read(&self, c: usize, out: &mut [f32]) {
        match self.channels.get(c).and_then(|x| x.get(self.at..self.at + out.len())) {
            Some(x) => out.copy_from_slice(x),
            None => out.fill(0.0),
        }
    }
}

/// Snapshot of track states for the screen and the MC6 Pro LEDs.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct TrackView {
    pub state: TState,
    pub waiting: bool,
    pub has_loop: bool,
    pub phase: f32,
    pub fx_on: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub resume: bool,
}

pub struct Looper {
    pub cfg: Config,
    pub tracks: Vec<Track>,
    pub rhythm: Rhythm,
    pool: Pool,
    sr: f64,
    // clock
    pub ppq: f64,
    pub tempo: f64,
    pub running: bool,
    ext_playing: bool,
    tempo_known: bool,
    count_in_until: Option<f64>,
    taps: Vec<f64>,
    tapped: bool,
    clock_shift: f64,
    frames: u64,
    last_track: usize,
    input_fx: FxUnit,
    scratch: Vec<[Vec<f32>; 2]>,
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    /// what the tracks with an input of their own hear
    own: Vec<[Vec<f32>; 2]>,
    pub in_peak: f32,
    pub out_peak: f32,
    /// MIDI clock ticks crossed in the last block (sample offset), for clock out.
    pub clock_ticks: Vec<u32>,
    pub clock_started: bool,
    pub clock_stopped: bool,
    pub memory: usize,
    pub memory_request: Option<MemoryRequest>,
    pub message: Option<String>,
    /// Recording the output to a file.
    pub recorder: Option<Recorder>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MemoryRequest {
    Load(usize),
    Write(usize),
}

impl Looper {
    pub fn new(sr: f64, pool: Pool) -> Self {
        let tracks = (0..N_TRACKS).map(|_| Track::new(sr as f32)).collect();
        Self {
            cfg: Config::default(), tracks, rhythm: Rhythm::new(), pool, sr,
            ppq: 0.0, tempo: 120.0, running: false, ext_playing: false, tempo_known: false,
            count_in_until: None, taps: vec![], tapped: false, clock_shift: 0.0, frames: 0, last_track: 0,
            input_fx: FxUnit::new(sr as f32),
            scratch: (0..N_TRACKS).map(|_| [vec![0.0; 8192], vec![0.0; 8192]]).collect(),
            in_l: vec![0.0; 8192], in_r: vec![0.0; 8192],
            own: (0..N_TRACKS).map(|_| [vec![0.0; 8192], vec![0.0; 8192]]).collect(), in_peak: 0.0, out_peak: 0.0,
            clock_ticks: Vec::with_capacity(256), clock_started: false, clock_stopped: false,
            memory: 0, memory_request: None, message: None, recorder: None,
        }
    }

    pub fn set_sample_rate(&mut self, sr: f64, max_block: usize) {
        if (sr - self.sr).abs() > 0.5 {
            self.sr = sr;
            for t in &mut self.tracks {
                t.fx = FxUnit::new(sr as f32);
                t.in_fx = FxUnit::new(sr as f32);
            }
            self.input_fx = FxUnit::new(sr as f32);
        }
        let n = max_block.max(64);
        if self.in_l.len() < n {
            self.in_l = vec![0.0; n];
            self.in_r = vec![0.0; n];
            for s in self.scratch.iter_mut().chain(&mut self.own) {
                *s = [vec![0.0; n], vec![0.0; n]];
            }
        }
        self.rhythm.set_sample_rate(sr);
    }

    pub fn sample_rate(&self) -> f64 {
        self.sr
    }

    fn fpb(&self) -> f64 {
        self.sr * 60.0 / self.tempo.max(20.0)
    }

    fn measure(&self) -> f64 {
        self.cfg.beats_per_measure.max(1) as f64
    }

    pub fn has_any_loop(&self) -> bool {
        self.tracks.iter().any(|t| t.has_loop())
    }

    fn anything_active(&self) -> bool {
        self.tracks.iter().any(|t| t.is_active() || t.pending.is_some())
            || self.rhythm.playing
            || self.count_in_until.is_some()
    }

    /// Next quantize point at or after `ppq` (or `ppq` itself if not quantizing).
    fn quant_point(&self, ppq: f64, q: Quantize) -> f64 {
        let grid = match q {
            Quantize::Off => return ppq,
            Quantize::Beat => 1.0,
            Quantize::Measure => self.measure(),
        };
        let k = ppq / grid;
        // presses just after a boundary land on it (a little "late press" grace)
        let grace = 0.06 / grid;
        if k - k.floor() < grace {
            return ppq; // treat as on time
        }
        k.ceil() * grid
    }

    fn quantizing(&self) -> bool {
        self.running && self.tempo_known && self.cfg.quantize != Quantize::Off
    }

    pub fn views(&self) -> [TrackView; N_TRACKS] {
        let mut v = [TrackView::default(); N_TRACKS];
        for (i, t) in self.tracks.iter().enumerate() {
            v[i] = TrackView {
                state: t.state, waiting: t.pending.is_some() || t.state == TState::Armed,
                has_loop: t.has_loop(), phase: t.phase, fx_on: t.s.fx.on,
                can_undo: t.can_undo(), can_redo: t.can_redo(), resume: t.resume,
            };
        }
        v
    }

    // ------------------------------------------------------------ actions

    /// A control from a MIDI controller: presses act, continuous controls
    /// (knobs, faders, pedals) set a level from 0–127.
    pub fn control(&mut self, a: Action, v: u8) {
        let x = v.min(127) as f32 / 127.0;
        match a {
            Action::TrackLevel(t) => self.tracks[t].s.level = x * 1.25,
            Action::TrackFxMix(t) => self.tracks[t].s.fx.mix = x,
            Action::MasterLevel => self.cfg.master = x * 1.25,
            Action::RhythmLevel => self.rhythm.s.level = x * 1.2,
            _ => self.action(a),
        }
    }

    pub fn action(&mut self, a: Action) {
        match a {
            Action::RecPlay(t) => self.rec_play(t),
            Action::StopClear(t) => {
                if self.tracks[t].state == TState::Stopped && self.tracks[t].pending.is_none() {
                    self.clear(t);
                } else {
                    self.stop(t);
                }
            }
            Action::Stop(t) => self.stop(t),
            Action::Clear(t) => self.clear(t),
            Action::UndoRedo(t) => {
                let tr = &mut self.tracks[t];
                tr.undo_redo(&self.pool);
            }
            Action::UndoRedoLast => {
                let t = self.last_track;
                self.tracks[t].undo_redo(&self.pool);
            }
            Action::Reverse(t) => self.tracks[t].s.reverse = !self.tracks[t].s.reverse,
            Action::TrackFx(t) => self.tracks[t].s.fx.on = !self.tracks[t].s.fx.on,
            Action::AllStartStop => {
                if self.tracks.iter().any(|t| matches!(t.state, TState::Playing | TState::Overdubbing | TState::Recording)) {
                    for t in 0..N_TRACKS {
                        self.stop(t);
                    }
                } else {
                    let restart = !self.running;
                    for t in 0..N_TRACKS {
                        if self.tracks[t].state == TState::Stopped {
                            self.start_play(t, restart);
                        }
                    }
                }
            }
            Action::StopAll => {
                for t in 0..N_TRACKS {
                    self.stop(t);
                }
            }
            Action::ClearAll => {
                for t in 0..N_TRACKS {
                    self.clear(t);
                }
                self.rhythm.playing = false;
            }
            Action::TogglePlayMode => {
                self.cfg.play_mode = match self.cfg.play_mode {
                    PlayMode::Multi => PlayMode::Single,
                    PlayMode::Single => PlayMode::Multi,
                }
            }
            Action::ToggleRecAction => {
                self.cfg.rec_action = match self.cfg.rec_action {
                    RecAction::RecDub => RecAction::RecPlay,
                    RecAction::RecPlay => RecAction::RecDub,
                }
            }
            Action::Rhythm => {
                self.rhythm.playing = !self.rhythm.playing;
                if self.rhythm.playing && !self.running {
                    self.start_clock();
                }
            }
            Action::CountIn => self.cfg.count_in = !self.cfg.count_in,
            Action::TapTempo => self.tap(),
            Action::InputFx => self.cfg.input_fx.on = !self.cfg.input_fx.on,
            Action::MemoryPrev => {
                self.memory = (self.memory + 98) % 99;
                self.memory_request = Some(MemoryRequest::Load(self.memory));
            }
            Action::MemoryNext => {
                self.memory = (self.memory + 1) % 99;
                self.memory_request = Some(MemoryRequest::Load(self.memory));
            }
            Action::MemoryWrite => self.memory_request = Some(MemoryRequest::Write(self.memory)),
            Action::TrackLevel(_) | Action::TrackFxMix(_) | Action::MasterLevel | Action::RhythmLevel => {}
        }
    }

    fn tap(&mut self) {
        let now = self.frames as f64 / self.sr;
        if let Some(&last) = self.taps.last() {
            if now - last > 2.0 {
                self.taps.clear();
            }
        }
        self.taps.push(now);
        if self.taps.len() > 5 {
            self.taps.remove(0);
        }
        if self.taps.len() >= 2 && self.cfg.clock == ClockSource::Internal {
            let d = (self.taps[self.taps.len() - 1] - self.taps[0]) / (self.taps.len() - 1) as f64;
            if d > 0.2 && d < 2.0 && !self.has_any_loop() {
                self.cfg.tempo = (60.0 / d * 10.0).round() / 10.0;
                self.tempo = self.cfg.tempo;
                self.tapped = true;
            }
        }
    }

    fn start_clock(&mut self) {
        self.running = true;
        self.ppq = 0.0;
        self.clock_started = true;
        for t in &mut self.tracks {
            t.start_ppq = 0.0;
            t.free_pos = 0.0;
        }
    }

    /// Whether a new recording should define the tempo.
    fn free_first_loop(&self) -> bool {
        self.cfg.clock == ClockSource::Internal
            && self.cfg.tempo_from_first_loop
            && !self.has_any_loop()
            && !self.rhythm.playing
            && !self.tracks.iter().any(|t| t.state == TState::Recording)
    }

    fn schedule(&mut self, t: usize, p: Pend, q: Quantize) {
        let at = if self.quantizing() && self.tracks[t].s.sync { self.quant_point(self.ppq, q) } else { f64::NEG_INFINITY };
        self.tracks[t].pending = Some((p, at));
    }

    fn rec_play(&mut self, t: usize) {
        self.last_track = t;
        let q = self.cfg.quantize;
        let state = self.tracks[t].state;
        // pressing again while something waits cancels the wait
        if let Some((p, _)) = self.tracks[t].pending {
            if p != Pend::EndRec {
                self.tracks[t].pending = None;
                if state == TState::Armed {
                    self.tracks[t].state = TState::Empty;
                }
                return;
            }
        }
        match state {
            TState::Empty => {
                if self.cfg.play_mode == PlayMode::Single {
                    self.stop_others(t);
                }
                if self.cfg.auto_rec {
                    self.tracks[t].state = TState::Armed;
                    return;
                }
                self.begin_record(t);
            }
            TState::Armed => self.tracks[t].state = TState::Empty,
            TState::Recording => {
                let next = match self.cfg.rec_action {
                    RecAction::RecDub => Pend::Dub,
                    RecAction::RecPlay => Pend::Play,
                };
                self.end_record(t, next);
            }
            TState::Overdubbing => {
                let pool = &self.pool;
                self.tracks[t].end_layer(pool);
                self.tracks[t].state = TState::Playing;
            }
            TState::Playing => {
                let pool = &self.pool;
                self.tracks[t].begin_layer(pool);
                self.tracks[t].state = TState::Overdubbing;
            }
            TState::Stopped => {
                if self.cfg.play_mode == PlayMode::Single {
                    self.stop_others(t);
                }
                let restart = !self.running;
                self.start_play(t, restart);
                let _ = q;
            }
        }
    }

    fn stop_others(&mut self, keep: usize) {
        for o in 0..N_TRACKS {
            if o != keep && matches!(self.tracks[o].state, TState::Playing | TState::Overdubbing | TState::Recording) {
                self.stop(o);
            }
        }
    }

    fn begin_record(&mut self, t: usize) {
        if !self.running {
            if self.cfg.count_in && self.cfg.clock != ClockSource::MidiClock && !(self.cfg.clock == ClockSource::Host && self.ext_playing) {
                // one measure of rhythm, then record
                self.start_clock();
                self.tempo_known = true;
                self.ppq = -self.measure();
                self.rhythm.playing = true;
                self.count_in_until = Some(0.0);
                self.tracks[t].pending = Some((Pend::StartRec, 0.0));
                return;
            }
            self.start_clock();
        }
        if self.free_first_loop() {
            self.tracks[t].pending = Some((Pend::StartRec, f64::NEG_INFINITY));
        } else {
            self.schedule(t, Pend::StartRec, self.cfg.quantize);
        }
    }

    fn end_record(&mut self, t: usize, next: Pend) {
        self.tracks[t].after_rec = next;
        let tr = &self.tracks[t];
        if tr.synced && tr.rec_target_beats.is_none() && self.cfg.quantize != Quantize::Off {
            // snap the end to whole measures (or beats): a press just after a
            // boundary trims back to it, otherwise recording runs on to the next
            let grid = match self.cfg.quantize {
                Quantize::Beat => 1.0,
                _ => self.measure(),
            };
            let start = tr.start_ppq;
            let el = self.ppq - start;
            let k = (el / grid).floor();
            let extra = el / grid - k;
            let beats = if k >= 1.0 && extra < 0.12 { k * grid } else { (k + 1.0).max(1.0) * grid };
            self.tracks[t].rec_end_beats = Some(beats);
            let end = start + beats;
            self.tracks[t].pending = Some((Pend::EndRec, end));
        } else {
            self.tracks[t].rec_end_beats = None;
            self.tracks[t].pending = Some((Pend::EndRec, f64::NEG_INFINITY));
        }
        self.tracks[t].rec_target_beats = None;
    }

    fn start_play(&mut self, t: usize, restart_clock: bool) {
        if !self.tracks[t].has_loop() {
            return;
        }
        if restart_clock {
            self.start_clock();
            self.apply(t, Pend::Play);
        } else if self.tracks[t].synced {
            self.schedule(t, Pend::Play, self.cfg.quantize);
        } else {
            self.tracks[t].pending = Some((Pend::Play, f64::NEG_INFINITY));
        }
    }

    fn stop(&mut self, t: usize) {
        let st = self.tracks[t].state;
        self.tracks[t].resume = false;
        match st {
            TState::Recording => self.end_record(t, Pend::Stop),
            TState::Armed => self.tracks[t].state = TState::Empty,
            TState::Playing | TState::Overdubbing => {
                match self.tracks[t].s.stop {
                    StopMode::LoopEnd if self.tracks[t].synced && self.running => {
                        let tr = &self.tracks[t];
                        let rel = (self.ppq - tr.start_ppq) / tr.len_beats;
                        let at = tr.start_ppq + rel.floor().max(0.0) * tr.len_beats + tr.len_beats;
                        self.tracks[t].pending = Some((Pend::Stop, at));
                    }
                    _ => self.tracks[t].pending = Some((Pend::Stop, f64::NEG_INFINITY)),
                }
            }
            _ => self.tracks[t].pending = None,
        }
    }

    fn clear(&mut self, t: usize) {
        let pool = &self.pool;
        self.tracks[t].clear(pool);
        if !self.has_any_loop() && self.cfg.clock == ClockSource::Internal && self.cfg.tempo_from_first_loop && !self.rhythm.playing {
            self.tempo_known = false;
        }
    }

    /// Carry out a track's pending change at the current position.
    fn apply(&mut self, t: usize, p: Pend) {
        let fpb = self.fpb();
        let fade_frames = self.cfg.fade_beats * fpb;
        let ppq = self.ppq;
        let free_first = self.free_first_loop();
        let first_candidate = self.cfg.clock == ClockSource::Internal
            && self.cfg.tempo_from_first_loop
            && !self.rhythm.playing
            && !self.tracks.iter().enumerate().any(|(i, o)| i != t && o.has_loop());
        let tempo_known = self.tempo_known;
        let measure = self.measure();
        let tr = &mut self.tracks[t];
        match p {
            Pend::StartRec => {
                // keep any old loop out of the way
                for c in tr.chunks.drain(..) {
                    self.pool.give(c);
                }
                tr.len = 0;
                tr.rec_pos = 0;
                tr.rec_end_beats = None;
                tr.synced = tr.s.sync && !free_first && tempo_known && tr.s.measures != Measures::Free;
                tr.start_ppq = ppq;
                tr.rec_target_beats = match (tr.synced, tr.s.measures) {
                    (true, Measures::Bars(b)) => Some(b.max(1) as f64 * measure),
                    _ => None,
                };
                tr.state = TState::Recording;
                tr.gain = 1.0;
                tr.gain_to = 1.0;
                tr.version += 1;
            }
            Pend::EndRec => {
                if tr.synced {
                    let beats = tr.rec_end_beats.take().unwrap_or(tr.rec_pos as f64 / fpb);
                    tr.len_beats = beats.max(1.0 / 64.0);
                    tr.len = ((tr.len_beats * fpb).round() as usize).max(1);
                } else {
                    tr.len = tr.rec_pos.max(1);
                }
                // make sure the storage covers the loop (a snapped end can be a
                // hair past what was recorded)
                while tr.chunks.len() * CHUNK < tr.len {
                    tr.chunks.push(self.pool.take());
                }
                if !tr.synced && first_candidate && tr.s.sync && tr.s.measures != Measures::Free {
                    // the first loop sets the tempo: pick whole measures so the
                    // tempo lands between 70 and 140 BPM
                    let secs = tr.len as f64 / self.sr;
                    let mut beats = measure;
                    while 60.0 * beats / secs < 70.0 && beats < 256.0 {
                        beats *= 2.0;
                    }
                    while 60.0 * beats / secs >= 140.0 && beats > 1.0 {
                        beats /= 2.0;
                    }
                    let tempo = 60.0 * beats / secs;
                    self.tempo = tempo;
                    self.cfg.tempo = tempo;
                    self.tempo_known = true;
                    tr.synced = true;
                    tr.len_beats = beats;
                    // the loop's first frame is the downbeat at 0
                    tr.start_ppq = 0.0;
                    self.ppq = beats;
                } else if !tr.synced {
                    tr.len_beats = 0.0;
                }
                tr.free_pos = 0.0;
                tr.version += 1;
                let next = if tr.s.one_shot && tr.after_rec == Pend::Dub { Pend::Play } else { tr.after_rec };
                match next {
                    Pend::Dub => {
                        tr.state = TState::Playing;
                        let pool = &self.pool;
                        self.tracks[t].begin_layer(pool);
                        self.tracks[t].state = TState::Overdubbing;
                    }
                    Pend::Stop => tr.state = TState::Stopped,
                    _ => {
                        tr.state = TState::Playing;
                        tr.gain = 1.0;
                        tr.gain_to = 1.0;
                    }
                }
            }
            Pend::Dub => {
                let pool = &self.pool;
                self.tracks[t].begin_layer(pool);
                self.tracks[t].state = TState::Overdubbing;
            }
            Pend::Play => {
                if tr.s.one_shot {
                    tr.free_pos = 0.0;
                }
                if !tr.synced {
                    tr.free_pos = 0.0;
                }
                tr.state = TState::Playing;
                match tr.s.start {
                    StartMode::FadeIn => {
                        tr.gain = 0.0;
                        tr.fade(1.0, fade_frames);
                    }
                    StartMode::Immediate => {
                        tr.gain = 1.0;
                        tr.gain_to = 1.0;
                    }
                }
            }
            Pend::Stop => {
                if tr.state == TState::Overdubbing {
                    let pool = &self.pool;
                    self.tracks[t].end_layer(pool);
                }
                let tr = &mut self.tracks[t];
                if tr.s.stop == StopMode::FadeOut && tr.state != TState::Stopped {
                    tr.state = TState::Playing;
                    tr.fade(0.0, fade_frames);
                    tr.stop_after_fade = true;
                } else {
                    tr.state = TState::Stopped;
                }
            }
        }
    }

    // ------------------------------------------------------------ transport

    fn transport_started(&mut self) {
        self.clock_started = true;
        let m = self.measure();
        let bar = (self.ppq / m).floor() * m;
        for t in &mut self.tracks {
            t.start_ppq = bar;
            t.free_pos = 0.0;
            if t.resume && t.state == TState::Stopped {
                t.resume = false;
                t.state = TState::Playing;
                t.gain = 1.0;
                t.gain_to = 1.0;
            }
        }
    }

    fn transport_stopped(&mut self) {
        self.clock_stopped = true;
        if self.cfg.follow_transport {
            for t in 0..N_TRACKS {
                let st = self.tracks[t].state;
                if st == TState::Recording {
                    self.tracks[t].rec_end_beats = None;
                    self.tracks[t].after_rec = Pend::Stop;
                    self.tracks[t].pending = None;
                    self.apply(t, Pend::EndRec);
                    self.tracks[t].resume = true;
                } else if matches!(st, TState::Playing | TState::Overdubbing) {
                    if st == TState::Overdubbing {
                        let pool = &self.pool;
                        self.tracks[t].end_layer(pool);
                    }
                    self.tracks[t].state = TState::Stopped;
                    self.tracks[t].resume = true;
                    self.tracks[t].pending = None;
                }
            }
        }
    }

    // ------------------------------------------------------------ audio

    /// Process one block: input in `l`/`r` is replaced by the output.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], ext: ExtClock) {
        self.process_with(l, r, ext, &Inputs::default());
    }

    /// `process`, with all of the interface's inputs for the tracks that have one of their own.
    pub fn process_with(&mut self, l: &mut [f32], r: &mut [f32], ext: ExtClock, inputs: &Inputs) {
        let n = l.len();
        if n > self.in_l.len() {
            // the host sent a bigger block than promised: process it in pieces
            let half = n / 2;
            let (l1, l2) = l.split_at_mut(half);
            let (r1, r2) = r.split_at_mut(half);
            self.process_with(l1, r1, ext, inputs);
            let mut e2 = ext;
            e2.ppq = ext.ppq.map(|p| p + half as f64 * self.tempo / 60.0 / self.sr);
            self.process_with(l2, r2, e2, &Inputs { at: inputs.at + half, ..*inputs });
            return;
        }
        self.clock_ticks.clear();
        self.frames += n as u64;

        // ---- clock
        let external = match self.cfg.clock {
            ClockSource::Host | ClockSource::MidiClock => true,
            ClockSource::Internal => false,
        };
        if external {
            if let Some(t) = ext.tempo {
                self.tempo = t.clamp(20.0, 400.0);
                self.cfg.tempo = (self.tempo * 100.0).round() / 100.0;
                self.tempo_known = true;
            }
            if ext.playing && !self.ext_playing {
                if let Some(p) = ext.ppq {
                    self.ppq = p;
                }
                self.running = true;
                self.transport_started();
            } else if !ext.playing && self.ext_playing {
                self.transport_stopped();
            }
            self.ext_playing = ext.playing;
            if ext.playing {
                if let Some(p) = ext.ppq {
                    self.ppq = p;
                }
                self.running = true;
            }
        } else {
            self.tempo = self.cfg.tempo.clamp(20.0, 400.0);
        }
        if !(external && self.ext_playing) {
            // internal running: runs while something is going on
            if !self.running && self.anything_active() {
                self.start_clock();
            } else if self.running && !self.anything_active() && !(external && self.ext_playing) {
                self.running = false;
                self.clock_stopped = true;
            }
        }

        let bps = self.tempo / 60.0 / self.sr; // beats per sample
        let ppq0 = self.ppq;
        self.clock_shift = 0.0;

        // MIDI clock out: 24 ticks per beat
        if self.running && self.cfg.send_clock {
            let t0 = (ppq0 * 24.0).ceil();
            let mut tk = t0;
            loop {
                let at = (tk / 24.0 - ppq0) / bps;
                if at >= n as f64 {
                    break;
                }
                if at >= 0.0 {
                    self.clock_ticks.push(at as u32);
                }
                tk += 1.0;
            }
        }

        // count-in done?
        if self.cfg.clock == ClockSource::Internal {
            self.tempo_known = self.has_any_loop() || self.rhythm.playing || !self.cfg.tempo_from_first_loop
                || self.tapped || self.count_in_until.is_some();
        }
        if let Some(end) = self.count_in_until {
            if ppq0 + n as f64 * bps >= end {
                self.count_in_until = None;
            }
        }

        // ---- input (+ input FX)
        let (il, ir) = (&mut self.in_l[..n], &mut self.in_r[..n]);
        match self.cfg.input_mode {
            InputMode::Stereo => {
                il.copy_from_slice(l);
                ir.copy_from_slice(r);
            }
            InputMode::Left => {
                il.copy_from_slice(l);
                ir.copy_from_slice(l);
            }
            InputMode::Right => {
                il.copy_from_slice(r);
                ir.copy_from_slice(r);
            }
            InputMode::Mix => {
                for i in 0..n {
                    let m = 0.5 * (l[i] + r[i]);
                    il[i] = m;
                    ir[i] = m;
                }
            }
        }
        let ifx = self.cfg.input_fx;
        self.input_fx.process(&ifx, il, ir, self.tempo, ppq0);
        let mut pk = 0.0f32;
        for i in 0..n {
            pk = pk.max(il[i].abs()).max(ir[i].abs());
        }
        for t in 0..N_TRACKS {
            let Some(src) = self.tracks[t].s.source.filter(|_| self.tracks[t].s.input) else { continue };
            // two tracks on the same input hear the same thing
            let same = (0..t).find(|o| self.tracks[*o].s.input && self.tracks[*o].s.source == Some(src));
            let (before, here) = self.own.split_at_mut(t);
            let [ol, or] = &mut here[0];
            let (ol, or) = (&mut ol[..n], &mut or[..n]);
            if let Some(o) = same {
                ol.copy_from_slice(&before[o][0][..n]);
                or.copy_from_slice(&before[o][1][..n]);
                continue;
            }
            inputs.read(src.first, ol);
            inputs.read(src.first + src.stereo as usize, or);
            self.tracks[t].in_fx.process(&ifx, ol, or, self.tempo, ppq0);
            for i in 0..n {
                pk = pk.max(ol[i].abs()).max(or[i].abs());
            }
        }
        self.in_peak = self.in_peak.max(pk);

        // ---- tracks
        let fpb = self.fpb();
        for t in 0..N_TRACKS {
            self.run_track(t, n, ppq0, bps, fpb);
        }

        // ---- mix
        let (mon_main, mon_own) = if self.cfg.monitor_input { self.monitored(inputs) } else { (false, [false; N_TRACKS]) };
        for i in 0..n {
            let (mut ol, mut or) = if mon_main { (self.in_l[i], self.in_r[i]) } else { (0.0, 0.0) };
            for t in (0..N_TRACKS).filter(|t| mon_own[*t]) {
                ol += self.own[t][0][i];
                or += self.own[t][1][i];
            }
            for t in 0..N_TRACKS {
                ol += self.scratch[t][0][i];
                or += self.scratch[t][1][i];
            }
            l[i] = ol;
            r[i] = or;
        }

        // ---- rhythm guide
        if self.rhythm.playing && self.running {
            self.rhythm.process(l, r, ppq0, self.tempo, true);
        } else {
            self.rhythm.process(l, r, ppq0, self.tempo, false);
        }

        let mut opk = 0.0f32;
        let m = self.cfg.master;
        for i in 0..n {
            l[i] *= m;
            r[i] *= m;
            opk = opk.max(l[i].abs()).max(r[i].abs());
        }
        self.out_peak = self.out_peak.max(opk);
        if let Some(rec) = &mut self.recorder {
            rec.push(l, r);
        }

        if self.running {
            self.ppq = ppq0 + self.clock_shift + n as f64 * bps;
        }
        self.clock_shift = 0.0;
    }

    /// What you hear of yourself: the main input, unless every track has an input of its own,
    /// and the tracks' own inputs. No input is heard twice.
    fn monitored(&self, inputs: &Inputs) -> (bool, [bool; N_TRACKS]) {
        let own = |t: usize| self.tracks[t].s.source.filter(|_| self.tracks[t].s.input);
        let main = (0..N_TRACKS).any(|t| own(t).is_none() && self.tracks[t].s.input) || (0..N_TRACKS).all(|t| own(t).is_none());
        let mut heard = 0u64;
        let bits = |r: std::ops::Range<usize>| r.filter(|c| *c < 64).fold(0u64, |a, c| a | 1 << c);
        if main {
            heard = bits(inputs.main.0..inputs.main.0 + inputs.main.1);
        }
        let mut on = [false; N_TRACKS];
        for stereo in [true, false] {
            for t in 0..N_TRACKS {
                if let Some(s) = own(t).filter(|s| s.stereo == stereo) {
                    let b = bits(s.inputs());
                    on[t] = b & !heard != 0;
                    heard |= b;
                }
            }
        }
        (main, on)
    }

    fn run_track(&mut self, t: usize, n: usize, ppq0: f64, bps: f64, fpb: f64) {
        let running = self.running;
        let thr = self.cfg.auto_rec_threshold;
        self.scratch[t][0][..n].fill(0.0);
        self.scratch[t][1][..n].fill(0.0);
        let mut base = ppq0;
        let mut i = 0;
        while i < n {
            let ppq = base + i as f64 * bps;
            // pending changes land on their sample
            if let Some((p, at)) = self.tracks[t].pending {
                if at == f64::NEG_INFINITY || (running && ppq >= at) {
                    self.tracks[t].pending = None;
                    self.ppq = ppq;
                    self.apply(t, p);
                    // applying may have moved the clock (the first loop sets the tempo)
                    if (self.ppq - ppq).abs() > 1e-9 {
                        self.clock_shift += self.ppq - ppq;
                        base += self.ppq - ppq;
                        continue;
                    }
                }
            }
            let tr = &mut self.tracks[t];
            let (xl, xr) = match tr.s.source {
                _ if !tr.s.input => (0.0, 0.0),
                None => (self.in_l[i], self.in_r[i]),
                Some(_) => (self.own[t][0][i], self.own[t][1][i]),
            };
            match tr.state {
                TState::Armed => {
                    if xl.abs().max(xr.abs()) > thr {
                        tr.state = TState::Empty;
                        let free_first = self.cfg.clock == ClockSource::Internal && self.cfg.tempo_from_first_loop
                            && !self.tracks.iter().any(|t| t.has_loop()) && !self.rhythm.playing;
                        if free_first {
                            self.tracks[t].pending = None;
                            self.ppq = ppq;
                            self.apply(t, Pend::StartRec);
                        } else {
                            self.ppq = ppq;
                            self.begin_record(t);
                        }
                        continue;
                    }
                }
                TState::Recording => {
                    let k = tr.rec_pos / CHUNK;
                    if k >= tr.chunks.len() {
                        if tr.chunks.len() >= MAX_CHUNKS {
                            self.message = Some("Track is full".into());
                            self.ppq = ppq;
                            self.apply(t, Pend::EndRec);
                            continue;
                        }
                        let c = self.pool.take();
                        self.tracks[t].chunks.push(c);
                    }
                    let tr = &mut self.tracks[t];
                    let o = (tr.rec_pos % CHUNK) * 2;
                    tr.chunks[k][o] = xl;
                    tr.chunks[k][o + 1] = xr;
                    tr.rec_pos += 1;
                    tr.phase = 0.0;
                    if let Some(target) = tr.rec_target_beats {
                        if (tr.rec_pos as f64) >= target * fpb {
                            tr.rec_end_beats = Some(target);
                            tr.rec_target_beats = None;
                            tr.after_rec = match self.cfg.rec_action {
                                RecAction::RecDub => Pend::Dub,
                                RecAction::RecPlay => Pend::Play,
                            };
                            self.ppq = ppq;
                            self.apply(t, Pend::EndRec);
                        }
                    }
                }
                TState::Playing | TState::Overdubbing if tr.len > 0 => {
                    let len = tr.len as f64;
                    let pos = if tr.synced && running && !tr.s.one_shot {
                        let ph = ((ppq - tr.start_ppq) / tr.len_beats).rem_euclid(1.0);
                        ph * len
                    } else {
                        let p = tr.free_pos;
                        tr.free_pos += 1.0;
                        if tr.free_pos >= len {
                            if tr.s.one_shot {
                                tr.state = TState::Stopped;
                                tr.free_pos = 0.0;
                            } else {
                                tr.free_pos -= len;
                            }
                        }
                        p
                    };
                    let pos = if tr.s.reverse { (len - 1.0 - pos).max(0.0) } else { pos };
                    tr.phase = (pos / len) as f32;
                    let (yl, yr) = tr.read_interp(pos);
                    // gain ramp
                    if tr.gain != tr.gain_to {
                        if tr.gain < tr.gain_to {
                            tr.gain = (tr.gain + tr.gain_step).min(tr.gain_to);
                        } else {
                            tr.gain = (tr.gain - tr.gain_step).max(tr.gain_to);
                        }
                        if tr.gain == 0.0 && tr.stop_after_fade {
                            tr.stop_after_fade = false;
                            tr.state = TState::Stopped;
                            tr.gain = 1.0;
                            tr.gain_to = 1.0;
                        }
                    }
                    self.scratch[t][0][i] = yl * tr.gain;
                    self.scratch[t][1][i] = yr * tr.gain;
                    if tr.state == TState::Overdubbing {
                        let f = (pos.round() as usize) % tr.len;
                        let k = f / CHUNK;
                        tr.touch(k, &self.pool);
                        let o = (f % CHUNK) * 2;
                        let c = &mut tr.chunks[k];
                        match tr.s.dub {
                            DubMode::Overdub => {
                                c[o] += xl;
                                c[o + 1] += xr;
                            }
                            DubMode::Replace => {
                                c[o] = xl;
                                c[o + 1] = xr;
                            }
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
        self.finish_track(t, n, ppq0);
    }

    fn finish_track(&mut self, t: usize, n: usize, ppq0: f64) {
        let tr = &mut self.tracks[t];
        let (ol, or) = {
            let [a, b] = &mut self.scratch[t];
            (a, b)
        };
        let fx = tr.s.fx;
        tr.fx.process(&fx, &mut ol[..n], &mut or[..n], self.tempo, ppq0);
        let lv = tr.s.level;
        let pan = tr.s.pan.clamp(-1.0, 1.0);
        let gl = lv * (1.0 - pan).min(1.0);
        let gr = lv * (1.0 + pan).min(1.0);
        let mut pk = 0.0f32;
        for i in 0..n {
            ol[i] *= gl;
            or[i] *= gr;
            pk = pk.max(ol[i].abs()).max(or[i].abs());
        }
        tr.peak = tr.peak.max(pk);
    }

    pub fn take_peaks(&mut self) -> ([f32; N_TRACKS], f32, f32) {
        let mut p = [0.0; N_TRACKS];
        for (i, t) in self.tracks.iter_mut().enumerate() {
            p[i] = t.peak;
            t.peak = 0.0;
        }
        let r = (p, self.in_peak, self.out_peak);
        self.in_peak = 0.0;
        self.out_peak = 0.0;
        r
    }

    // ------------------------------------------------------------ editing

    /// Swap in edited or imported audio for a track, keeping what it's doing
    /// (playing stays playing). Undo history is dropped: it refers to the old audio.
    pub fn replace_audio(&mut self, t: usize, chunks: Vec<Chunk>, len: usize, len_beats: f64) {
        let pool = &self.pool;
        let tr = &mut self.tracks[t];
        if matches!(tr.state, TState::Recording | TState::Armed) {
            return;
        }
        if tr.state == TState::Overdubbing {
            tr.end_layer(pool);
            tr.state = TState::Playing;
        }
        for c in tr.chunks.drain(..) {
            pool.give(c);
        }
        for l in tr.undo.drain(..).chain(tr.redo.drain(..)) {
            for (_, c) in l.saved {
                pool.give(c);
            }
        }
        if len == 0 || chunks.is_empty() {
            tr.clear(pool);
            return;
        }
        tr.chunks.extend(chunks);
        tr.len = len.min(tr.chunks.len() * CHUNK);
        tr.len_beats = len_beats;
        tr.synced = len_beats > 0.0;
        tr.free_pos %= tr.len as f64;
        if tr.state == TState::Empty {
            tr.state = TState::Stopped;
        }
        tr.version += 1;
        if self.has_any_loop() {
            self.tempo_known = true;
        }
    }

    /// Beats for an imported loop: whole beats at the current tempo when one is
    /// set, otherwise it plays free (or sets the tempo, if it's the first loop).
    pub fn beats_for_import(&mut self, len: usize) -> f64 {
        if self.cfg.clock == ClockSource::Internal && self.cfg.tempo_from_first_loop && !self.has_any_loop() && !self.rhythm.playing {
            let secs = len as f64 / self.sr;
            let mut beats = self.measure();
            while 60.0 * beats / secs < 70.0 && beats < 256.0 {
                beats *= 2.0;
            }
            while 60.0 * beats / secs >= 140.0 && beats > 1.0 {
                beats /= 2.0;
            }
            self.cfg.tempo = 60.0 * beats / secs;
            self.tempo = self.cfg.tempo;
            self.tempo_known = true;
            return beats;
        }
        if self.tempo_known || matches!(self.cfg.clock, ClockSource::Host | ClockSource::MidiClock) {
            len as f64 / self.fpb()
        } else {
            0.0
        }
    }

    // ------------------------------------------------------------ memories

    /// Install a loaded loop (chunks built off the audio thread).
    pub fn install(&mut self, t: usize, chunks: Vec<Chunk>, len: usize, len_beats: f64, s: TrackSettings) {
        let pool = &self.pool;
        self.tracks[t].clear(pool);
        let tr = &mut self.tracks[t];
        tr.s = s;
        if len > 0 && !chunks.is_empty() {
            tr.chunks.extend(chunks);
            tr.len = len.min(tr.chunks.len() * CHUNK);
            tr.len_beats = len_beats;
            tr.synced = len_beats > 0.0;
            tr.state = TState::Stopped;
            tr.start_ppq = 0.0;
        }
        tr.version += 1;
        if self.has_any_loop() {
            self.tempo_known = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 48000.0;

    fn looper() -> Looper {
        let mut l = Looper::new(SR, Pool::inline());
        l.set_sample_rate(SR, 512);
        l.cfg.clock = ClockSource::Internal;
        l.cfg.monitor_input = false;
        l
    }

    /// Run `frames` of a constant input level, returning output sums.
    fn run(l: &mut Looper, frames: usize, input: f32) -> Vec<f32> {
        let mut out = vec![];
        let mut left = frames;
        while left > 0 {
            let n = left.min(256);
            let mut a = vec![input; n];
            let mut b = vec![input; n];
            l.process(&mut a, &mut b, ExtClock::default());
            out.extend(a);
            left -= n;
        }
        out
    }

    #[test]
    fn first_loop_sets_tempo_and_plays_back() {
        let mut l = looper();
        l.action(Action::RecPlay(0));
        run(&mut l, 1000, 0.0);
        assert_eq!(l.tracks[0].state, TState::Recording);
        run(&mut l, 96000 - 1000, 0.5); // 2 s
        l.cfg.rec_action = RecAction::RecPlay;
        l.action(Action::RecPlay(0));
        run(&mut l, 10, 0.0);
        assert_eq!(l.tracks[0].state, TState::Playing);
        assert_eq!(l.tracks[0].len, 96000);
        // 2 s of 4/4: 4 beats → 120 BPM
        assert!((l.tempo - 120.0).abs() < 0.01, "tempo {}", l.tempo);
        let out = run(&mut l, 96000, 0.0);
        let loud = out.iter().filter(|x| (**x - 0.4).abs() < 1e-3).count();
        assert!(loud > 90000, "playback {loud}");
    }

    #[test]
    fn rec_dub_play_cycle_and_undo_redo() {
        let mut l = looper();
        l.cfg.tempo_from_first_loop = false;
        l.cfg.quantize = Quantize::Off;
        l.action(Action::RecPlay(0));
        run(&mut l, 48000, 0.25);
        l.action(Action::RecPlay(0)); // → dub
        run(&mut l, 1, 0.0);
        assert_eq!(l.tracks[0].state, TState::Overdubbing);
        run(&mut l, 48000 - 1, 0.25);
        l.action(Action::RecPlay(0)); // → play
        run(&mut l, 1, 0.0);
        assert_eq!(l.tracks[0].state, TState::Playing);
        assert!(l.tracks[0].can_undo());
        let before = l.tracks[0].read(20000).0;
        assert!((before - 0.5).abs() < 1e-3, "{before}");
        l.action(Action::UndoRedo(0));
        assert!((l.tracks[0].read(20000).0 - 0.25).abs() < 1e-3);
        l.action(Action::UndoRedo(0));
        assert!((l.tracks[0].read(20000).0 - 0.5).abs() < 1e-3);
    }

    #[test]
    fn synced_tracks_snap_to_measures() {
        let mut l = looper();
        l.cfg.tempo_from_first_loop = false;
        l.cfg.tempo = 120.0; // a measure is 2 s
        l.action(Action::Rhythm); // a tempo is running
        run(&mut l, 10, 0.0);
        l.action(Action::RecPlay(1));
        run(&mut l, 96000, 0.3);
        assert_eq!(l.tracks[1].state, TState::Recording);
        run(&mut l, 96000 + 30000, 0.3); // 2 measures and a bit
        l.action(Action::RecPlay(1)); // runs on to the end of measure 3
        run(&mut l, 96000, 0.3);
        assert!(l.tracks[1].has_loop());
        assert_eq!(l.tracks[1].len_beats, 12.0);
        assert_eq!(l.tracks[1].len, 288000);
        // a press just after a boundary trims back to it
        l.action(Action::RecPlay(2));
        while l.tracks[2].state != TState::Recording {
            run(&mut l, 1, 0.3);
        }
        run(&mut l, 96000 * 2 + 2000, 0.3);
        l.action(Action::RecPlay(2));
        run(&mut l, 10, 0.3);
        assert_eq!(l.tracks[2].len_beats, 8.0);
    }

    #[test]
    fn fixed_length_and_stop_clear() {
        let mut l = looper();
        l.cfg.tempo_from_first_loop = false;
        l.cfg.quantize = Quantize::Off;
        l.cfg.tempo = 120.0;
        l.tempo_known = true;
        l.tracks[2].s.measures = Measures::Bars(1);
        l.cfg.rec_action = RecAction::RecPlay;
        l.action(Action::RecPlay(2));
        run(&mut l, 100000, 0.2);
        assert_eq!(l.tracks[2].state, TState::Playing);
        assert_eq!(l.tracks[2].len, 96000);
        l.action(Action::StopClear(2));
        run(&mut l, 10, 0.0);
        assert_eq!(l.tracks[2].state, TState::Stopped);
        l.action(Action::StopClear(2));
        assert_eq!(l.tracks[2].state, TState::Empty);
    }

    #[test]
    fn single_mode_switches_tracks() {
        let mut l = looper();
        l.cfg.quantize = Quantize::Off;
        l.cfg.play_mode = PlayMode::Single;
        l.cfg.rec_action = RecAction::RecPlay;
        l.action(Action::RecPlay(0));
        run(&mut l, 48000, 0.2);
        l.action(Action::RecPlay(0));
        run(&mut l, 100, 0.0);
        l.action(Action::RecPlay(1));
        run(&mut l, 48000, 0.2);
        assert_eq!(l.tracks[0].state, TState::Stopped);
        assert_eq!(l.tracks[1].state, TState::Recording);
    }

    #[test]
    fn auto_rec_waits_for_input() {
        let mut l = looper();
        l.cfg.auto_rec = true;
        l.action(Action::RecPlay(0));
        run(&mut l, 4800, 0.0);
        assert_eq!(l.tracks[0].state, TState::Armed);
        run(&mut l, 100, 0.5);
        assert_eq!(l.tracks[0].state, TState::Recording);
    }

    #[test]
    fn host_transport_follow() {
        let mut l = looper();
        l.cfg.clock = ClockSource::Host;
        l.cfg.quantize = Quantize::Off;
        l.cfg.rec_action = RecAction::RecPlay;
        let mut ppq = 0.0;
        let step = |l: &mut Looper, ppq: &mut f64, playing: bool, frames: usize| {
            let mut left = frames;
            while left > 0 {
                let n = left.min(256);
                let mut a = vec![0.3; n];
                let mut b = vec![0.3; n];
                l.process(&mut a, &mut b, ExtClock { playing, ppq: Some(*ppq), tempo: Some(120.0) });
                if playing {
                    *ppq += n as f64 * 2.0 / SR;
                }
                left -= n;
            }
        };
        step(&mut l, &mut ppq, true, 256);
        l.action(Action::RecPlay(0));
        step(&mut l, &mut ppq, true, 96000);
        l.action(Action::RecPlay(0));
        step(&mut l, &mut ppq, true, 96000 * 2);
        assert_eq!(l.tracks[0].state, TState::Playing);
        step(&mut l, &mut ppq, false, 512);
        assert_eq!(l.tracks[0].state, TState::Stopped);
        assert!(l.tracks[0].resume);
        step(&mut l, &mut ppq, true, 512);
        assert_eq!(l.tracks[0].state, TState::Playing);
    }

    #[test]
    fn mono_input_and_replace_audio() {
        let mut l = looper();
        l.cfg.quantize = Quantize::Off;
        l.cfg.rec_action = RecAction::RecPlay;
        l.cfg.input_mode = InputMode::Left;
        l.action(Action::RecPlay(0));
        let mut a = vec![0.5; 4800];
        let mut b = vec![0.0; 4800];
        l.process(&mut a, &mut b, ExtClock::default());
        l.action(Action::RecPlay(0));
        run(&mut l, 1, 0.0);
        assert_eq!(l.tracks[0].sample(100), (0.5, 0.5));
        assert_eq!(l.tracks[0].state, TState::Playing);
        let data = crate::edit::apply(l.tracks[0].export(), crate::edit::Edit::Halve);
        let len = data.len() / 2;
        let lb = l.tracks[0].len_beats * 0.5;
        l.replace_audio(0, Track::build_chunks(&data), len, lb);
        assert_eq!(l.tracks[0].state, TState::Playing);
        assert_eq!(l.tracks[0].len, 2400);
        l.control(Action::TrackLevel(0), 0);
        assert_eq!(l.tracks[0].s.level, 0.0);
    }

    /// Five inputs at 0.1, 0.2, … with the main input on the first two.
    fn five(l: &mut Looper, n: usize) -> (Vec<f32>, Vec<f32>) {
        let ch: Vec<Vec<f32>> = (1..=5).map(|c| vec![c as f32 * 0.1; n]).collect();
        let ch: Vec<&[f32]> = ch.iter().map(|c| &c[..]).collect();
        let (mut a, mut b) = (ch[0].to_vec(), ch[1].to_vec());
        l.process_with(&mut a, &mut b, ExtClock::default(), &Inputs { channels: &ch, at: 0, main: (0, 2) });
        (a, b)
    }

    #[test]
    fn a_track_records_its_own_input() {
        let mut l = looper();
        l.cfg.quantize = Quantize::Off;
        l.cfg.tempo_from_first_loop = false;
        l.cfg.rec_action = RecAction::RecPlay;
        l.tracks[1].s.source = Some(Source { first: 2, stereo: false });
        l.tracks[2].s.source = Some(Source { first: 3, stereo: true });
        l.tracks[3].s.source = Some(Source { first: 9, stereo: false }); // there's no input 10
        for t in 0..4 {
            l.action(Action::RecPlay(t));
        }
        // more than fits in one go: it's done in pieces
        five(&mut l, 20000);
        for t in 0..4 {
            l.action(Action::RecPlay(t));
        }
        run(&mut l, 1, 0.0);
        for (t, want) in [(0, (0.1, 0.2)), (1, (0.3, 0.3)), (2, (0.4, 0.5)), (3, (0.0, 0.0))] {
            let got = l.tracks[t].sample(15000);
            assert!((got.0 - want.0).abs() < 1e-6 && (got.1 - want.1).abs() < 1e-6, "track {}: {got:?}", t + 1);
        }
    }

    #[test]
    fn no_input_is_heard_twice() {
        let mut l = looper();
        l.cfg.monitor_input = true;
        let mut left = |src: [Option<(usize, bool)>; N_TRACKS]| {
            for (t, s) in src.into_iter().enumerate() {
                l.tracks[t].s.source = s.map(|(first, stereo)| Source { first, stereo });
            }
            let (a, b) = five(&mut l, 64);
            ((a[10] * 10.0).round() as i32, (b[10] * 10.0).round() as i32)
        };
        let n = None;
        assert_eq!(left([n; 6]), (1, 2));
        assert_eq!(left([Some((2, false)), Some((2, false)), n, n, n, n]), (4, 5), "main and input 3, once");
        assert_eq!(left([Some((0, false)), n, n, n, n, n]), (1, 2), "input 1 is in the main input");
        assert_eq!(left([Some((3, false)), Some((3, true)), n, n, n, n]), (5, 7), "input 4 is in 4+5");
        assert_eq!(left([Some((2, false)); 6]), (3, 3), "nothing uses the main input");
    }

    #[test]
    fn auto_rec_listens_to_the_tracks_own_input() {
        let mut l = looper();
        l.cfg.auto_rec = true;
        l.cfg.auto_rec_threshold = 0.25;
        l.tracks[1].s.source = Some(Source { first: 2, stereo: false });
        l.action(Action::RecPlay(0));
        l.action(Action::RecPlay(1));
        five(&mut l, 100);
        assert_eq!((l.tracks[0].state, l.tracks[1].state), (TState::Armed, TState::Recording));
    }

    #[test]
    fn export_round_trip() {
        let mut l = looper();
        l.cfg.quantize = Quantize::Off;
        l.cfg.tempo_from_first_loop = false;
        l.cfg.rec_action = RecAction::RecPlay;
        l.action(Action::RecPlay(3));
        run(&mut l, 70000, 0.1);
        l.action(Action::RecPlay(3));
        run(&mut l, 1, 0.0);
        let data = l.tracks[3].export();
        assert_eq!(data.len(), l.tracks[3].len * 2);
        let ch = Track::build_chunks(&data);
        let s = l.tracks[3].s.clone();
        let len = l.tracks[3].len;
        l.install(4, ch, len, 0.0, s);
        assert_eq!(l.tracks[4].state, TState::Stopped);
        assert_eq!(l.tracks[4].export(), data);
    }
}
