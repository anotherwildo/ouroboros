//! The MIDI thread on macOS (CoreMIDI) and Windows, through midir.
//!
//! It does what the ALSA version does: finds the MC6 Pro by name, listens to it
//! and to the other controllers you pick, lights their switches, follows a MIDI
//! clock and sends one. Ouroboros also makes its own "Ouroboros clock out" and
//! "Ouroboros clock in" ports that other apps (BeatPad, Bitwig) can connect to.
//! Windows apps can't make ports, so there you pick the ports of a virtual MIDI
//! cable program (such as loopMIDI) instead.
//!
//! On Linux this is only used with the `portable-midi` feature, for testing.

use super::*;
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};

/// Where an incoming message came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Src {
    Control,
    Clock,
}

type Incoming = Sender<(Src, Vec<u8>)>;

const OWN: &str = "Ouroboros";

fn new_input() -> Result<MidiInput, String> {
    let mut m = MidiInput::new(OWN).map_err(|e| e.to_string())?;
    m.ignore(Ignore::None);
    Ok(m)
}

fn input_names() -> Vec<String> {
    let Ok(m) = new_input() else { return vec![] };
    m.ports().iter().filter_map(|p| m.port_name(p).ok()).filter(|n| !n.starts_with(OWN)).collect()
}

fn output_names() -> Vec<String> {
    let Ok(m) = MidiOutput::new(OWN) else { return vec![] };
    m.ports().iter().filter_map(|p| m.port_name(p).ok()).filter(|n| !n.starts_with(OWN)).collect()
}

fn open_input(name: &str, src: Src, tx: &Incoming) -> Option<MidiInputConnection<()>> {
    let m = new_input().ok()?;
    let port = m.ports().into_iter().find(|p| m.port_name(p).ok().as_deref() == Some(name))?;
    let tx = tx.clone();
    m.connect(&port, "Ouroboros in", move |_, msg, _| {
        let _ = tx.send((src, msg.to_vec()));
    }, ())
    .ok()
}

fn open_output(name: &str) -> Option<MidiOutputConnection> {
    let m = MidiOutput::new(OWN).ok()?;
    let port = m.ports().into_iter().find(|p| m.port_name(p).ok().as_deref() == Some(name))?;
    m.connect(&port, "Ouroboros out").ok()
}

/// One end we're connected to, kept by name.
struct Conn<C> {
    name: String,
    conn: C,
}

/// The decoded parts of a channel message.
fn control(msg: &[u8]) -> Option<(Kind, u8, u8, u8)> {
    let status = *msg.first()?;
    let ch = (status & 0x0F) + 1;
    match status & 0xF0 {
        0xB0 => Some((Kind::Cc, ch, *msg.get(1)? & 0x7F, *msg.get(2)? & 0x7F)),
        0x90 => Some((Kind::Note, ch, *msg.get(1)? & 0x7F, *msg.get(2)? & 0x7F)),
        0xC0 => Some((Kind::Program, ch, *msg.get(1)? & 0x7F, 127)),
        _ => None,
    }
}

