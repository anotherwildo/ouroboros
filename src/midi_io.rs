//! Direct MIDI (the ALSA sequencer on Linux, CoreMIDI on macOS, Windows's own MIDI; works the
//! same in the app and in the plugin): footswitch input, LED feedback and bank programming for the
//! MC6 Pro, MIDI clock in (follow BeatPad or anything else) and clock out.
//!
//! Ports: "control in", "feedback out", "clock in", "clock out". The MC6 Pro
//! is found and connected automatically; clock ports are picked on screen or
//! connected with any patchbay (qpwgraph, aconnect).

use crate::looper::{Action, ExtClock};
use crate::mc6::{self, Feedback, Kind, LedValues, Look, Mapping};
use std::collections::HashMap;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FeedbackMode {
    /// Colours and blinking over SysEx (MC6 Pro, MC8 Pro, MC4 Pro).
    #[default]
    ProColors,
    /// Toggle on/off with CC2/CC3 (MC6 MkII, MC8, MC3).
    Simple,
    Off,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MidiSettings {
    /// Connect to devices whose name contains this.
    pub controller: String,
    /// Take footswitch MIDI straight from the controller (true), or from the
    /// DAW track the plugin is on (false).
    pub direct: bool,
    pub feedback: FeedbackMode,
    /// The channel the MC6's switches send on (and it listens on, for CC2/CC3).
    pub channel: u8,
    /// Port to follow MIDI clock from ("client:port" name).
    pub clock_in: String,
    /// Ports to send MIDI clock to.
    pub clock_out: Vec<String>,
    /// Any other MIDI controllers to take input from ("client:port" names).
    pub controllers: Vec<String>,
    /// Light up the buttons of those controllers to show the looper's state.
    pub lights: bool,
    /// The values sent for those lights.
    pub led: LedValues,
}

impl Default for MidiSettings {
    fn default() -> Self {
        Self {
            controller: "MC6".into(), direct: true, feedback: FeedbackMode::ProColors, channel: 16,
            clock_in: String::new(), clock_out: vec![], controllers: vec![], lights: true,
            led: LedValues::default(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MidiStatus {
    pub ok: bool,
    pub error: Option<String>,
    pub controller: Option<String>,
    /// The controller is there but couldn't be opened.
    pub controller_busy: Option<String>,
    /// Other controllers connected right now.
    pub others: Vec<String>,
    pub ports_in: Vec<String>,
    pub ports_out: Vec<String>,
    pub last_message: Option<String>,
    pub program: Option<String>,
    pub clock_in_active: bool,
}

/// Messages from the audio thread to the MIDI thread.
pub enum Out {
    Clock(u32),
    Start,
    Stop,
}

pub struct Midi {
    pub settings: Mutex<MidiSettings>,
    pub mapping: Mutex<Mapping>,
    pub status: Mutex<MidiStatus>,
    pub feedback: Mutex<Feedback>,
    /// Action waiting for MIDI learn.
    pub learn: Mutex<Option<Action>>,
    pub program_request: AtomicBool,
    actions_tx: Sender<(Action, u8)>,
    actions_rx: Mutex<Receiver<(Action, u8)>>,
    out_tx: Mutex<Sender<Out>>,
    out_rx: Mutex<Option<Receiver<Out>>>,
    // MIDI clock in
    clk_running: AtomicBool,
    clk_tempo: AtomicU64,
    clk_beats: AtomicU64,
    clk_time: AtomicU64,
    base: Instant,
    stop: AtomicBool,
    pub dirty: AtomicBool,
}

fn f(a: &AtomicU64) -> f64 {
    f64::from_bits(a.load(Ordering::Relaxed))
}
fn setf(a: &AtomicU64, v: f64) {
    a.store(v.to_bits(), Ordering::Relaxed)
}

impl Midi {
    pub fn new() -> Arc<Self> {
        let (atx, arx) = channel();
        let (otx, orx) = channel();
        Arc::new(Self {
            settings: Mutex::new(MidiSettings::default()),
            mapping: Mutex::new(Mapping::default()),
            status: Mutex::new(MidiStatus::default()),
            feedback: Mutex::new(Feedback::default()),
            learn: Mutex::new(None),
            program_request: AtomicBool::new(false),
            actions_tx: atx,
            actions_rx: Mutex::new(arx),
            out_tx: Mutex::new(otx),
            out_rx: Mutex::new(Some(orx)),
            clk_running: AtomicBool::new(false),
            clk_tempo: AtomicU64::new(120f64.to_bits()),
            clk_beats: AtomicU64::new(0f64.to_bits()),
            clk_time: AtomicU64::new(0),
            base: Instant::now(),
            stop: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
        })
    }

    /// Start the MIDI thread (once).
    pub fn start(self: &Arc<Self>) {
        let rx = match self.out_rx.lock().take() {
            Some(rx) => rx,
            None => return,
        };
        let me = self.clone();
        let _ = std::thread::Builder::new().name("ouroboros-midi".into()).spawn(move || {
            if let Err(e) = me.run(rx) {
                let mut s = me.status.lock();
                s.ok = false;
                s.error = Some(format!("MIDI isn't available: {e}"));
            }
        });
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Controller actions that arrived, with their values (audio thread).
    pub fn take_actions(&self, mut f: impl FnMut(Action, u8)) {
        if let Some(rx) = self.actions_rx.try_lock() {
            while let Ok((a, v)) = rx.try_recv() {
                f(a, v);
            }
        }
    }

    /// Controller input arriving through the DAW (plugin, when not direct).
    pub fn host_msg(&self, kind: Kind, channel: u8, num: u8, value: u8) {
        if (value > 0 || kind == Kind::Program) && self.learn_msg(channel, num, kind) {
            return;
        }
        if let Some(map) = self.mapping.try_lock() {
            if let Some(x) = map.lookup(kind, channel, num, value) {
                let _ = self.actions_tx.send(x);
            }
        }
    }

    pub fn send_action(&self, a: Action) {
        let _ = self.actions_tx.send((a, 127));
    }

    fn learn_msg(&self, channel: u8, num: u8, kind: Kind) -> bool {
        if let Some(mut l) = self.learn.try_lock() {
            if let Some(a) = l.take() {
                self.mapping.lock().learn(a, channel, num, kind);
                self.dirty.store(true, Ordering::Relaxed);
                return true;
            }
        }
        false
    }

    pub fn out(&self, o: Out) {
        if let Some(tx) = self.out_tx.try_lock() {
            let _ = tx.send(o);
        }
    }

    /// The MIDI clock's tempo and position, if it's running.
    pub fn clock(&self) -> ExtClock {
        let running = self.clk_running.load(Ordering::Relaxed);
        let tempo = f(&self.clk_tempo);
        let beats = f(&self.clk_beats);
        let t = self.clk_time.load(Ordering::Relaxed) as f64 * 1e-9;
        let now = self.base.elapsed().as_secs_f64();
        let ahead = ((now - t) * tempo / 60.0).clamp(0.0, 1.0 / 24.0);
        ExtClock { playing: running, ppq: Some(beats + ahead), tempo: Some(tempo) }
    }

    /// A controller message arrived on the control input.
    fn control_in(&self, kind: Kind, ch: u8, num: u8, val: u8) {
        let text = match kind {
            Kind::Cc => format!("CC {num} = {val}"),
            Kind::Note => format!("Note {num} ({val})"),
            Kind::Program => format!("Program change {}", num as u32 + 1),
        };
        self.status.lock().last_message = Some(format!("{text} (channel {ch})"));
        if (val > 0 || kind == Kind::Program) && self.learn_msg(ch, num, kind) {
            return;
        }
        if let Some(x) = self.mapping.lock().lookup(kind, ch, num, val) {
            let _ = self.actions_tx.send(x);
        }
    }

    /// A MIDI clock tick (24 per beat).
    fn clock_tick(&self, c: &mut ClockIn) {
        let now = self.base.elapsed().as_secs_f64();
        c.ticks += 1;
        c.tick_times.push(now);
        if c.tick_times.len() > 48 {
            c.tick_times.remove(0);
        }
        if c.tick_times.len() >= 12 {
            let span = c.tick_times[c.tick_times.len() - 1] - c.tick_times[0];
            let per_tick = span / (c.tick_times.len() - 1) as f64;
            let raw = 60.0 / (per_tick * 24.0);
            // steady tempo: ignore jitter, snap near-whole values
            let mut tmp = (raw * 10.0).round() / 10.0;
            if (tmp - tmp.round()).abs() <= 0.15 {
                tmp = tmp.round();
            }
            if (tmp - c.shown_tempo).abs() >= 0.3 || c.shown_tempo == 0.0 {
                c.shown_tempo = tmp;
                setf(&self.clk_tempo, tmp.clamp(20.0, 400.0));
            }
        }
        if self.clk_running.load(Ordering::Relaxed) {
            setf(&self.clk_beats, c.ticks as f64 / 24.0);
            self.clk_time.store((now * 1e9) as u64, Ordering::Relaxed);
        }
        self.status.lock().clock_in_active = true;
    }

    fn clock_start(&self, c: &mut ClockIn) {
        c.ticks = 0;
        setf(&self.clk_beats, 0.0);
        self.clk_time.store((self.base.elapsed().as_secs_f64() * 1e9) as u64, Ordering::Relaxed);
        self.clk_running.store(true, Ordering::Relaxed);
    }

    fn clock_continue(&self) {
        self.clk_running.store(true, Ordering::Relaxed);
    }

    fn clock_stop(&self) {
        self.clk_running.store(false, Ordering::Relaxed);
    }

    /// Song position, in 16ths.
    fn clock_songpos(&self, c: &mut ClockIn, sixteenths: u64) {
        c.ticks = sixteenths * 6;
        setf(&self.clk_beats, c.ticks as f64 / 24.0);
    }
}

/// Incoming MIDI clock: the tempo comes from the spacing of the ticks.
#[derive(Default)]
struct ClockIn {
    ticks: u64,
    tick_times: Vec<f64>,
    shown_tempo: f64,
}

#[cfg(all(target_os = "linux", not(feature = "portable-midi")))]
#[path = "midi_alsa.rs"]
mod backend;
#[cfg(any(not(target_os = "linux"), feature = "portable-midi"))]
#[path = "midi_portable.rs"]
mod backend;

/// Smooths a MIDI clock (which jitters by a millisecond or so) into a steady
/// position, so loops don't warble: runs at the clock's tempo and is nudged
/// toward the clock, jumping only on big differences.
#[derive(Default)]
pub struct ClockFollower {
    ppq: f64,
    playing: bool,
}

impl ClockFollower {
    pub fn next(&mut self, c: ExtClock, frames: usize, sr: f64) -> ExtClock {
        let tempo = c.tempo.unwrap_or(120.0);
        let target = c.ppq.unwrap_or(0.0);
        if !c.playing {
            self.playing = false;
            return ExtClock { playing: false, ppq: Some(self.ppq), tempo: c.tempo };
        }
        if !self.playing {
            self.playing = true;
            self.ppq = target;
        } else {
            let err = target - self.ppq;
            if err.abs() > 0.25 {
                self.ppq = target;
            } else {
                self.ppq += err * 0.02;
            }
        }
        let out = ExtClock { playing: true, ppq: Some(self.ppq), tempo: Some(tempo) };
        self.ppq += frames as f64 * tempo / 60.0 / sr;
        out
    }
}
