//! The window: six tracks across the middle, global settings on top, and
//! tabs below for the rhythm guide, input FX, the MC6 Pro, and clock/sync.

use crate::fx::{FxKind, FxSettings};
use crate::looper::*;
use crate::edit::{self, Edit};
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
pub const HEIGHT: u32 = 1010;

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
    Jam,
    Help,
}

/// A track's waveform, cached until the audio changes.
#[derive(Default)]
struct Wave {
    version: u32,
    len: usize,
    peaks: Vec<(f32, f32)>,
    at: Option<std::time::Instant>,
}

#[derive(Default)]
struct Ui {
    tab: Tab,
    waves: [Wave; N_TRACKS],
    /// Selected part of each loop (fractions 0..1).
    sel: [Option<(f32, f32)>; N_TRACKS],
    drag_from: Option<(usize, f32)>,
    peaks: [f32; N_TRACKS],
    in_peak: f32,
    out_peak: f32,
    confirm_program: bool,
    controllers_msg: Option<String>,
    tempo_edit: Option<f64>,
    wildo: Option<egui::TextureHandle>,
    tutor: crate::tutor::Tutor,
}

/// For Help › Ask the Tutor (standalone only): the manual and a map of the window.
const TUTOR_MANUAL: &str = include_str!("../README.md");
const TUTOR_MAP: &str = "- Top bar: transport, tempo and the main controls\n- Six loop tracks with waveforms (REC, PLAY, STOP, UNDO, volume, FX)\n- Tabs along the bottom: Rhythm guide, Input FX, MIDI controllers, Clock & sync, Jam, Help\n- Status bar at the very bottom";