impl Midi {
    pub(super) fn run(self: &Arc<Self>, out_rx: Receiver<Out>) -> Result<(), String> {
        // check MIDI works at all before going on
        new_input()?;
        let (tx, rx) = channel::<(Src, Vec<u8>)>();

        // our own ports, for apps that connect to us
        #[cfg(unix)]
        let (_own_clock_in, mut own_clock_out) = {
            use midir::os::unix::{VirtualInput, VirtualOutput};
            let t = tx.clone();
            let cin = new_input()?
                .create_virtual("Ouroboros clock in", move |_, msg, _| {
                    let _ = t.send((Src::Clock, msg.to_vec()));
                }, ())
                .ok();
            let cout = MidiOutput::new(OWN).ok().and_then(|m| m.create_virtual("Ouroboros clock out").ok());
            (cin, cout)
        };
        #[cfg(not(unix))]
        let mut own_clock_out: Option<MidiOutputConnection> = None;

        {
            let mut s = self.status.lock();
            s.ok = true;
            s.error = None;
        }
        let mut ctl_from: Option<Conn<MidiInputConnection<()>>> = None;
        let mut fb_to: Option<Conn<MidiOutputConnection>> = None;
        let mut others_from: Vec<Conn<MidiInputConnection<()>>> = vec![];
        let mut lights_to: Vec<Conn<MidiOutputConnection>> = vec![];
        let mut clk_from: Option<Conn<MidiInputConnection<()>>> = None;
        let mut clk_to: Vec<Conn<MidiOutputConnection>> = vec![];
        let mut lit: HashMap<(u8, u8, u8), u8> = HashMap::new();
        let mut sent: [Option<Look>; 24] = [None; 24];
        let mut last_scan = Instant::now() - Duration::from_secs(10);
        let mut last_refresh = Instant::now();
        let mut last_lights_refresh = Instant::now();
        let mut clk = ClockIn::default();
        let mut program_queue: Vec<Vec<u8>> = vec![];
        let mut program_total = 0;
        let mut last_program_send = Instant::now();

        while !self.stop.load(Ordering::Relaxed) {
            // ---- connections
            if last_scan.elapsed() > Duration::from_secs(2) {
                last_scan = Instant::now();
                // CoreMIDI only notices devices plugged in later while the run loop of the thread
                // that used it first is running. In the app that's this thread.
                #[cfg(target_os = "macos")]
                core_foundation::runloop::CFRunLoop::run_in_mode(
                    unsafe { core_foundation::runloop::kCFRunLoopDefaultMode },
                    Duration::from_millis(1),
                    false,
                );
                let st = self.settings.lock().clone();
                let hint = st.controller.to_lowercase();
                let ins = input_names();
                let outs = output_names();
                let matches = |n: &String| !hint.is_empty() && n.to_lowercase().contains(&hint);

                // the main controller (MC6 Pro): input and feedback
                let found_in = if st.direct { ins.iter().find(|n| matches(n)).cloned() } else { None };
                if ctl_from.as_ref().map(|c| &c.name) != found_in.as_ref() {
                    ctl_from = found_in.as_ref().and_then(|n| open_input(n, Src::Control, &tx).map(|conn| Conn { name: n.clone(), conn }));
                    self.status.lock().controller = ctl_from.as_ref().map(|c| c.name.clone());
                }
                let found_out = outs.iter().find(|n| matches(n)).cloned();
                if fb_to.as_ref().map(|c| &c.name) != found_out.as_ref() {
                    fb_to = found_out.as_ref().and_then(|n| open_output(n).map(|conn| Conn { name: n.clone(), conn }));
                    sent = [None; 24];
                }

                // other controllers you picked
                let want_in: Vec<&String> = if st.direct {
                    ins.iter().filter(|n| st.controllers.contains(n) && Some(*n) != found_in.as_ref()).collect()
                } else {
                    vec![]
                };
                others_from.retain(|c| want_in.contains(&&c.name));
                for n in &want_in {
                    if !others_from.iter().any(|c| &c.name == *n) {
                        if let Some(conn) = open_input(n, Src::Control, &tx) {
                            others_from.push(Conn { name: (*n).clone(), conn });
                        }
                    }
                }
                // their lights: an output with the same name, else one that starts the same way
                let mut want_out: Vec<String> = vec![];
                if st.lights {
                    for n in &want_in {
                        let device = n.split(':').next().unwrap_or(n);
                        let pick = outs.iter().find(|o| o == n).or_else(|| outs.iter().find(|o| o.starts_with(device)));
                        if let Some(o) = pick {
                            if !want_out.contains(o) {
                                want_out.push(o.clone());
                            }
                        }
                    }
                }
                lights_to.retain(|c| want_out.contains(&c.name));
                for n in &want_out {
                    if !lights_to.iter().any(|c| &c.name == n) {
                        if let Some(conn) = open_output(n) {
                            lights_to.push(Conn { name: n.clone(), conn });
                            lit.clear();
                        }
                    }
                }
                {
                    // Windows usually lets one program at a time use a MIDI device
                    let mut busy: Vec<String> = want_in.iter().filter(|n| !others_from.iter().any(|c| c.name == ***n)).map(|n| (*n).clone()).collect();
                    if ctl_from.is_none() {
                        busy.extend(found_in.clone());
                    }
                    let mut s = self.status.lock();
                    s.others = others_from.iter().map(|c| c.name.clone()).collect();
                    s.busy = busy;
                }

                // clock
                let want_clk = (!st.clock_in.is_empty() && ins.contains(&st.clock_in)).then(|| st.clock_in.clone());
                if clk_from.as_ref().map(|c| &c.name) != want_clk.as_ref() {
                    clk_from = want_clk.as_ref().and_then(|n| open_input(n, Src::Clock, &tx).map(|conn| Conn { name: n.clone(), conn }));
                }
                clk_to.retain(|c| st.clock_out.contains(&c.name) && outs.contains(&c.name));
                for n in &st.clock_out {
                    if outs.contains(n) && !clk_to.iter().any(|c| &c.name == n) {
                        if let Some(conn) = open_output(n) {
                            clk_to.push(Conn { name: n.clone(), conn });
                        }
                    }
                }

                let mut s = self.status.lock();
                s.ports_in = ins;
                s.ports_out = outs;
            }

            // ---- input
            let mut got = false;
            while let Ok((src, msg)) = rx.try_recv() {
                got = true;
                match (src, msg.first().copied()) {
                    (Src::Clock, Some(0xF8)) => self.clock_tick(&mut clk),
                    (Src::Clock, Some(0xFA)) => self.clock_start(&mut clk),
                    (Src::Clock, Some(0xFB)) => self.clock_continue(),
                    (Src::Clock, Some(0xFC)) => self.clock_stop(),
                    (Src::Clock, Some(0xF2)) if msg.len() >= 3 => {
                        self.clock_songpos(&mut clk, (msg[1] as u64 & 0x7F) | ((msg[2] as u64 & 0x7F) << 7))
                    }
                    (Src::Control, _) => {
                        if let Some((kind, ch, num, val)) = control(&msg) {
                            // a note-on with velocity 0 is a note-off: nothing to do
                            if kind != Kind::Note || val > 0 {
                                self.control_in(kind, ch, num, val);
                            }
                        }
                    }
                    _ => {}
                }
            }

            // ---- clock out
            while let Ok(o) = out_rx.try_recv() {
                let b = match o {
                    Out::Clock(_) => 0xF8,
                    Out::Start => 0xFA,
                    Out::Stop => 0xFC,
                };
                for c in &mut clk_to {
                    let _ = c.conn.send(&[b]);
                }
                if let Some(c) = own_clock_out.as_mut() {
                    let _ = c.send(&[b]);
                }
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
                if let (Some(m), Some(fb)) = (program_queue.pop(), fb_to.as_mut()) {
                    let _ = fb.conn.send(&m);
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
            if let Some(fb) = fb_to.as_mut().filter(|_| program_queue.is_empty()) {
                let st = self.settings.lock().clone();
                if last_refresh.elapsed() > Duration::from_secs(3) {
                    // the MC6 forgets live colours when its bank changes; resend now and then
                    last_refresh = Instant::now();
                    sent = [None; 24];
                }
                let fbk = *self.feedback.lock();
                for (p, look) in mc6::looks(&fbk).iter().enumerate() {
                    if sent[p] == Some(*look) {
                        continue;
                    }
                    sent[p] = Some(*look);
                    match st.feedback {
                        FeedbackMode::ProColors => {
                            let _ = fb.conn.send(&mc6::look_message(mc6::MC6_PRO, p, *look));
                        }
                        FeedbackMode::Simple if p < 6 => {
                            let on = look.led != mc6::color::BLACK && look.led != mc6::color::WHITE;
                            let _ = fb.conn.send(&mc6::simple_message(st.channel, p, on));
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
                    let msg = [if b.note { 0x90 } else { 0xB0 } | ch, b.cc & 0x7F, v & 0x7F];
                    for c in &mut lights_to {
                        let _ = c.conn.send(&msg);
                    }
                }
            }

            if !got {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_controller_messages() {
        assert_eq!(control(&[0xB0, 20, 127]), Some((Kind::Cc, 1, 20, 127)));
        assert_eq!(control(&[0x93, 36, 100]), Some((Kind::Note, 4, 36, 100)));
        assert_eq!(control(&[0xCF, 5]), Some((Kind::Program, 16, 5, 127)));
        assert_eq!(control(&[0x80, 36, 0]), None);
        assert_eq!(control(&[0xB0, 20]), None);
        assert_eq!(control(&[]), None);
    }
}
