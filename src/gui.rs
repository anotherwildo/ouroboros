//! The window: six tracks across the middle, global settings on top, and
//! tabs below for the rhythm guide, input FX, the MC6 Pro, and clock/sync.

use crate::fx::{FxKind, FxSettings};
use crate::looper::*;
use crate::mc6::{self, PAGE_NAMES};
use crate::midi_io::FeedbackMode;
use crate::rhythm::{self, RhythmSettings};
use crate::Shared;
use nih_plug::prelude::*;
use nih_plug_egui::egui::{self, Color32, CornerRadius, RichText, Sense, Stroke, Vec2};
use nih_plug_egui::{create_egui_editor, EguiState};
use std::f32::consts::TAU;
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub const WIDTH: u32 = 1240;
pub const HEIGHT: u32 = 800;

const BG: Color32 = Color32::from_rgb(0x15, 0x16, 0x1a);
const PANEL: Color32 = Color32::from_rgb(0x20, 0x22, 0x28);
const CARD: Color32 = Color32::from_rgb(0x2a, 0x2d, 0x35);
const CELL: Color32 = Color32::from_rgb(0x38, 0x3c, 0x47);
const GOLD: Color32 = Color32::from_rgb(0xd9, 0xa4, 0x41);
const REC: Color32 = Color32::from_rgb(0xe0, 0x3e, 0x36);
const DUB: Color32 = Color32::from_rgb(0xf2, 0xc6, 0x2f);
const PLAY: Color32 = Color32::from_rgb(0x34, 0xc7, 0x6a);
const STOPC: Color32 = Color32::from_rgb(0xd8, 0xd8, 0xd8);
const FXC: Color32 = Color32::from_rgb(0x3c, 0xc8, 0xd8);
const DIM: Color32 = Color32::from_rgb(0x8a, 0x8f, 0x9a);

#[derive(PartialEq, Clone, Copy, Default)]
enum Tab {
    #[default]
    Rhythm,
    InputFx,
    Controller,
    Clock,
}

#[derive(Default)]
struct Ui {
    tab: Tab,
    peaks: [f32; N_TRACKS],
    in_peak: f32,
    out_peak: f32,
    confirm_program: bool,
    tempo_edit: Option<f64>,
}

pub fn create(sh: Arc<Shared>, state: Arc<EguiState>) -> Option<Box<dyn Editor>> {
    create_egui_editor(
        state,
        Ui::default(),
        |ctx, _| style(ctx),
        move |ctx, _setter, st| {
            ctx.request_repaint();
            {
                let mut l = sh.looper.lock();
                let (p, i, o) = l.take_peaks();
                for t in 0..N_TRACKS {
                    st.peaks[t] = (st.peaks[t] * 0.85).max(p[t]);
                }
                st.in_peak = (st.in_peak * 0.85).max(i);
                st.out_peak = (st.out_peak * 0.85).max(o);
            }
            egui::TopBottomPanel::top("top").frame(frame(PANEL)).show(ctx, |ui| top_bar(ui, &sh, st));
            egui::TopBottomPanel::bottom("status").frame(frame(PANEL)).show(ctx, |ui| status_bar(ui, &sh));
            egui::TopBottomPanel::bottom("tabs").frame(frame(PANEL)).exact_height(215.0).show(ctx, |ui| tabs(ui, &sh, st));
            egui::CentralPanel::default().frame(frame(BG)).show(ctx, |ui| tracks(ui, &sh, st));
        },
    )
}

fn style(ctx: &egui::Context) {
    let mut s = (*ctx.style()).clone();
    s.visuals = egui::Visuals::dark();
    s.visuals.panel_fill = PANEL;
    s.visuals.selection.bg_fill = GOLD.gamma_multiply(0.8);
    s.visuals.widgets.inactive.bg_fill = CELL;
    s.visuals.widgets.inactive.weak_bg_fill = CELL;
    s.spacing.item_spacing = Vec2::new(6.0, 5.0);
    s.spacing.slider_width = 110.0;
    ctx.set_style(s);
}

fn frame(fill: Color32) -> egui::Frame {
    egui::Frame::new().fill(fill).inner_margin(egui::Margin::same(8))
}

fn toggle(ui: &mut egui::Ui, on: bool, text: &str, color: Color32) -> egui::Response {
    let b = egui::Button::new(RichText::new(text).color(if on { Color32::BLACK } else { Color32::LIGHT_GRAY }))
        .fill(if on { color } else { CELL });
    ui.add(b)
}