pub fn create(sh: Arc<Shared>, state: Arc<EguiState>) -> Option<Box<dyn Editor>> {
    create_egui_editor(
        state,
        Ui::default(),
        |ctx, _| style(ctx),
        move |ctx, _setter, st| {
            crate::tutor::window(ctx, &mut st.tutor, "Ouroboros", TUTOR_MAP, TUTOR_MANUAL, GOLD);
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
            egui::TopBottomPanel::top("waves").frame(frame(BG)).show(ctx, |ui| waves(ui, &sh, st));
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
        if toggle(ui, l.cfg.monitor_input, "MONITOR", PLAY).on_hover_text("Hear your inputs through the looper").clicked() {
            l.cfg.monitor_input = !l.cfg.monitor_input;
        }
        egui::ComboBox::from_id_salt("inmode")
            .width(110.0)
            .selected_text(match l.cfg.input_mode {
                InputMode::Stereo => "In: stereo",
                InputMode::Left => "In: input 1",
                InputMode::Right => "In: input 2",
                InputMode::Mix => "In: 1+2 mono",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut l.cfg.input_mode, InputMode::Stereo, "Stereo (inputs 1 and 2)");
                ui.selectable_value(&mut l.cfg.input_mode, InputMode::Left, "Mono: input 1 (guitar, mic)");
                ui.selectable_value(&mut l.cfg.input_mode, InputMode::Right, "Mono: input 2");
                ui.selectable_value(&mut l.cfg.input_mode, InputMode::Mix, "Mono: inputs 1 and 2 mixed");
            })
            .response
            .on_hover_text("How the two input channels are recorded");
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
        resp.on_hover_text("Rec / Dub / Play (or use any MIDI controller)");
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
    let app = crate::STANDALONE.load(Ordering::Relaxed);
    ui.horizontal(|ui| {
        // the app also has an input for each track; a DAW gives the plugin just one
        if app {
            track_input(ui, sh, s, t, w / 2.0 - 8.0);
        } else {
            ui.label(RichText::new("Length").small().color(DIM));
        }
        let name = if app { "Len: " } else { "" };
        egui::ComboBox::from_id_salt(("meas", t))
            .width(if app { w / 2.0 - 8.0 } else { w - 60.0 })
            .selected_text(match s.measures {
                Measures::Auto => format!("{name}Auto"),
                Measures::Free => format!("{name}Free"),
                Measures::Bars(b) if app => format!("{name}{b}"),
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

/// Which of the interface's inputs a track records.
fn track_input(ui: &mut egui::Ui, sh: &Shared, s: &mut TrackSettings, t: usize, w: f32) {
    let text = match s.source {
        None => "In: main".to_string(),
        Some(i) => format!("In: {}", i.label()),
    };
    egui::ComboBox::from_id_salt(("source", t))
        .width(w)
        .height(420.0)
        .selected_text(text)
        .show_ui(ui, |ui| {
            ui.set_min_width(230.0);
            ui.selectable_value(&mut s.source, None, "The main input");
            let mut choices = sh.inputs.choices();
            // kept while the interface is unplugged
            if let Some(i) = s.source.filter(|i| !choices.contains(i)) {
                choices.push(i);
            }
            for c in choices {
                // a light on the ones with something playing
                let on = c.inputs().any(|i| sh.inputs.peak(i) > 0.01);
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.5, if on { PLAY } else { Color32::from_gray(60) });
                    ui.selectable_value(&mut s.source, Some(c), sh.inputs.describe(c));
                });
            }
        })
        .response
        .on_hover_text("What this track records: the main input, or an input of your audio interface for itself");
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
        for (t, name) in [(Tab::Rhythm, "Rhythm guide"), (Tab::InputFx, "Input FX"), (Tab::Controller, "MIDI controllers"), (Tab::Clock, "Clock & sync"), (Tab::Jam, "Jam"), (Tab::Help, "Help")] {
            if toggle(ui, st.tab == t, name, GOLD).clicked() {
                st.tab = t;
            }
        }
        // in the app on Windows, with an ASIO driver installed
        ouroboros_asio::menu::audio(ui);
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
        Tab::Jam => jam_tab(ui, sh),
        Tab::Help => help_tab(ui, st),
    });
}

fn jam_tab(ui: &mut egui::Ui, sh: &Arc<Shared>) {
    let mut j = sh.jam.lock();
    let status = j.client.as_ref().map(|c| c.status.lock().clone());
    let block = j.client.as_ref().map(|c| c.stats.block.load(std::sync::atomic::Ordering::Relaxed)).unwrap_or(0);
    let hosting = j.hosted.as_ref().map(|h| h.port);
    let in_session = status.as_ref().map(|s| s.connected || s.connecting).unwrap_or(false);
    let (mut start, mut stop) = (None, false);
    let before = (j.settings.send, j.settings.listen);
    ui.columns(2, |cols| {
        let ui = &mut cols[0];
        ui.label(RichText::new("Play live with other people").strong());
        ui.label(
            RichText::new("Everyone hears everyone else as they play. Best with players within about 500–1,000 miles, on wired Ethernet.")
                .small()
                .color(DIM),
        );
        ui.add_space(4.0);
        egui::Grid::new("jam-form").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            ui.label("Your name");
            ui.add_enabled(!in_session, egui::TextEdit::singleline(&mut j.settings.name).desired_width(220.0));
            ui.end_row();
            ui.label("Session code");
            ui.add_enabled(!in_session, egui::TextEdit::singleline(&mut j.settings.code).desired_width(220.0).hint_text("optional"));
            ui.end_row();
            ui.label("Server");
            ui.add_enabled(
                !in_session,
                egui::TextEdit::singleline(&mut j.settings.server).desired_width(220.0).hint_text("jam.example.net or 192.168.1.20"),
            );
            ui.end_row();
            ui.label("Host port");
            ui.add_enabled(!in_session, egui::DragValue::new(&mut j.settings.host_port).range(1024..=65535));
            ui.end_row();
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if in_session {
                if ui.button(if hosting.is_some() { "End session" } else { "Leave" }).clicked() {
                    stop = true;
                }
            } else {
                if ui.add_enabled(!j.settings.server.trim().is_empty(), egui::Button::new("Join")).clicked() {
                    start = Some(false);
                }
                if ui.button("Host a session here").clicked() {
                    start = Some(true);
                }
            }
        });

        let ui = &mut cols[1];
        ui.horizontal(|ui| {
            ui.label("Send");
            ui.add(egui::Slider::new(&mut j.settings.send, 0.0..=1.5))
                .on_hover_text("How loud you are to the others. You send your input and your loops.");
            ui.add_space(8.0);
            ui.label("Others");
            ui.add(egui::Slider::new(&mut j.settings.listen, 0.0..=2.0)).on_hover_text("How loud the others are to you");
        });
        ui.add_space(4.0);
        ui.label(RichText::new("Session").strong());
        if let Some(port) = hosting {
            ui.label(format!("Hosting on UDP port {port}. Others join with this computer's address."));
        }
        match &status {
            None => {
                ui.label(RichText::new("Not in a session.").color(DIM));
            }
            Some(s) if s.connecting => {
                ui.label("Connecting…");
            }
            Some(s) if s.connected && s.players.len() <= 1 => {
                ui.label(format!("In the session. Waiting for others to join… (round trip to the server {:.0} ms)", s.rtt_ms));
            }
            Some(s) if s.connected => {
                let delay = s.delay_ms(block);
                let col = if delay < 30.0 { PLAY } else if delay < 50.0 { DUB } else { REC };
                ui.label(RichText::new(format!("You hear the others about {delay:.0} ms late")).color(col));
                ui.label(
                    RichText::new(format!(
                        "Round trip to the server {:.0} ms · buffer {:.0} ms · lost {} · gaps {}",
                        s.rtt_ms, s.buffer_ms, s.lost, s.underruns
                    ))
                    .small()
                    .color(DIM),
                );
                if delay >= 50.0 {
                    ui.label(RichText::new("That's too late to play tightly together. Wired connections help.").small().color(DIM));
                }
                ui.add_space(4.0);
                egui::Grid::new("jam-players").num_columns(2).spacing([16.0, 2.0]).show(ui, |ui| {
                    for p in &s.players {
                        let me = p.id == s.my_id;
                        ui.label(if me { RichText::new(format!("{} (you)", p.name)).strong() } else { RichText::new(&p.name) });
                        ui.label(RichText::new(format!("{} ms to server", p.rtt_ms)).small().color(DIM));
                        ui.end_row();
                    }
                });
            }
            Some(_) => {}
        }
        if let Some(e) = status.as_ref().and_then(|s| s.error.clone()) {
            ui.label(RichText::new(e).color(REC));
        }
        let log = j.log.lock();
        if hosting.is_some() && !log.is_empty() {
            ui.add_space(4.0);
            for line in log.iter().rev().take(5) {
                ui.label(RichText::new(line).small().color(DIM));
            }
        }
    });
    if (j.settings.send, j.settings.listen) != before {
        sh.jam_levels(j.settings.send, j.settings.listen);
    }
    drop(j);
    if let Some(host) = start {
        sh.jam_start(host);
    }
    if stop {
        sh.jam_stop();
    }
}

