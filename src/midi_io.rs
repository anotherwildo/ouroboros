//! Direct MIDI through the ALSA sequencer (works the same in the app and in
//! the plugin): footswitch input, LED feedback and bank programming for the
//! MC6 Pro, MIDI clock in (follow BeatPad or anything else) and clock out.
//!
//! Ports: "control in", "feedback out", "clock in", "clock out". The MC6 Pro
//! is found and connected automatically; clock ports are picked on screen or
//! connected with any patchbay (qpwgraph, aconnect).

use crate::looper::{Action, ExtClock};
use crate::mc6::{self, Feedback, Kind, LedValues, Look, Mapping};
use std::collections::HashMap;
use alsa::seq::{Addr, ClientIter, EvCtrl, EvNote, EvQueueControl, Event, EventType, PortCap, PortIter, PortSubscribe, PortType, Seq};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::ffi::CString;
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

    fn run(self: &Arc<Self>, out_rx: Receiver<Out>) -> Result<(), String> {
        let seq = Seq::open(None, None, true).map_err(|e| e.to_string())?;
        let name = CString::new("Ouroboros").unwrap();
        seq.set_client_name(&name).map_err(|e| e.to_string())?;
        let me = seq.client_id().map_err(|e| e.to_string())?;
        let t = PortType::MIDI_GENERIC | PortType::APPLICATION;
        let port = |n: &str, caps| seq.create_simple_port(&CString::new(n).unwrap(), caps, t).map_err(|e| e.to_string());
        let p_ctl = port("control in", PortCap::WRITE | PortCap::SUBS_WRITE)?;
        let p_fb = port("feedback out", PortCap::READ | PortCap::SUBS_READ)?;
        let p_cin = port("clock in", PortCap::WRITE | PortCap::SUBS_WRITE)?;
        let p_cout = port("clock out", PortCap::READ | PortCap::SUBS_READ)?;
        let p_lights = port("lights out", PortCap::READ | PortCap::SUBS_READ)?;
        let mut others_from: Vec<(Addr, String)> = vec![];
        let mut lights_to: Vec<Addr> = vec![];
        let mut lit: HashMap<(u8, u8, u8), u8> = HashMap::new();
        {
            let mut s = self.status.lock();
            s.ok = true;
            s.error = None;
        }
        let mut last_scan = Instant::now() - Duration::from_secs(10);
        let mut ctl_from: Option<Addr> = None;
        let mut fb_to: Option<Addr> = None;
        let mut clk_from: Option<(Addr, String)> = None;
        let mut clk_to: Vec<(Addr, String)> = vec![];
        let mut sent: [Option<Look>; 24] = [None; 24];
        let mut last_refresh = Instant::now();
        let mut last_lights_refresh = Instant::now();
        let mut tick_times: Vec<f64> = Vec::with_capacity(64);
        let mut ticks: u64 = 0;
        let mut shown_tempo = 0.0f64;
        let mut program_queue: Vec<Vec<u8>> = vec![];
        let mut program_total = 0;
        let mut last_program_send = Instant::now();

        let send = |ev: &mut Event, port: i32| {
            ev.set_source(port);
            ev.set_subs();
            ev.set_direct();
            let _ = seq.event_output_direct(ev);
        };

        while !self.stop.load(Ordering::Relaxed) {
            // ---- connections
            if last_scan.elapsed() > Duration::from_secs(2) {
                last_scan = Instant::now();
                let st = self.settings.lock().clone();
                let hint = st.controller.to_lowercase();
                let (mut ins, mut outs) = (vec![], vec![]);
                let (mut found_in, mut found_out) = (None, None);
                let mut want_in: Vec<(Addr, String)> = vec![];
                let mut writable: Vec<(Addr, String)> = vec![];
                for c in ClientIter::new(&seq) {
                    if c.get_client() == me || c.get_client() == 0 {
                        continue;
                    }
                    let cname = c.get_name().unwrap_or("").to_string();
                    for p in PortIter::new(&seq, c.get_client()) {
                        let caps = p.get_capability();
                        let full = format!("{}:{}", cname, p.get_name().unwrap_or(""));
                        let addr = Addr { client: c.get_client(), port: p.get_port() };
                        if caps.contains(PortCap::READ | PortCap::SUBS_READ) {
                            ins.push(full.clone());
                            if st.direct && st.controllers.contains(&full) {
                                want_in.push((addr, full.clone()));
                            }
                            if !hint.is_empty() && full.to_lowercase().contains(&hint) && found_in.is_none() {
                                found_in = Some((addr, cname.clone()));
                            }
                        }
                        if caps.contains(PortCap::WRITE | PortCap::SUBS_WRITE) {
                            outs.push(full.clone());
                            writable.push((addr, full.clone()));
                            if !hint.is_empty() && full.to_lowercase().contains(&hint) && found_out.is_none() {
                                found_out = Some(addr);
                            }
                            if st.clock_out.contains(&full) && !clk_to.iter().any(|(_, n)| n == &full) {
                                if connect(&seq, Addr { client: me, port: p_cout }, addr) {
                                    clk_to.push((addr, full.clone()));
                                }
                            }
                        }
                        if !st.clock_in.is_empty() && full == st.clock_in && clk_from.as_ref().map(|c| &c.1) != Some(&full) {
                            if let Some((old, _)) = clk_from.take() {
                                let _ = seq.unsubscribe_port(old, Addr { client: me, port: p_cin });
                            }
                            if connect(&seq, addr, Addr { client: me, port: p_cin }) {
                                clk_from = Some((addr, full.clone()));
                            }
                        }
                    }
                }
                // controller
                if st.direct {
                    if let Some((a, n)) = &found_in {
                        if ctl_from != Some(*a) && connect(&seq, *a, Addr { client: me, port: p_ctl }) {
                            ctl_from = Some(*a);
                            self.status.lock().controller = Some(n.clone());
                        }
                    }
                } else if let Some(a) = ctl_from.take() {
                    let _ = seq.unsubscribe_port(a, Addr { client: me, port: p_ctl });
                }
                if found_in.is_none() {
                    ctl_from = None;
                    if st.direct {
                        self.status.lock().controller = None;
                    }
                }
                match found_out {
                    Some(a) if fb_to != Some(a) => {
                        if connect(&seq, Addr { client: me, port: p_fb }, a) {
                            fb_to = Some(a);
                            sent = [None; 24];
                        }
                    }
                    None => fb_to = None,
                    _ => {}
                }
                // other controllers: connect the chosen ones, drop the rest
                let mc6_in = found_in.as_ref().map(|f| f.0);
                for (a, n) in &want_in {
                    if Some(*a) != mc6_in && !others_from.iter().any(|(x, _)| x == a) && connect(&seq, *a, Addr { client: me, port: p_ctl }) {
                        others_from.push((*a, n.clone()));
                    }
                }
                others_from.retain(|(a, _)| {
                    let keep = want_in.iter().any(|(x, _)| x == a);
                    if !keep {
                        let _ = seq.unsubscribe_port(*a, Addr { client: me, port: p_ctl });
                    }
                    keep
                });
                // their lights: the same port name if it takes input, else the
                // first port of the same device that does
                let mut want_out: Vec<Addr> = vec![];
                if st.lights {
                    for (_, n) in &want_in {
                        let client = n.split(':').next().unwrap_or("");
                        let pick = writable.iter().find(|(_, w)| w == n)
                            .or_else(|| writable.iter().find(|(_, w)| w.split(':').next() == Some(client)));
                        if let Some((a, _)) = pick {
                            if !want_out.contains(a) {
                                want_out.push(*a);
                            }
                        }
                    }
                }
                for a in &want_out {
                    if !lights_to.contains(a) && connect(&seq, Addr { client: me, port: p_lights }, *a) {
                        lights_to.push(*a);
                        lit.clear();
                    }
                }
                lights_to.retain(|a| {
                    let keep = want_out.contains(a);
                    if !keep {
                        let _ = seq.unsubscribe_port(Addr { client: me, port: p_lights }, *a);
                    }
                    keep
                });
                self.status.lock().others = others_from.iter().map(|(_, n)| n.clone()).collect();
                // drop clock connections that were turned off or vanished
                clk_to.retain(|(a, n)| {
                    let keep = st.clock_out.contains(n) && outs.contains(n);
                    if !keep {
                        let _ = seq.unsubscribe_port(Addr { client: me, port: p_cout }, *a);
                    }
                    keep
                });
                if st.clock_in.is_empty() || !ins.contains(&st.clock_in) {
                    if let Some((a, _)) = clk_from.take() {
                        let _ = seq.unsubscribe_port(a, Addr { client: me, port: p_cin });
                    }
                }
                let mut s = self.status.lock();
                s.ports_in = ins.into_iter().filter(|n| !n.starts_with("Ouroboros:") && !n.starts_with("Midi Through")).collect();
                s.ports_out = outs.into_iter().filter(|n| !n.starts_with("Ouroboros:") && !n.starts_with("Midi Through")).collect();
            }

            // ---- input
            let mut got = false;
            {
                let mut input = seq.input();
                while let Ok(ev) = input.event_input() {
                    got = true;
                    let dest_port = ev.get_dest().port;
                    match ev.get_type() {
                        EventType::Controller | EventType::Noteon | EventType::Pgmchange if dest_port as i32 == p_ctl => {
                            let (kind, ch, num, val, text) = match ev.get_type() {
                                EventType::Controller => match ev.get_data::<EvCtrl>() {
                                    Some(c) => {
                                        let (n, v) = (c.param as u8, c.value.clamp(0, 127) as u8);
                                        (Kind::Cc, c.channel + 1, n, v, format!("CC {n} = {v}"))
                                    }
                                    None => continue,
                                },
                                EventType::Noteon => match ev.get_data::<EvNote>() {
                                    Some(n) => (Kind::Note, n.channel + 1, n.note, n.velocity, format!("Note {} ({})", n.note, n.velocity)),
                                    None => continue,
                                },
                                _ => match ev.get_data::<EvCtrl>() {
                                    Some(c) => {
                                        let n = c.value.clamp(0, 127) as u8;
                                        (Kind::Program, c.channel + 1, n, 127, format!("Program change {}", n as u32 + 1))
                                    }
                                    None => continue,
                                },
                            };
                            self.status.lock().last_message = Some(format!("{text} (channel {ch})"));
                            if (val > 0 || kind == Kind::Program) && self.learn_msg(ch, num, kind) {
                                continue;
                            }
                            if let Some(x) = self.mapping.lock().lookup(kind, ch, num, val) {
                                let _ = self.actions_tx.send(x);
                            }
                        }
                        EventType::Clock if dest_port as i32 == p_cin => {
                            let now = self.base.elapsed().as_secs_f64();
                            ticks += 1;
                            tick_times.push(now);
                            if tick_times.len() > 48 {
                                tick_times.remove(0);
                            }
                            if tick_times.len() >= 12 {
                                let span = tick_times[tick_times.len() - 1] - tick_times[0];
                                let per_tick = span / (tick_times.len() - 1) as f64;
                                let raw = 60.0 / (per_tick * 24.0);
                                // steady tempo: ignore jitter, snap near-whole values
                                let mut tmp = (raw * 10.0).round() / 10.0;
                                if (tmp - tmp.round()).abs() <= 0.15 {
                                    tmp = tmp.round();
                                }
                                if (tmp - shown_tempo).abs() >= 0.3 || shown_tempo == 0.0 {
                                    shown_tempo = tmp;
                                    setf(&self.clk_tempo, tmp.clamp(20.0, 400.0));
                                }
                            }
                            if self.clk_running.load(Ordering::Relaxed) {
                                setf(&self.clk_beats, ticks as f64 / 24.0);
                                self.clk_time.store((now * 1e9) as u64, Ordering::Relaxed);
                            }
                            self.status.lock().clock_in_active = true;
                        }
                        EventType::Start if dest_port as i32 == p_cin => {
                            ticks = 0;
                            setf(&self.clk_beats, 0.0);
                            self.clk_time.store((self.base.elapsed().as_secs_f64() * 1e9) as u64, Ordering::Relaxed);
                            self.clk_running.store(true, Ordering::Relaxed);
                        }
                        EventType::Continue if dest_port as i32 == p_cin => {
                            self.clk_running.store(true, Ordering::Relaxed);
                        }
                        EventType::Stop if dest_port as i32 == p_cin => {
                            self.clk_running.store(false, Ordering::Relaxed);
                        }
                        EventType::Songpos if dest_port as i32 == p_cin => {
                            if let Some(c) = ev.get_data::<EvCtrl>() {
                                // song position is in 16ths
                                ticks = c.value.max(0) as u64 * 6;
                                setf(&self.clk_beats, ticks as f64 / 24.0);
                            }
                        }
                        _ => {}
                    }
                }
            }

            // ---- clock out
            while let Ok(o) = out_rx.try_recv() {
                if clk_to.is_empty() {
                    continue;
                }
                let t = match o {
                    Out::Clock(_) => EventType::Clock,
                    Out::Start => EventType::Start,
                    Out::Stop => EventType::Stop,
                };
                let mut ev = Event::new(t, &EvQueueControl { queue: 0, value: () });
                send(&mut ev, p_cout);
            }

            // ---- MC6 bank programming (paced so the controller keeps up)
            if self.program_request.swap(false, Ordering::Relaxed) {
                let ch = self.settings.lock().channel;
                program_queue = mc6::program_bank(ch, mc6::MC6_PRO);
                program_queue.reverse();
                program_total = program_queue.len();
                self.status.lock().program = Some(if fb_to.is_some() { "Writing the bank…".into() } else { "MC6 Pro not connected".into() });
                if fb_to.is_none() {
                    program_queue.clear();
                }
            }
            if !program_queue.is_empty() && last_program_send.elapsed() >= Duration::from_millis(8) {
                last_program_send = Instant::now();
                if let Some(m) = program_queue.pop() {
                    let mut ev = Event::new_ext(EventType::Sysex, m);
                    send(&mut ev, p_fb);
                    let done = program_total - program_queue.len();
                    self.status.lock().program = Some(if program_queue.is_empty() {
                        sent = [None; 24];
                        "Bank written. The switches now control the looper.".into()
                    } else {
                        format!("Writing the bank… {}%", done * 100 / program_total.max(1))
                    });
                }
            }

            // ---- LED feedback
            if fb_to.is_some() && program_queue.is_empty() {
                let st = self.settings.lock().clone();
                if last_refresh.elapsed() > Duration::from_secs(3) {
                    // the MC6 forgets live colours when its bank changes; resend now and then
                    last_refresh = Instant::now();
                    sent = [None; 24];
                }
                let fbk = *self.feedback.lock();
                let looks = mc6::looks(&fbk);
                for (p, look) in looks.iter().enumerate() {
                    if sent[p] == Some(*look) {
                        continue;
                    }
                    sent[p] = Some(*look);
                    match st.feedback {
                        FeedbackMode::ProColors => {
                            let mut ev = Event::new_ext(EventType::Sysex, mc6::look_message(mc6::MC6_PRO, p, *look));
                            send(&mut ev, p_fb);
                        }
                        FeedbackMode::Simple if p < 6 => {
                            let on = look.led != mc6::color::BLACK && look.led != mc6::color::WHITE;
                            let m = mc6::simple_message(st.channel, p, on);
                            let mut ev = Event::new(EventType::Controller, &EvCtrl { channel: m[0] & 0x0F, param: m[1] as u32, value: m[2] as i32 });
                            send(&mut ev, p_fb);
                        }
                        _ => {}
                    }
                }
            }
            // ---- lights on other controllers
            if !lights_to.is_empty() {
                if last_lights_refresh.elapsed() > Duration::from_secs(3) {
                    last_lights_refresh = Instant::now();
                    lit.clear();
                }
                let led = self.settings.lock().led;
                let fbk = *self.feedback.lock();
                let blink_on = (self.base.elapsed().as_millis() / 250) % 2 == 0;
                let map = self.mapping.lock().clone();
                for b in &map.bindings {
                    if b.action.is_continuous() || b.kind() == Kind::Program {
                        continue;
                    }
                    let Some(v) = mc6::led_value(b.action, &fbk, &led, blink_on) else { continue };
                    let ch = b.channel.clamp(1, 16) - 1;
                    let key = (b.note as u8, ch, b.cc);
                    if lit.get(&key) == Some(&v) {
                        continue;
                    }
                    lit.insert(key, v);
                    let mut ev = if b.note {
                        Event::new(EventType::Noteon, &EvNote { channel: ch, note: b.cc, velocity: v, off_velocity: 0, duration: 0 })
                    } else {
                        Event::new(EventType::Controller, &EvCtrl { channel: ch, param: b.cc as u32, value: v as i32 })
                    };
                    send(&mut ev, p_lights);
                }
            }
            if !got {
                // sleep a little; wake early for input
                let mut fds = alsa::poll::Descriptors::get(&(&seq, Some(alsa::Direction::Capture))).unwrap_or_default();
                let _ = alsa::poll::poll(&mut fds, 1);
            }
        }
        Ok(())
    }
}

fn connect(seq: &Seq, sender: Addr, dest: Addr) -> bool {
    match PortSubscribe::empty() {
        Ok(s) => {
            s.set_sender(sender);
            s.set_dest(dest);
            seq.subscribe_port(&s).is_ok() || {
                // already connected counts as connected
                alsa::seq::PortSubscribeIter::new(seq, sender, alsa::seq::QuerySubsType::READ)
                    .any(|x| x.get_dest() == dest)
            }
        }
        Err(_) => false,
    }
}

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
