//! The MIDI thread on Linux, through the ALSA sequencer: Ouroboros gets its
//! own ports that any patchbay (qpwgraph, aconnect) shows.

use super::*;
use alsa::seq::{Addr, ClientIter, EvCtrl, EvNote, EvQueueControl, Event, EventType, PortCap, PortIter, PortSubscribe, PortType, Seq};
use std::ffi::CString;

impl Midi {
    pub(super) fn run(self: &Arc<Self>, out_rx: Receiver<Out>) -> Result<(), String> {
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
        let mut clk = ClockIn::default();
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
                            let _ = text;
                            self.control_in(kind, ch, num, val);
                        }
                        EventType::Clock if dest_port as i32 == p_cin => self.clock_tick(&mut clk),
                        EventType::Start if dest_port as i32 == p_cin => self.clock_start(&mut clk),
                        EventType::Continue if dest_port as i32 == p_cin => self.clock_continue(),
                        EventType::Stop if dest_port as i32 == p_cin => self.clock_stop(),
                        EventType::Songpos if dest_port as i32 == p_cin => {
                            if let Some(c) = ev.get_data::<EvCtrl>() {
                                self.clock_songpos(&mut clk, c.value.max(0) as u64);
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