fn help_tab(ui: &mut egui::Ui, st: &mut Ui) {
    ui.add_space(6.0);
    let guide = ("Setup guide and MIDI controllers", "https://github.com/anotherwildo/ouroboros#readme");
    crate::tutor::help_button(ui, &mut st.tutor, crate::STANDALONE.load(Ordering::Relaxed), GOLD);
    ui.add_space(4.0);
    crate::support::panel(ui, &mut st.wildo, "Ouroboros", GOLD, 128.0, guide);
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
        if let Some(m) = &status.last_message {
            ui.label(RichText::new(format!("Last MIDI message: {m}")).small().color(DIM));
        }
        let mut s = midi.settings.lock();
        let before = s.clone();
        ui.label(RichText::new("MIDI controllers").strong());
        ui.label(RichText::new("Tick each device to play the looper from. Then use Learn on the right.").small().color(DIM));
        let mc6_name = status.controller.clone().unwrap_or_default();
        for p in status.ports_in.iter().filter(|p| !p.starts_with("BeatPad") && !p.ends_with("clock out")) {
            let mut on = s.controllers.contains(p);
            let is_mc6 = !mc6_name.is_empty() && p.starts_with(&mc6_name);
            ui.horizontal(|ui| {
                if is_mc6 {
                    ui.add_enabled(false, egui::Checkbox::new(&mut true, p.as_str())).on_disabled_hover_text("The MC6 Pro is connected on its own");
                    ui.label(RichText::new("MC6 Pro").small().color(PLAY));
                } else if ui.checkbox(&mut on, p.as_str()).changed() {
                    if on {
                        s.controllers.push(p.clone());
                    } else {
                        s.controllers.retain(|x| x != p);
                    }
                }
                if status.others.contains(p) {
                    ui.label(RichText::new("connected").small().color(PLAY));
                } else if status.busy.contains(p) {
                    ui.label(RichText::new("in use by another program").small().color(DUB))
                        .on_hover_text("Close the other program that uses it, or the other copy of Ouroboros");
                }
            });
        }
        if status.ports_in.is_empty() {
            ui.label(RichText::new("No MIDI devices found. Plug one in and it shows up here.").color(DIM));
        }
        if !standalone {
            ui.checkbox(&mut s.direct, "Connect to controllers directly")
                .on_hover_text("Off: take controller MIDI from the DAW track instead (route it to this track)");
        }
        ui.horizontal(|ui| {
            ui.checkbox(&mut s.lights, "Light their buttons").on_hover_text("Sends each mapped button a value for its track's state");
            if s.lights {
                let led = &mut s.led;
                for (label, v) in [("off", &mut led.off), ("rec", &mut led.rec), ("dub", &mut led.dub), ("play", &mut led.play), ("stop", &mut led.stopped)] {
                    ui.label(RichText::new(label).small().color(DIM));
                    ui.add(egui::DragValue::new(v).range(0..=127));
                }
            }
        });
        ui.separator();
        ui.label(RichText::new("Morningstar pedals (MC6 Pro)").strong());
        match &status.controller {
            Some(n) => ui.colored_label(PLAY, format!("Connected: {n}")),
            None => ui.colored_label(DIM, "Only for this pedal. Not connected."),
        };
        ui.horizontal(|ui| {
            ui.label("Device name contains");
            ui.add(egui::TextEdit::singleline(&mut s.controller).desired_width(90.0));
            ui.label("Channel");
            ui.add(egui::DragValue::new(&mut s.channel).range(1..=16));
        });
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
        {
            if ui.button("Customise the bank in Ouroboros Controllers…")
                .on_hover_text("Name every switch, pick its colours and messages, or set the MC6 Pro up for Bitwig. Close Ouroboros before writing to the pedal from there.")
                .clicked()
            {
                st.controllers_msg = open_controllers().err();
            }
            if let Some(m) = &st.controllers_msg {
                ui.colored_label(DUB, m);
            }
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
            if ui.button("Import map…").on_hover_text("Load a MIDI map file, e.g. one made by Ouroboros Controllers").clicked() {
                import_map(sh, &status.ports_in);
            }
            if ui.button("Export map…").on_hover_text("Save this MIDI map to a file").clicked() {
                export_map(sh);
            }
        });
        ui.horizontal(|ui| {
            if ui.button("Find a map…").on_hover_text("Opens the controller map library on williammaitland.net. Download a map there, then import it.").clicked() {
                let s = midi.settings.lock();
                crate::platform::open(library_url(&s.controllers));
            }
            if ui.button("Share your map…").on_hover_text("Export your map first, then upload it on the page this opens").clicked() {
                crate::platform::open(format!("{MAP_LIBRARY}#share"));
            }
        });
        let learning = *midi.learn.lock();
        if let Some(a) = learning {
            ui.colored_label(DUB, format!("Press a button, pad or switch, or move a knob or pedal, for “{}”…", a.label()));
        }
        ui.label(RichText::new("Any controller works: CCs, notes and program changes. Tick “toggle” for latching switches that send on/off on alternate presses.").small().color(DIM));
        let map = midi.mapping.lock().clone();
        let mut change: Option<(Action, Option<bool>)> = None;
        egui::Grid::new("map").striped(true).spacing([8.0, 2.0]).show(ui, |ui| {
            for a in Action::all() {
                ui.label(RichText::new(a.label()).small());
                let b = map.binding(a);
                ui.label(RichText::new(b.map(|b| b.describe()).unwrap_or_else(|| "—".into())).small().color(DIM));
                let on = learning == Some(a);
                if toggle(ui, on, "Learn", DUB).clicked() {
                    *midi.learn.lock() = if on { None } else { Some(a) };
                }
                if let Some(b) = b {
                    if !a.is_continuous() {
                        let mut t = b.toggle;
                        if ui.checkbox(&mut t, RichText::new("toggle").small()).changed() {
                            change = Some((a, Some(t)));
                        }
                    } else {
                        ui.label("");
                    }
                    if ui.small_button("x").on_hover_text("Remove").clicked() {
                        change = Some((a, None));
                    }
                }
                ui.end_row();
            }
        });
        if let Some((a, c)) = change {
            let mut m = midi.mapping.lock();
            match c {
                Some(t) => m.set_toggle(a, t),
                None => m.unbind(a),
            }
            sh.touch();
        }
    });
}