fn state_color(s: TState, resume: bool) -> Color32 {
    match s {
        TState::Empty => DIM,
        TState::Armed | TState::Recording => REC,
        TState::Overdubbing => DUB,
        TState::Playing => PLAY,
        TState::Stopped => if resume { PLAY.gamma_multiply(0.5) } else { STOPC },
    }
}

fn state_text(v: &TrackView) -> &'static str {
    match v.state {
        TState::Empty => if v.waiting { "WAIT" } else { "EMPTY" },
        TState::Armed => "AUTO REC",
        TState::Recording => "REC",
        TState::Overdubbing => "DUB",
        TState::Playing => "PLAY",
        TState::Stopped => if v.resume { "WAIT" } else { "STOP" },
    }
}

fn meter(ui: &mut egui::Ui, peak: f32, w: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 5.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(2), CELL);
    let db = 20.0 * peak.max(1e-5).log10();
    let f = ((db + 48.0) / 48.0).clamp(0.0, 1.0);
    let c = if peak > 0.98 { REC } else if peak > 0.7 { DUB } else { PLAY };
    let mut fr = r;
    fr.set_width(r.width() * f);
    p.rect_filled(fr, CornerRadius::same(2), c);
}

// ---------------------------------------------------------------- top bar

fn top_bar(ui: &mut egui::Ui, sh: &Arc<Shared>, st: &mut Ui) {
    let standalone = crate::STANDALONE.load(Ordering::Relaxed);
    ui.horizontal(|ui| {
        ui.label(RichText::new("OUROBOROS").size(20.0).strong().color(GOLD));
        ui.separator();
        let mut l = sh.looper.lock();
        let ext = matches!(l.cfg.clock, ClockSource::Host | ClockSource::MidiClock);

        // tempo
        ui.label("Tempo");
        if ext || l.has_any_loop() {
            ui.label(RichText::new(format!("{:.1}", l.tempo)).strong().size(16.0))
                .on_hover_text(if ext { "Set by the clock you're following" } else { "Set by your loops (clear them to change it)" });
            st.tempo_edit = None;
        } else {
            let mut t = st.tempo_edit.unwrap_or(l.cfg.tempo);
            let r = ui.add(egui::DragValue::new(&mut t).range(40.0..=300.0).speed(0.2).fixed_decimals(1));
            if r.changed() {
                l.cfg.tempo = t;
                st.tempo_edit = Some(t);
            }
            if !r.has_focus() {
                st.tempo_edit = None;
            }
        }
        if ui.button("TAP").on_hover_text("Tap tempo (internal clock)").clicked() {
            l.action(Action::TapTempo);
        }
        // beat dots
        let bpm = l.cfg.beats_per_measure.max(1);
        let beat = if l.running { (l.ppq.rem_euclid(bpm as f64)) as u32 } else { u32::MAX };
        for b in 0..bpm.min(8) {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
            let c = if b == beat { if b == 0 { GOLD } else { STOPC } } else { CELL };
            ui.painter().circle_filled(r.center(), 4.0, c);
        }
        ui.separator();

        ui.label("Clock");
        let mut clk = l.cfg.clock;
        egui::ComboBox::from_id_salt("clock")
            .selected_text(match clk {
                ClockSource::Host => if standalone { "Host" } else { "Bitwig / DAW" },
                ClockSource::Internal => "Internal",
                ClockSource::MidiClock => "MIDI clock",
            })
            .show_ui(ui, |ui| {
                if !standalone {
                    ui.selectable_value(&mut clk, ClockSource::Host, "Bitwig / DAW");
                }
                ui.selectable_value(&mut clk, ClockSource::Internal, "Internal");
                ui.selectable_value(&mut clk, ClockSource::MidiClock, "MIDI clock (BeatPad…)");
            });
        if clk != l.cfg.clock {
            l.cfg.clock = clk;
        }
        let mut bpmeas = l.cfg.beats_per_measure;
        ui.add(egui::DragValue::new(&mut bpmeas).range(1..=12).suffix("/4")).on_hover_text("Beats per measure");
        l.cfg.beats_per_measure = bpmeas;

        ui.separator();
        ui.label("Quantize");
        egui::ComboBox::from_id_salt("quant")
            .width(80.0)
            .selected_text(match l.cfg.quantize {
                Quantize::Off => "Off",
                Quantize::Beat => "Beat",
                Quantize::Measure => "Measure",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut l.cfg.quantize, Quantize::Measure, "Measure");
                ui.selectable_value(&mut l.cfg.quantize, Quantize::Beat, "Beat");
                ui.selectable_value(&mut l.cfg.quantize, Quantize::Off, "Off");
            });
        let ra = l.cfg.rec_action == RecAction::RecDub;
        if toggle(ui, true, if ra { "REC > DUB" } else { "REC > PLAY" }, GOLD.gamma_multiply(0.7))
            .on_hover_text("What the second press does while recording")
            .clicked()
        {
            l.action(Action::ToggleRecAction);
        }
        let single = l.cfg.play_mode == PlayMode::Single;
        if toggle(ui, single, if single { "SINGLE" } else { "MULTI" }, GOLD)
            .on_hover_text("Multi: tracks play together. Single: one track at a time.")
            .clicked()
        {
            l.action(Action::TogglePlayMode);
        }
        if toggle(ui, l.cfg.auto_rec, "AUTO REC", REC).on_hover_text("Recording waits until you play").clicked() {
            l.cfg.auto_rec = !l.cfg.auto_rec;
        }
        if toggle(ui, l.cfg.monitor_input, "MONITOR", PLAY).on_hover_text("Hear the input through the looper").clicked() {
            l.cfg.monitor_input = !l.cfg.monitor_input;
        }
    });
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        let mut l = sh.looper.lock();
        let names = sh.memory_names.lock().clone();
        ui.label(RichText::new("MEMORY").color(DIM));
        if ui.button("◀").clicked() {
            l.action(Action::MemoryPrev);
        }
        let m = l.memory;
        egui::ComboBox::from_id_salt("mem")
            .width(220.0)
            .selected_text(format!("{:02}  {}", m + 1, names.get(m).cloned().unwrap_or_default()))
            .show_ui(ui, |ui| {
                for (i, n) in names.iter().enumerate() {
                    if ui.selectable_label(i == m, format!("{:02}  {}", i + 1, n)).clicked() {
                        l.memory = i;
                        l.memory_request = Some(MemoryRequest::Load(i));
                    }
                }
            });
        if ui.button("▶").clicked() {
            l.action(Action::MemoryNext);
        }
        let mut name = sh.memory_name.lock();
        ui.add(egui::TextEdit::singleline(&mut *name).hint_text("Name").desired_width(150.0));
        drop(name);
        if ui.button("Write").on_hover_text("Save all six loops and their settings here").clicked() {
            l.action(Action::MemoryWrite);
        }
        if ui.button("Reload").clicked() {
            let m = l.memory;
            l.memory_request = Some(MemoryRequest::Load(m));
        }
        ui.separator();
        let any = l.tracks.iter().any(|t| matches!(t.state, TState::Playing | TState::Overdubbing | TState::Recording));
        if toggle(ui, any, if any { "ALL STOP" } else { "ALL START" }, PLAY).clicked() {
            l.action(Action::AllStartStop);
        }
        if ui.button("Undo/redo last").clicked() {
            l.action(Action::UndoRedoLast);
        }
        if ui.button(RichText::new("Clear all").color(REC)).on_hover_text("Double-click to clear every track").double_clicked() {
            l.action(Action::ClearAll);
        }
        ui.separator();
        ui.label(RichText::new("IN").color(DIM));
        meter(ui, st.in_peak, 70.0);
        ui.label(RichText::new("OUT").color(DIM));
        meter(ui, st.out_peak, 70.0);
        ui.add(egui::Slider::new(&mut l.cfg.master, 0.0..=1.5).show_value(false)).on_hover_text("Output level");
    });
}