fn import_map(sh: &Arc<Shared>, ports: &[String]) {
    let Some(path) = rfd::FileDialog::new().add_filter("Ouroboros MIDI map", &["json"]).pick_file() else { return };
    let file = match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| mc6::MapFile::parse(&t)) {
        Ok(f) => f,
        Err(e) => return sh.say(format!("Couldn't import the map: {e}")),
    };
    sh.midi.mapping.lock().merge(&file.bindings, file.replace);
    // tick the devices the map is for
    let mut ticked = vec![];
    {
        let mut s = sh.midi.settings.lock();
        let squash = |x: &str| x.to_lowercase().replace(' ', "");
        for hint in file.controllers.iter().map(|h| squash(h)).filter(|h| !h.is_empty()) {
            for p in ports.iter().filter(|p| squash(p).contains(&hint) && !p.starts_with("BeatPad")) {
                if !s.controllers.contains(p) {
                    s.controllers.push(p.clone());
                    ticked.push(p.clone());
                }
            }
        }
    }
    sh.touch();
    let name = if file.name.is_empty() { "map".to_string() } else { format!("“{}”", file.name) };
    let mut msg = format!("Imported {name}: {} controls.", file.bindings.len());
    if !ticked.is_empty() {
        msg += &format!(" Now listening to {}.", ticked.join(", "));
    } else if !file.controllers.is_empty() {
        msg += " Tick the controllers under MIDI controllers once they're plugged in.";
    }
    sh.say(msg);
}

/// Where people share their controller maps.
const MAP_LIBRARY: &str = "https://williammaitland.net/controller-maps";

/// A MIDI port's device: "nanoKONTROL2" from ALSA's "nanoKONTROL2:nanoKONTROL2 _ CTRL 20:0".
/// Ports on macOS and Windows are named after the device already.
fn device_name(port: &str) -> &str {
    port.split(':').next().unwrap_or(port).trim()
}

/// The library, searching for the controller if just one is ticked.
fn library_url(ticked: &[String]) -> String {
    let mut devices: Vec<&str> = ticked.iter().map(|p| device_name(p)).filter(|d| !d.is_empty()).collect();
    devices.dedup();
    let [device] = devices[..] else { return MAP_LIBRARY.into() };
    let q: String = device.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("{MAP_LIBRARY}?controller={q}")
}

fn export_map(sh: &Arc<Shared>) {
    let Some(path) = rfd::FileDialog::new().set_file_name("ouroboros-midi-map.json").add_filter("Ouroboros MIDI map", &["json"]).save_file() else { return };
    let mut controllers: Vec<String> = sh.midi.settings.lock().controllers.iter().map(|p| device_name(p).to_string()).filter(|d| !d.is_empty()).collect();
    controllers.dedup();
    let file = mc6::MapFile {
        format: mc6::MAP_FORMAT.into(),
        version: 1,
        name: "Ouroboros MIDI map".into(),
        made_by: format!("Ouroboros {}", env!("CARGO_PKG_VERSION")),
        // so importing it ticks the same controllers
        controllers,
        replace: true,
        bindings: sh.midi.mapping.lock().bindings.clone(),
    };
    match serde_json::to_string_pretty(&file).map_err(|e| e.to_string()).and_then(|t| std::fs::write(&path, t).map_err(|e| e.to_string())) {
        Ok(()) => sh.say(format!("Saved the MIDI map to {}", path.display())),
        Err(e) => sh.say(format!("Couldn't save the map: {e}")),
    }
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
        let bp_out = status.ports_in.iter().find(|p| p.starts_with("BeatPad") && p.ends_with("clock out")).cloned();
        let bp_in = status.ports_out.iter().find(|p| p.starts_with("BeatPad") && p.ends_with("clock in")).cloned();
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

// ---------------------------------------------------------------- waveforms

fn waves(ui: &mut egui::Ui, sh: &Arc<Shared>, st: &mut Ui) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("LOOPS").color(DIM));
        let (recording, secs) = {
            let l = sh.looper.lock();
            (l.recorder.is_some(), l.recorder.as_ref().map(|r| r.seconds()).unwrap_or(0.0))
        };
        let rec_text = if recording { format!("STOP RECORDING  {}:{:02}", secs as u64 / 60, secs as u64 % 60) } else { "RECORD PERFORMANCE".into() };
        if toggle(ui, recording, &rec_text, REC).on_hover_text("Record everything you hear (input, loops, effects, rhythm) to a WAV file").clicked() {
            toggle_recording(sh);
        }
        if ui.button("Export all…").on_hover_text("Save each loop as its own WAV file").clicked() {
            export_all(sh);
        }
        if ui.button("Export mixdown…").on_hover_text("All loops mixed to one WAV (levels and pans, no effects)").clicked() {
            export_mixdown(sh);
        }
        if ui.button("Open folder").on_hover_text("Where recordings and exports go").clicked() {
            let d = edit::default_dir();
            let _ = std::fs::create_dir_all(&d);
            crate::platform::open(d);
        }
        ui.label(RichText::new("Drag across a loop to select part of it, then use Edit.").small().color(DIM));
    });
    let w = ui.available_width();
    for t in 0..N_TRACKS {
        ui.horizontal(|ui| wave_row(ui, sh, st, t, w));
    }
}