// ---------------------------------------------------------------- tracks

fn tracks(ui: &mut egui::Ui, sh: &Arc<Shared>, st: &mut Ui) {
    let w = (ui.available_width() - 5.0 * 8.0) / N_TRACKS as f32;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for t in 0..N_TRACKS {
            ui.allocate_ui(Vec2::new(w, ui.available_height()), |ui| {
                ui.set_width(w);
                egui::Frame::new().fill(CARD).corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(w - 16.0);
                        track(ui, sh, st, t, w - 16.0);
                    });
                });
            });
        }
    });
}

fn track(ui: &mut egui::Ui, sh: &Arc<Shared>, st: &mut Ui, t: usize, w: f32) {
    let mut l = sh.looper.lock();
    let v = l.views()[t];
    let tempo = l.tempo;
    let mut action = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("TRACK {}", t + 1)).strong().color(GOLD));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(state_text(&v)).strong().color(state_color(v.state, v.resume)));
        });
    });
    // the big button with the loop's position around it
    let size = (w * 0.5).min(96.0);
    ui.vertical_centered(|ui| {
        let (r, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
        let p = ui.painter();
        let c = r.center();
        let rad = size / 2.0 - 4.0;
        let col = state_color(v.state, v.resume);
        let blink = (v.waiting || v.resume) && (now_ms() / 250) % 2 == 0;
        p.circle_stroke(c, rad, Stroke::new(6.0_f32, CELL));
        if v.has_loop || v.state == TState::Recording {
            let n = 64;
            let frac = if v.state == TState::Recording { 1.0 } else { v.phase };
            let pts: Vec<egui::Pos2> = (0..=((n as f32 * frac) as usize))
                .map(|i| {
                    let a = -TAU / 4.0 + TAU * i as f32 / n as f32;
                    c + Vec2::new(a.cos(), a.sin()) * rad
                })
                .collect();
            if pts.len() > 1 {
                p.add(egui::Shape::line(pts, Stroke::new(6.0_f32, col)));
            }
        }
        let fill = if blink { col.gamma_multiply(0.35) } else if v.state == TState::Empty { CELL } else { col.gamma_multiply(0.85) };
        p.circle_filled(c, rad - 9.0, fill);
        let label = match v.state {
            TState::Empty => "REC",
            TState::Armed => "...",
            TState::Recording => if l.cfg.rec_action == RecAction::RecDub { "DUB" } else { "PLAY" },
            TState::Overdubbing => "PLAY",
            TState::Playing => "DUB",
            TState::Stopped => "PLAY",
        };
        p.text(c, egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(17.0),
            if v.state == TState::Empty { Color32::LIGHT_GRAY } else { Color32::BLACK });
        if resp.clicked() {
            action = Some(Action::RecPlay(t));
        }
        resp.on_hover_text("Rec / Dub / Play (MC6: switch press)");
    });
    // length
    let tr = &l.tracks[t];
    let len_text = if tr.has_loop() {
        let secs = tr.len as f64 / l.sample_rate();
        if tr.len_beats > 0.0 {
            let m = tr.len_beats / l.cfg.beats_per_measure.max(1) as f64;
            format!("{:.1} s · {} meas.", secs, if m.fract().abs() < 0.01 { format!("{}", m as i64) } else { format!("{m:.2}") })
        } else {
            format!("{secs:.1} s · free")
        }
    } else {
        "—".into()
    };
    ui.vertical_centered(|ui| ui.label(RichText::new(len_text).small().color(DIM)));
    meter(ui, st.peaks[t], w);
    ui.horizontal(|ui| {
        let stop_text = if v.state == TState::Stopped { "CLEAR" } else { "STOP" };
        if ui.add_sized([w * 0.32, 22.0], egui::Button::new(stop_text)).on_hover_text("Stop; on a stopped track, clear").clicked() {
            action = Some(Action::StopClear(t));
        }
        let ur = if v.can_redo && !v.can_undo { "REDO" } else { "UNDO" };
        if ui.add_enabled(v.can_undo || v.can_redo, egui::Button::new(ur).min_size(Vec2::new(w * 0.3, 22.0))).clicked() {
            action = Some(Action::UndoRedo(t));
        }
        let rev = l.tracks[t].s.reverse;
        if toggle(ui, rev, "REV", GOLD).clicked() {
            action = Some(Action::Reverse(t));
        }
    });
    let s = &mut l.tracks[t].s;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Level").small().color(DIM));
        ui.spacing_mut().slider_width = w - 50.0;
        ui.add(egui::Slider::new(&mut s.level, 0.0..=1.5).show_value(false));
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("Pan").small().color(DIM));
        ui.spacing_mut().slider_width = w - 50.0;
        ui.add(egui::Slider::new(&mut s.pan, -1.0..=1.0).show_value(false));
    });
    ui.horizontal_wrapped(|ui| {
        if toggle(ui, s.sync, "SYNC", GOLD).on_hover_text("Lock this loop to the clock").clicked() {
            s.sync = !s.sync;
        }
        if toggle(ui, s.one_shot, "1-SHOT", GOLD).clicked() {
            s.one_shot = !s.one_shot;
        }
        if toggle(ui, s.input, "INPUT", GOLD).on_hover_text("Record from the input").clicked() {
            s.input = !s.input;
        }
        if toggle(ui, s.dub == DubMode::Replace, "REPLACE", GOLD).on_hover_text("Dub replaces instead of adding").clicked() {
            s.dub = if s.dub == DubMode::Replace { DubMode::Overdub } else { DubMode::Replace };
        }
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("Length").small().color(DIM));
        egui::ComboBox::from_id_salt(("meas", t))
            .width(w - 60.0)
            .selected_text(match s.measures {
                Measures::Auto => "Auto".to_string(),
                Measures::Free => "Free".to_string(),
                Measures::Bars(b) => format!("{b} measures"),
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut s.measures, Measures::Auto, "Auto");
                ui.selectable_value(&mut s.measures, Measures::Free, "Free");
                for b in [1, 2, 4, 8, 16, 32] {
                    ui.selectable_value(&mut s.measures, Measures::Bars(b), format!("{b} measures"));
                }
            });
    });
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt(("start", t))
            .width(w / 2.0 - 8.0)
            .selected_text(match s.start {
                StartMode::Immediate => "Start: now",
                StartMode::FadeIn => "Start: fade",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut s.start, StartMode::Immediate, "Start immediately");
                ui.selectable_value(&mut s.start, StartMode::FadeIn, "Fade in");
            });
        egui::ComboBox::from_id_salt(("stop", t))
            .width(w / 2.0 - 8.0)
            .selected_text(match s.stop {
                StopMode::Immediate => "Stop: now",
                StopMode::FadeOut => "Stop: fade",
                StopMode::LoopEnd => "Stop: loop end",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut s.stop, StopMode::Immediate, "Stop immediately");
                ui.selectable_value(&mut s.stop, StopMode::FadeOut, "Fade out");
                ui.selectable_value(&mut s.stop, StopMode::LoopEnd, "At the loop's end");
            });
    });
    ui.add_space(2.0);
    ui.separator();
    fx_editor(ui, &mut s.fx, ("tfx", t), w, true);
    let _ = tempo;
    if let Some(a) = action {
        l.action(a);
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn fx_editor(ui: &mut egui::Ui, fx: &mut FxSettings, id: (&str, usize), w: f32, compact: bool) {
    ui.horizontal(|ui| {
        if toggle(ui, fx.on, "FX", FXC).clicked() {
            fx.on = !fx.on;
        }
        egui::ComboBox::from_id_salt(id)
            .width(if compact { w - 50.0 } else { 180.0 })
            .selected_text(fx.kind.name())
            .show_ui(ui, |ui| {
                for k in FxKind::ALL {
                    ui.selectable_value(&mut fx.kind, k, k.name());
                }
            });
    });
    let (ka, kb) = fx.kind.knobs();
    let sw = if compact { w - 80.0 } else { 220.0 };
    for (label, val) in [(ka, &mut fx.a), (kb, &mut fx.b), ("Mix", &mut fx.mix)] {
        ui.horizontal(|ui| {
            ui.add_sized([if compact { 70.0 } else { 110.0 }, 16.0], egui::Label::new(RichText::new(label).small().color(DIM)).truncate());
            ui.spacing_mut().slider_width = sw;
            ui.add(egui::Slider::new(val, 0.0..=1.0).show_value(!compact));
        });
    }
}

// ---------------------------------------------------------------- tabs

fn tabs(ui: &mut egui::Ui, sh: &Arc<Shared>, st: &mut Ui) {
    ui.horizontal(|ui| {
        for (t, name) in [(Tab::Rhythm, "Rhythm guide"), (Tab::InputFx, "Input FX"), (Tab::Controller, "MC6 Pro & MIDI"), (Tab::Clock, "Clock & sync")] {
            if toggle(ui, st.tab == t, name, GOLD).clicked() {
                st.tab = t;
            }
        }
    });
    ui.separator();
    egui::ScrollArea::vertical().show(ui, |ui| match st.tab {
        Tab::Rhythm => rhythm_tab(ui, sh),
        Tab::InputFx => {
            let mut l = sh.looper.lock();
            ui.label("Effects on what you play, before it's recorded (and on what you hear).");
            ui.add_space(4.0);
            fx_editor(ui, &mut l.cfg.input_fx, ("ifx", 0), 400.0, false);
        }
        Tab::Controller => controller_tab(ui, sh, st),
        Tab::Clock => clock_tab(ui, sh),
    });
}

fn rhythm_tab(ui: &mut egui::Ui, sh: &Arc<Shared>) {
    let mut request: Option<RhythmSettings> = None;
    {
        let mut l = sh.looper.lock();
        ui.horizontal(|ui| {
            let on = l.rhythm.playing;
            if toggle(ui, on, if on { "STOP RHYTHM" } else { "PLAY RHYTHM" }, PLAY).clicked() {
                l.action(Action::Rhythm);
            }
            if toggle(ui, l.cfg.count_in, "COUNT-IN", GOLD)
                .on_hover_text("Count in one measure before the first recording")
                .clicked()
            {
                l.cfg.count_in = !l.cfg.count_in;
            }
            ui.label("Level");
            ui.add(egui::Slider::new(&mut l.rhythm.s.level, 0.0..=1.2).show_value(false));
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Beat");
            let names = l.rhythm.names.clone();
            let cur = l.rhythm.s.pattern.min(names.len().saturating_sub(1));
            egui::ComboBox::from_id_salt("beat")
                .width(200.0)
                .selected_text(names.get(cur).cloned().unwrap_or_default())
                .show_ui(ui, |ui| {
                    for (i, n) in names.iter().enumerate() {
                        if ui.selectable_label(i == cur, n).clicked() {
                            l.rhythm.select(i);
                        }
                    }
                });
            ui.label("Kit");
            let kit = l.rhythm.s.kit.clone();
            egui::ComboBox::from_id_salt("kit").width(180.0).selected_text(&kit).show_ui(ui, |ui| {
                for k in rhythm::kit_names() {
                    if ui.selectable_label(k == kit, &k).clicked() {
                        let mut s = l.rhythm.s.clone();
                        s.kit = k;
                        request = Some(s);
                    }
                }
            });
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let proj = l.rhythm.s.project.clone();
            if proj.is_empty() {
                ui.label(RichText::new("Using the built-in guide beats.").color(DIM));
            } else {
                ui.label(format!("BeatPad project: {}", std::path::Path::new(&proj).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or(proj.clone())));
                if ui.button("Use built-in beats").clicked() {
                    let mut s = l.rhythm.s.clone();
                    s.project.clear();
                    s.pattern = 1;
                    request = Some(s);
                }
            }
            if ui.button("Open BeatPad project…").on_hover_text("Play the patterns from a project saved in BeatPad").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("BeatPad project", &["json", "beatpad"]).pick_file() {
                    let mut s = l.rhythm.s.clone();
                    s.project = p.to_string_lossy().into();
                    s.kit.clear();
                    s.pattern = 0;
                    request = Some(s);
                }
            }
        });
        ui.add_space(6.0);
        ui.label(RichText::new(
            "The rhythm plays BeatPad's drum engine and kits (kits you save in BeatPad show up here). \
             It follows the looper's clock, so it stays locked to your loops, Bitwig, or the MIDI clock.",
        ).small().color(DIM));
    }
    if let Some(r) = request {
        *sh.rhythm_request.lock() = Some(r);
    }
}