fn wave_row(ui: &mut egui::Ui, sh: &Arc<Shared>, st: &mut Ui, t: usize, w: f32) {
    let h = 30.0;
    let (v, len, version, sr) = {
        let l = sh.looper.lock();
        let tr = &l.tracks[t];
        (l.views()[t], tr.len, tr.version, l.sample_rate())
    };
    ui.label(RichText::new(format!("{}", t + 1)).strong().color(state_color(v.state, v.resume)));
    let wave_w = w - 205.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(wave_w, h), Sense::click_and_drag());
    // refresh the cached peaks when the audio changed (or while dubbing)
    let wv = &mut st.waves[t];
    let busy = matches!(v.state, TState::Overdubbing);
    let stale = wv.version != version || wv.len != len || (busy && wv.at.map(|a| a.elapsed().as_millis() > 300).unwrap_or(true));
    if stale {
        let l = sh.looper.lock();
        let tr = &l.tracks[t];
        wv.peaks = edit::peaks(|f| tr.sample(f), tr.len, (wave_w as usize).max(1));
        wv.version = version;
        wv.len = len;
        wv.at = Some(std::time::Instant::now());
    }
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(4), CARD);
    let col = if v.state == TState::Empty { DIM } else { state_color(v.state, v.resume) };
    if len > 0 {
        let mid = rect.center().y;
        let n = wv.peaks.len().max(1);
        for (i, (lo, hi)) in wv.peaks.iter().enumerate() {
            let x = rect.left() + i as f32 * rect.width() / n as f32;
            let y0 = mid - hi.clamp(-1.0, 1.0) * h * 0.48;
            let y1 = mid - lo.clamp(-1.0, 1.0) * h * 0.48;
            p.line_segment([egui::pos2(x, y0), egui::pos2(x, y1.max(y0 + 1.0))], Stroke::new(1.0_f32, col.gamma_multiply(0.85)));
        }
        if let Some((a, b)) = st.sel[t] {
            let (a, b) = (a.min(b), a.max(b));
            let r = egui::Rect::from_min_max(egui::pos2(rect.left() + a * rect.width(), rect.top()), egui::pos2(rect.left() + b * rect.width(), rect.bottom()));
            p.rect_filled(r, CornerRadius::ZERO, GOLD.gamma_multiply(0.25));
        }
        if matches!(v.state, TState::Playing | TState::Overdubbing) {
            let x = rect.left() + v.phase * rect.width();
            p.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], Stroke::new(2.0_f32, Color32::WHITE));
        }
        p.text(rect.right_top() + Vec2::new(-4.0, 2.0), egui::Align2::RIGHT_TOP, format!("{:.1} s", len as f64 / sr), egui::FontId::proportional(10.0), DIM);
    } else {
        let msg = if v.state == TState::Recording { "recording…" } else { "empty — record, or import a WAV" };
        p.text(rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(11.0), DIM);
    }
    // selection by dragging
    let frac = |x: f32| ((x - rect.left()) / rect.width()).clamp(0.0, 1.0);
    if resp.drag_started() {
        if let Some(pos) = resp.interact_pointer_pos() {
            st.drag_from = Some((t, frac(pos.x)));
        }
    }
    if resp.dragged() {
        if let (Some((dt, a)), Some(pos)) = (st.drag_from, resp.interact_pointer_pos()) {
            if dt == t {
                st.sel[t] = Some((a, frac(pos.x)));
            }
        }
    }
    if resp.drag_stopped() {
        st.drag_from = None;
        if let Some((a, b)) = st.sel[t] {
            if (a - b).abs() < 0.003 {
                st.sel[t] = None;
            }
        }
    }
    if resp.clicked() {
        st.sel[t] = None;
    }
    let busy = matches!(v.state, TState::Recording | TState::Armed);
    if ui.add_enabled(!busy, egui::Button::new("Import")).on_hover_text("Load a WAV file onto this track").clicked() {
        import(sh, t);
    }
    if ui.add_enabled(len > 0, egui::Button::new("Export")).on_hover_text("Save this loop as a WAV file").clicked() {
        export_track(sh, t);
    }
    let sel = st.sel[t].map(|(a, b)| (((a.min(b)) as f64 * len as f64) as usize, ((a.max(b)) as f64 * len as f64) as usize));
    let mut chosen: Option<Edit> = None;
    ui.add_enabled_ui(len > 0 && !busy, |ui| {
        ui.menu_button("Edit…", |ui| {
            let has = sel.map(|(a, b)| b > a).unwrap_or(false);
            let (a, b) = sel.unwrap_or((0, 0));
            if ui.add_enabled(has, egui::Button::new("Trim to selection")).clicked() {
                chosen = Some(Edit::Trim(a, b));
            }
            if ui.add_enabled(has, egui::Button::new("Silence selection")).clicked() {
                chosen = Some(Edit::Silence(a, b));
            }
            if ui.add_enabled(has, egui::Button::new("Start loop at selection")).clicked() {
                chosen = Some(Edit::Rotate(a));
            }
            ui.separator();
            let fade = if has { b - a } else { len / 10 };
            if ui.button("Fade in").on_hover_text("Over the selection's length, or a tenth of the loop").clicked() {
                chosen = Some(Edit::FadeIn(fade));
            }
            if ui.button("Fade out").clicked() {
                chosen = Some(Edit::FadeOut(fade));
            }
            if ui.button("Normalize").clicked() {
                chosen = Some(Edit::Normalize);
            }
            if ui.button("Louder (+3 dB)").clicked() {
                chosen = Some(Edit::Gain(3.0));
            }
            if ui.button("Quieter (−3 dB)").clicked() {
                chosen = Some(Edit::Gain(-3.0));
            }
            if ui.button("Reverse (for good)").clicked() {
                chosen = Some(Edit::Reverse);
            }
            ui.separator();
            if ui.button("Half length").clicked() {
                chosen = Some(Edit::Halve);
            }
            if ui.button("Double length").clicked() {
                chosen = Some(Edit::Double);
            }
            if chosen.is_some() {
                ui.close_menu();
            }
        });
    });
    if let Some(e) = chosen {
        apply_edit(sh, t, e);
        if matches!(e, Edit::Trim(..) | Edit::Rotate(_) | Edit::Halve | Edit::Double) {
            st.sel[t] = None;
        }
    }
}

fn apply_edit(sh: &Arc<Shared>, t: usize, e: Edit) {
    let (data, len, lb) = {
        let l = sh.looper.lock();
        let tr = &l.tracks[t];
        (tr.export(), tr.len, tr.len_beats)
    };
    let out = edit::apply(data, e);
    let n = out.len() / 2;
    let chunks = Track::build_chunks(&out);
    let lb = lb * e.length_ratio(len);
    sh.looper.lock().replace_audio(t, chunks, n, lb);
}

fn pick_save(name: &str) -> Option<std::path::PathBuf> {
    let d = edit::default_dir();
    let _ = std::fs::create_dir_all(&d);
    rfd::FileDialog::new().set_directory(&d).set_file_name(name).add_filter("WAV audio", &["wav"]).save_file()
}

fn import(sh: &Arc<Shared>, t: usize) {
    let Some(path) = rfd::FileDialog::new().add_filter("WAV audio", &["wav", "wave"]).pick_file() else { return };
    let sr = sh.looper.lock().sample_rate();
    match edit::read_wav(&path, sr) {
        Ok(data) if data.len() >= 4 => {
            let n = data.len() / 2;
            let chunks = Track::build_chunks(&data);
            let mut l = sh.looper.lock();
            let lb = l.beats_for_import(n);
            l.replace_audio(t, chunks, n, lb);
            drop(l);
            sh.say(format!("Imported {} onto track {}", path.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default(), t + 1));
        }
        Ok(_) => sh.say("That file has no audio"),
        Err(e) => sh.say(format!("Couldn't import: {e}")),
    }
}

fn export_track(sh: &Arc<Shared>, t: usize) {
    let Some(path) = pick_save(&format!("Track {}.wav", t + 1)) else { return };
    let (data, sr) = {
        let l = sh.looper.lock();
        (l.tracks[t].export(), l.sample_rate())
    };
    match edit::write_wav(&path, &data, sr) {
        Ok(()) => sh.say(format!("Saved {}", path.display())),
        Err(e) => sh.say(format!("Couldn't save: {e}")),
    }
}

fn export_all(sh: &Arc<Shared>) {
    let d = edit::default_dir();
    let _ = std::fs::create_dir_all(&d);
    let Some(dir) = rfd::FileDialog::new().set_directory(&d).pick_folder() else { return };
    let (loops, sr) = {
        let l = sh.looper.lock();
        (l.tracks.iter().map(|t| if t.has_loop() { t.export() } else { vec![] }).collect::<Vec<_>>(), l.sample_rate())
    };
    let mut n = 0;
    for (i, a) in loops.iter().enumerate().filter(|(_, a)| !a.is_empty()) {
        if let Err(e) = edit::write_wav(&dir.join(format!("Track {}.wav", i + 1)), a, sr) {
            sh.say(format!("Couldn't save: {e}"));
            return;
        }
        n += 1;
    }
    sh.say(format!("Saved {n} loops to {}", dir.display()));
}