fn controller_tab(ui: &mut egui::Ui, sh: &Arc<Shared>, st: &mut Ui) {
    let midi = &sh.midi;
    let status = midi.status.lock().clone();
    let standalone = crate::STANDALONE.load(Ordering::Relaxed);
    ui.columns(2, |cols| {
        let ui = &mut cols[0];
        if let Some(e) = &status.error {
            ui.colored_label(REC, e);
        }
        match &status.controller {
            Some(n) => ui.colored_label(PLAY, format!("Connected: {n}")),
            None => ui.colored_label(DIM, "No MC6 Pro found (plug it in over USB)"),
        };
        if let Some(m) = &status.last_message {
            ui.label(RichText::new(format!("Last message: {m}")).small().color(DIM));
        }
        let mut s = midi.settings.lock();
        let before = s.clone();
        ui.horizontal(|ui| {
            ui.label("Device name contains");
            ui.add(egui::TextEdit::singleline(&mut s.controller).desired_width(90.0));
            ui.label("Channel");
            ui.add(egui::DragValue::new(&mut s.channel).range(1..=16));
        });
        if !standalone {
            ui.checkbox(&mut s.direct, "Connect to the MC6 Pro directly")
                .on_hover_text("Off: take the footswitch MIDI from the DAW track instead");
        }
        ui.horizontal(|ui| {
            ui.label("Switch lights");
            egui::ComboBox::from_id_salt("fb")
                .selected_text(match s.feedback {
                    FeedbackMode::ProColors => "Colours (MC6 Pro)",
                    FeedbackMode::Simple => "On/off (MC6 MkII, MC8)",
                    FeedbackMode::Off => "Off",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut s.feedback, FeedbackMode::ProColors, "Colours (MC6 Pro)");
                    ui.selectable_value(&mut s.feedback, FeedbackMode::Simple, "On/off (MC6 MkII, MC8)");
                    ui.selectable_value(&mut s.feedback, FeedbackMode::Off, "Off");
                });
        });
        if *s != before {
            sh.touch();
        }
        drop(s);
        ui.add_space(6.0);
        if !st.confirm_program {
            if ui.button("Write the looper bank to the MC6 Pro…").clicked() {
                st.confirm_program = true;
            }
        } else {
            ui.colored_label(DUB, "This replaces the MC6 Pro's CURRENT bank. Select an empty bank on the MC6 Pro first.");
            ui.horizontal(|ui| {
                if ui.button("Write it").clicked() {
                    midi.program_request.store(true, Ordering::Relaxed);
                    st.confirm_program = false;
                }
                if ui.button("Cancel").clicked() {
                    st.confirm_program = false;
                }
            });
        }
        if let Some(p) = &status.program {
            ui.label(p);
        }
        ui.add_space(4.0);
        ui.label(RichText::new("The bank (switch between pages with E+F / D+E):").small().color(DIM));
        let layout = mc6::bank_layout();
        egui::Grid::new("bank").striped(true).spacing([8.0, 2.0]).show(ui, |ui| {
            for page in 0..4 {
                ui.label(RichText::new(format!("Page {}", page + 1)).small().strong());
                let names: Vec<String> = (0..6).map(|i| {
                    let p = page * 6 + i;
                    format!("{} {}", mc6::switch_letter(p), layout[p].short)
                }).collect();
                ui.label(RichText::new(format!("{} — {}", PAGE_NAMES[page], names.join(" · "))).small());
                ui.end_row();
            }
        });
        ui.label(RichText::new("Hold a TRK switch to undo/redo; hold a STOP switch to clear.").small().color(DIM));

        let ui = &mut cols[1];
        ui.horizontal(|ui| {
            ui.label(RichText::new("MIDI map").strong());
            if ui.button("Reset to MC6 Pro bank").clicked() {
                let ch = midi.settings.lock().channel;
                *midi.mapping.lock() = mc6::Mapping::default_for(ch);
                sh.touch();
            }
        });
        let learning = *midi.learn.lock();
        if let Some(a) = learning {
            ui.colored_label(DUB, format!("Press a switch to use for “{}”…", a.label()));
        }
        let map = midi.mapping.lock().clone();
        egui::Grid::new("map").striped(true).spacing([10.0, 2.0]).show(ui, |ui| {
            for a in Action::all() {
                ui.label(RichText::new(a.label()).small());
                let b = map.binding(a);
                ui.label(RichText::new(match b {
                    Some(b) => format!("{} {} · ch {}", if b.note { "Note" } else { "CC" }, b.cc, if b.channel == 0 { "any".into() } else { b.channel.to_string() }),
                    None => "—".into(),
                }).small().color(DIM));
                let on = learning == Some(a);
                if toggle(ui, on, "Learn", DUB).clicked() {
                    *midi.learn.lock() = if on { None } else { Some(a) };
                }
                ui.end_row();
            }
        });
    });
}