fn export_mixdown(sh: &Arc<Shared>) {
    let Some(path) = pick_save(&format!("{}.wav", edit::stamp("Ouroboros mixdown"))) else { return };
    let (tracks, master, sr) = {
        let l = sh.looper.lock();
        let v = l.tracks.iter().map(|t| edit::MixTrack { audio: if t.has_loop() { t.export() } else { vec![] }, level: t.s.level, pan: t.s.pan }).collect::<Vec<_>>();
        (v, l.cfg.master, l.sample_rate())
    };
    let mix = edit::mixdown(&tracks, master);
    match edit::write_wav(&path, &mix, sr) {
        Ok(()) => sh.say(format!("Saved {}", path.display())),
        Err(e) => sh.say(format!("Couldn't save: {e}")),
    }
}

fn toggle_recording(sh: &Arc<Shared>) {
    let mut l = sh.looper.lock();
    if let Some(r) = l.recorder.take() {
        let path = r.path.clone();
        drop(r);
        drop(l);
        sh.say(format!("Recording saved: {}", path.display()));
    } else {
        let path = edit::default_dir().join(format!("{}.wav", edit::stamp("Ouroboros")));
        let sr = l.sample_rate();
        match edit::Recorder::start(path, sr) {
            Ok(r) => l.recorder = Some(r),
            Err(e) => {
                drop(l);
                sh.say(format!("Couldn't start recording: {e}"));
            }
        }
    }
}

fn status_bar(ui: &mut egui::Ui, sh: &Arc<Shared>) {
    let msg = sh.status.lock().clone();
    let text = match msg {
        Some((m, t)) if t.elapsed().as_secs() < 6 => m,
        _ => "Click a track's circle to record · Play it from any MIDI controller: tick it under MIDI controllers, then use Learn".into(),
    };
    ui.label(RichText::new(text).small().color(DIM));
}

/// Start Ouroboros Controllers (installed with Ouroboros on Linux), which edits
/// the MC6 Pro bank and the Akai controllers' presets.
fn open_controllers() -> Result<(), String> {
    use std::process::Command;
    let tries: Vec<Command> = if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.args(["-b", "net.williammaitland.ouroboros-controllers"]);
        vec![c]
    } else if cfg!(windows) {
        let programs = std::env::var_os("ProgramFiles").map(std::path::PathBuf::from).unwrap_or_default();
        vec![Command::new(programs.join("Ouroboros Controllers").join("Ouroboros Controllers.exe"))]
    } else {
        vec![Command::new("ouroboros-controllers"), Command::new("akai-configurator")]
    };
    for mut c in tries {
        // on a Mac, `open` starts either way, and says whether it found the app
        let started = if cfg!(target_os = "macos") { c.status().map(|s| s.success()) } else { c.spawn().map(|_| true) };
        match started {
            Ok(true) => return Ok(()),
            Ok(false) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("Couldn't start Ouroboros Controllers: {e}")),
        }
    }
    Err(if cfg!(target_os = "linux") {
        "Ouroboros Controllers isn't installed. Install the ouroboros-controllers package \
         (it comes with Ouroboros) or get it from github.com/anotherwildo/akai-configurator."
    } else {
        "Ouroboros Controllers isn't installed. Get it from github.com/anotherwildo/akai-configurator."
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_link_searches_for_the_one_controller() {
        let ports = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(library_url(&ports(&["MIDI Mix:MIDI Mix MIDI 1 20:0"])), format!("{MAP_LIBRARY}?controller=MIDI%20Mix"));
        assert_eq!(library_url(&ports(&["nanoKONTROL2"])), format!("{MAP_LIBRARY}?controller=nanoKONTROL2"));
        assert_eq!(library_url(&ports(&["A", "B"])), MAP_LIBRARY);
        assert_eq!(library_url(&[]), MAP_LIBRARY);
    }

    #[test]
    fn imports_a_map_from_the_library() {
        // as williammaitland.net/api/maps?id=… sends it
        let text = r#"{ "format": "ouroboros-midi-map", "version": 1, "name": "Pads", "made_by": "williammaitland.net controller maps, by Al",
            "controllers": ["nanoKONTROL2"], "replace": false,
            "bindings": [{ "channel": 1, "cc": 10, "note": false, "program": false, "toggle": false, "action": { "RecPlay": 0 } },
                         { "channel": 1, "cc": 11, "note": false, "program": false, "toggle": false, "action": "TapTempo" }] }"#;
        let file = mc6::MapFile::parse(text).unwrap();
        assert!(!file.replace);
        let mut m = mc6::Mapping::default_for(16);
        let before = m.bindings.len();
        m.merge(&file.bindings, file.replace);
        assert_eq!(m.bindings.len(), before + 2);
    }
}