fn clock_tab(ui: &mut egui::Ui, sh: &Arc<Shared>) {
    let status = sh.midi.status.lock().clone();
    let mut follow_beatpad = false;
    let mut lead_beatpad = false;
    let mut l = sh.looper.lock();
    ui.columns(2, |cols| {
        let ui = &mut cols[0];
        ui.label(RichText::new("Sync").strong());
        ui.checkbox(&mut l.cfg.tempo_from_first_loop, "First loop sets the tempo (internal clock)");
        ui.checkbox(&mut l.cfg.follow_transport, "Stop loops when Bitwig or the MIDI clock stops, restart on start");
        ui.checkbox(&mut l.cfg.send_clock, "Send MIDI clock (for BeatPad and other gear)");
        ui.horizontal(|ui| {
            ui.label("Fade length");
            ui.add(egui::DragValue::new(&mut l.cfg.fade_beats).range(0.5..=32.0).speed(0.25).suffix(" beats"));
        });
        ui.horizontal(|ui| {
            ui.label("Auto rec level");
            ui.add(egui::Slider::new(&mut l.cfg.auto_rec_threshold, 0.005..=0.5).logarithmic(true));
        });
        drop(l);

        let ui = &mut cols[1];
        let mut s = sh.midi.settings.lock();
        let before = s.clone();
        ui.label(RichText::new("MIDI clock ports").strong());
        ui.horizontal(|ui| {
            ui.label("Follow clock from");
            egui::ComboBox::from_id_salt("cin")
                .width(260.0)
                .selected_text(if s.clock_in.is_empty() { "(none)".to_string() } else { s.clock_in.clone() })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut s.clock_in, String::new(), "(none)");
                    for p in &status.ports_in {
                        ui.selectable_value(&mut s.clock_in, p.clone(), p);
                    }
                });
        });
        if status.clock_in_active {
            ui.label(RichText::new("Receiving MIDI clock. Pick “MIDI clock” as the clock to follow it.").small().color(PLAY));
        }
        ui.label("Send clock to:");
        for p in &status.ports_out {
            let mut on = s.clock_out.contains(p);
            if ui.checkbox(&mut on, p).changed() {
                if on {
                    s.clock_out.push(p.clone());
                } else {
                    s.clock_out.retain(|x| x != p);
                }
            }
        }
        if status.ports_out.is_empty() {
            ui.label(RichText::new("No MIDI ports found.").color(DIM));
        }
        ui.add_space(4.0);
        ui.label(RichText::new("BeatPad").strong());
        let bp_out = status.ports_in.iter().find(|p| p.starts_with("BeatPad:") && p.ends_with("clock out")).cloned();
        let bp_in = status.ports_out.iter().find(|p| p.starts_with("BeatPad:") && p.ends_with("clock in")).cloned();
        ui.horizontal(|ui| {
            if ui.add_enabled(bp_out.is_some(), egui::Button::new("Follow BeatPad"))
                .on_hover_text("Loops follow BeatPad's tempo and play/stop")
                .clicked()
            {
                s.clock_in = bp_out.clone().unwrap_or_default();
                follow_beatpad = true;
            }
            if ui.add_enabled(bp_in.is_some(), egui::Button::new("BeatPad follows the looper"))
                .on_hover_text("Turn on Settings → Follow MIDI clock in BeatPad too")
                .clicked()
            {
                if let Some(p) = &bp_in {
                    if !s.clock_out.contains(p) {
                        s.clock_out.push(p.clone());
                    }
                }
                lead_beatpad = true;
            }
        });
        if bp_out.is_none() && bp_in.is_none() {
            ui.label(RichText::new("Start the BeatPad app to sync with it (in Bitwig, both follow Bitwig already).").small().color(DIM));
        }
        if *s != before {
            sh.touch();
        }
    });
    if follow_beatpad || lead_beatpad {
        let mut l = sh.looper.lock();
        if follow_beatpad {
            l.cfg.clock = ClockSource::MidiClock;
        }
        if lead_beatpad {
            l.cfg.send_clock = true;
            if l.cfg.clock == ClockSource::MidiClock {
                l.cfg.clock = ClockSource::Internal;
            }
        }
    }
}

fn status_bar(ui: &mut egui::Ui, sh: &Arc<Shared>) {
    let msg = sh.status.lock().clone();
    let text = match msg {
        Some((m, t)) if t.elapsed().as_secs() < 6 => m,
        _ => "Click a track's circle to record · MC6 Pro: press = rec/dub/play, hold = undo · page 2: stop (hold = clear)".into(),
    };
    ui.label(RichText::new(text).small().color(DIM));
}
