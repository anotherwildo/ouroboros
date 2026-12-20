//! Footswitch control: the MIDI mapping, the ready-made Morningstar MC6 Pro
//! bank (written to the controller over SysEx), and the LED feedback that
//! shows each track's state on the switches.
//!
//! Morningstar's SysEx API (help.morningstar.io, "SysEx Documentation for
//! External Applications"): F0 00 21 24 <model> 00 70 <op2> <op3..op7> <txid>
//! 00 00 <payload> <checksum> F7, checksum = XOR of every byte from F0 up to
//! the last payload byte, AND 7F. The MC6 Pro's model ID is 06.

use crate::looper::{Action, TState, TrackView, N_TRACKS};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------- mapping

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    /// MIDI channel 1–16, or 0 for any channel.
    pub channel: u8,
    pub cc: u8,
    /// Match a note number instead of a CC.
    #[serde(default)]
    pub note: bool,
    /// Match a program change instead of a CC.
    #[serde(default)]
    pub program: bool,
    /// Act on every value, not only presses (for latching/toggle switches
    /// that send 127 then 0 on alternate presses).
    #[serde(default)]
    pub toggle: bool,
    pub action: Action,
}

/// What kind of MIDI message a control sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Cc,
    Note,
    Program,
}

impl Binding {
    pub fn kind(&self) -> Kind {
        if self.program {
            Kind::Program
        } else if self.note {
            Kind::Note
        } else {
            Kind::Cc
        }
    }

    fn matches(&self, kind: Kind, channel: u8, num: u8) -> bool {
        self.kind() == kind && self.cc == num && (self.channel == 0 || self.channel == channel)
    }

    pub fn describe(&self) -> String {
        let ch = if self.channel == 0 { "any".to_string() } else { self.channel.to_string() };
        let what = match self.kind() {
            Kind::Cc => format!("CC {}", self.cc),
            Kind::Note => format!("Note {}", self.cc),
            Kind::Program => format!("Program {}", self.cc + 1),
        };
        format!("{what} · ch {ch}{}", if self.toggle { " · toggle" } else { "" })
    }
}

/// The value sent back to a controller's button for each state, for LED
/// feedback on controllers other than the MC6 Pro. Many controllers light a
/// button for any value above 0; pad controllers often pick a colour by value.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LedValues {
    pub off: u8,
    pub rec: u8,
    pub dub: u8,
    pub play: u8,
    pub stopped: u8,
}

impl Default for LedValues {
    fn default() -> Self {
        Self { off: 0, rec: 127, dub: 127, play: 127, stopped: 0 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mapping {
    pub bindings: Vec<Binding>,
}

/// The CC numbers the looper listens for (and the MC6 Pro bank sends).
pub fn default_cc(a: Action) -> Option<u8> {
    Some(match a {
        Action::RecPlay(t) => 20 + t as u8,
        Action::StopClear(t) => 30 + t as u8,
        Action::UndoRedo(t) => 40 + t as u8,
        Action::TrackFx(t) => 50 + t as u8,
        Action::Stop(t) => 80 + t as u8,
        Action::Clear(t) => 86 + t as u8,
        Action::Reverse(t) => 72 + t as u8,
        Action::AllStartStop => 60,
        Action::UndoRedoLast => 61,
        Action::TogglePlayMode => 62,
        Action::Rhythm => 63,
        Action::CountIn => 64,
        Action::TapTempo => 65,
        Action::MemoryPrev => 66,
        Action::MemoryNext => 67,
        Action::MemoryWrite => 68,
        Action::ToggleRecAction => 69,
        Action::InputFx => 70,
        Action::StopAll => 71,
        Action::ClearAll => return None, // too easy to hit by accident
        Action::TrackLevel(_) | Action::TrackFxMix(_) | Action::MasterLevel | Action::RhythmLevel => return None,
    })
}

impl Mapping {
    pub fn default_for(channel: u8) -> Self {
        let bindings = Action::all()
            .into_iter()
            .filter_map(|a| default_cc(a).map(|cc| Binding { channel, cc, note: false, program: false, toggle: false, action: a }))
            .collect();
        Self { bindings }
    }

    /// What an incoming message does: the action and its value (0–127).
    /// Buttons act on presses (value above 0, or any value for toggle
    /// switches); knobs, faders and pedals pass their value on.
    pub fn lookup(&self, kind: Kind, channel: u8, num: u8, value: u8) -> Option<(Action, u8)> {
        let b = self.bindings.iter().find(|b| b.matches(kind, channel, num))?;
        if b.action.is_continuous() {
            return Some((b.action, value));
        }
        match kind {
            Kind::Program => Some((b.action, 127)),
            _ if value > 0 || b.toggle => Some((b.action, 127)),
            _ => None,
        }
    }

    /// The action for an incoming CC press (value > 0).
    pub fn cc(&self, channel: u8, cc: u8, value: u8) -> Option<Action> {
        self.lookup(Kind::Cc, channel, cc, value).map(|x| x.0)
    }

    pub fn note(&self, channel: u8, note: u8) -> Option<Action> {
        self.lookup(Kind::Note, channel, note, 127).map(|x| x.0)
    }

    /// MIDI learn: bind `action` to this message (replacing any old binding
    /// for the action and anything else on the same message).
    pub fn learn(&mut self, action: Action, channel: u8, num: u8, kind: Kind) {
        let toggle = self.binding(action).map(|b| b.toggle).unwrap_or(false);
        self.bindings.retain(|b| b.action != action && !b.matches(kind, channel, num));
        self.bindings.push(Binding {
            channel, cc: num, note: kind == Kind::Note, program: kind == Kind::Program, toggle, action,
        });
    }

    pub fn set_toggle(&mut self, action: Action, on: bool) {
        for b in self.bindings.iter_mut().filter(|b| b.action == action) {
            b.toggle = on;
        }
    }

    pub fn unbind(&mut self, action: Action) {
        self.bindings.retain(|b| b.action != action);
    }

    pub fn binding(&self, action: Action) -> Option<Binding> {
        self.bindings.iter().find(|b| b.action == action).copied()
    }
}

/// The `format` value of a MIDI map file.
pub const MAP_FORMAT: &str = "ouroboros-midi-map";

/// A MIDI map saved as a file: Export map / Import map, and the maps
/// Akai Configurator writes for the MIDImix and MPD218.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MapFile {
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub made_by: String,
    /// Names (or parts of names) of the MIDI devices the map is for; Import
    /// ticks the matching devices under MIDI controllers.
    #[serde(default)]
    pub controllers: Vec<String>,
    /// Replace the whole map instead of adding to it.
    #[serde(default)]
    pub replace: bool,
    pub bindings: Vec<Binding>,
}

impl MapFile {
    pub fn parse(text: &str) -> Result<Self, String> {
        let f: MapFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if !f.format.is_empty() && f.format != MAP_FORMAT {
            return Err(format!("not an Ouroboros MIDI map (format “{}”)", f.format));
        }
        Ok(f)
    }
}

impl Mapping {
    /// Add bindings from a map file. Each one replaces any binding on the same
    /// message; everything else (such as the MC6 Pro's switches) stays,
    /// unless `replace` is set.
    pub fn merge(&mut self, new: &[Binding], replace: bool) {
        if replace {
            self.bindings.clear();
        }
        let same = |a: &Binding, b: &Binding| a.kind() == b.kind() && a.cc == b.cc && a.channel == b.channel;
        self.bindings.retain(|b| !new.iter().any(|n| same(b, n)));
        self.bindings.extend_from_slice(new);
    }
}

impl Default for Mapping {
    fn default() -> Self {
        Self::default_for(16)
    }
}

// ---------------------------------------------------------------- bank layout

/// MC6 Pro action types (Morningstar SysEx).
pub const PRESS: u8 = 0x01;
pub const LONG_PRESS: u8 = 0x03;

/// One switch of the bank: names and the actions on press and long press.
pub struct Switch {
    pub short: String,
    pub long: String,
    pub press: Action,
    pub hold: Option<Action>,
}

pub const PAGE_NAMES: [&str; 4] = ["Tracks: rec/dub/play", "Tracks: stop/clear", "Control", "Track FX"];

/// The 24 switches (4 pages of 6): A–F, G–L, M–R, S–X.
pub fn bank_layout() -> Vec<Switch> {
    let mut v = vec![];
    for t in 0..N_TRACKS {
        v.push(Switch {
            short: format!("TRK {}", t + 1),
            long: format!("Track {} rec/dub/play (hold: undo/redo)", t + 1),
            press: Action::RecPlay(t),
            hold: Some(Action::UndoRedo(t)),
        });
    }
    for t in 0..N_TRACKS {
        v.push(Switch {
            short: format!("STOP {}", t + 1),
            long: format!("Track {} stop (hold: clear)", t + 1),
            press: Action::Stop(t),
            hold: Some(Action::Clear(t)),
        });
    }
    let ctl = [
        ("ALL", "All tracks start/stop", Action::AllStartStop),
        ("UNDO", "Undo/redo last track", Action::UndoRedoLast),
        ("RHYTHM", "Rhythm guide start/stop", Action::Rhythm),
        ("TAP", "Tap tempo", Action::TapTempo),
        ("MEM -", "Previous memory", Action::MemoryPrev),
        ("MEM +", "Next memory", Action::MemoryNext),
    ];
    for (s, l, a) in ctl {
        v.push(Switch { short: s.into(), long: l.into(), press: a, hold: None });
    }
    for t in 0..N_TRACKS {
        v.push(Switch {
            short: format!("FX {}", t + 1),
            long: format!("Track {} FX on/off", t + 1),
            press: Action::TrackFx(t),
            hold: None,
        });
    }
    v
}

pub fn switch_letter(i: usize) -> char {
    (b'A' + i as u8) as char
}

// ---------------------------------------------------------------- SysEx

pub const MC6_PRO: u8 = 0x06;

/// Build a Morningstar SysEx message.
pub fn sysex(model: u8, op2: u8, ops: [u8; 5], payload: &[u8]) -> Vec<u8> {
    let mut m = vec![0xF0, 0x00, 0x21, 0x24, model, 0x00, 0x70, op2];
    m.extend_from_slice(&ops); // op3..op7
    m.extend_from_slice(&[0x00, 0x00, 0x00]); // transaction id, 2 ignored
    m.extend(payload.iter().map(|b| b & 0x7F));
    let cs = m.iter().fold(0u8, |a, b| a ^ b) & 0x7F;
    m.push(cs);
    m.push(0xF7);
    m
}

fn text(s: &str, len: usize) -> Vec<u8> {
    let mut v: Vec<u8> = s.bytes().filter(|b| (0x20..0x7F).contains(b)).take(len).collect();
    v.resize(len, b' ');
    v
}

const SAVE: u8 = 0x7F;
const TEMP: u8 = 0x00;
const IGNORE: u8 = 0x7E; // "other = ignore" for the on/off fields

/// Morningstar colour indexes.
pub mod color {
    pub const RED: u8 = 2;
    pub const DARK_RED: u8 = 4;
    pub const ORANGE: u8 = 13;
    pub const YELLOW: u8 = 15;
    pub const PURPLE: u8 = 24;
    pub const GREEN: u8 = 27;
    pub const DARK_GREEN: u8 = 29;
    pub const BLUE: u8 = 34;
    pub const AQUA: u8 = 35;
    pub const LIGHT_BLUE: u8 = 40;
    pub const GRAY: u8 = 46;
    pub const WHITE: u8 = 48;
    pub const BLACK: u8 = 49;
}

/// The messages that write the looper's bank into the MC6 Pro's current bank.
/// `channel` is the MIDI channel (1–16) the switches send on.
pub fn program_bank(channel: u8, model: u8) -> Vec<Vec<u8>> {
    let ch = channel.clamp(1, 16) - 1;
    let mut out = vec![sysex(model, 0x10, [0, 0, 0, 0, 0], &text("OUROBOROS LOOPER", 32))];
    for (p, sw) in bank_layout().iter().enumerate() {
        let p = p as u8;
        out.push(sysex(model, 0x01, [p, SAVE, 0, 0, 0], &text(&sw.short, 32)));
        out.push(sysex(model, 0x03, [p, SAVE, 0, 0, 0], &text(&sw.long, 32)));
        let mut msgs: Vec<(u8, Action)> = vec![(PRESS, sw.press)];
        if let Some(h) = sw.hold {
            msgs.push((LONG_PRESS, h));
        }
        for m in 0..16u8 {
            if let Some((act, a)) = msgs.get(m as usize) {
                let cc = default_cc(*a).unwrap_or(0);
                // op5 = message type (02 = CC); payload: action, toggle (02 = both), CC, value, channel
                out.push(sysex(model, 0x04, [p, m, 0x02, SAVE, 0], &[*act, 0x02, cc, 127, ch]));
            } else {
                out.push(sysex(model, 0x04, [p, m, 0x00, SAVE, 0], &[0, 0, 0, 0, 0]));
            }
        }
        let c = idle_color(p as usize);
        out.push(other_data(model, p, SAVE, Some(false), Some(false), c, color::WHITE));
    }
    out
}

fn idle_color(p: usize) -> u8 {
    match p / 6 {
        0 => color::BLACK,
        1 => color::BLACK,
        2 => color::GRAY,
        _ => color::BLACK,
    }
}

/// "Update Preset Other Data": toggle, blink and colours for preset `p`.
fn other_data(model: u8, p: u8, save: u8, toggle: Option<bool>, blink: Option<bool>, led: u8, text_c: u8) -> Vec<u8> {
    let b = |v: Option<bool>| match v {
        Some(true) => 0x7F,
        Some(false) => 0x00,
        None => IGNORE,
    };
    let bg = background(led);
    let payload = [
        b(toggle), b(blink), IGNORE, IGNORE,
        led, led, led, // LED: pos 1, pos 2, shift
        text_c, text_c, text_c, // text
        bg, bg, bg, // background
    ];
    sysex(model, 0x05, [p, 0, 0, save, 0], &payload)
}

/// A darker shade for the screen behind the switch name (Morningstar's
/// "dim" colour indexes).
fn background(led: u8) -> u8 {
    match led {
        color::RED => 71,
        color::DARK_RED => 122,
        color::YELLOW => 66,
        color::GREEN => 63,
        color::DARK_GREEN => 76,
        color::ORANGE => 70,
        color::AQUA => 93,
        color::BLUE => 64,
        color::PURPLE => 65,
        color::LIGHT_BLUE => 72,
        color::WHITE => 69, // 68 is grey's dim value
        _ => color::BLACK,
    }
}

/// What a switch should look like right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub led: u8,
    pub blink: bool,
}

/// State shared with the feedback sender.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Feedback {
    pub tracks: [TrackView; N_TRACKS],
    pub any_playing: bool,
    pub can_undo_last: bool,
    pub rhythm: bool,
    pub beat_flash: bool,
}

fn track_look(v: &TrackView) -> Look {
    let target = match v.state {
        TState::Empty => color::BLACK,
        TState::Armed => color::RED,
        TState::Recording => color::RED,
        TState::Overdubbing => color::YELLOW,
        TState::Playing => color::GREEN,
        TState::Stopped => if v.resume { color::GREEN } else { color::WHITE },
    };
    Look { led: target, blink: v.waiting || v.resume }
}

/// The look of each of the 24 switches.
pub fn looks(f: &Feedback) -> [Look; 24] {
    let off = Look { led: color::BLACK, blink: false };
    let mut l = [off; 24];
    for t in 0..N_TRACKS {
        let v = &f.tracks[t];
        l[t] = track_look(v);
        l[6 + t] = if v.has_loop || v.state == TState::Recording {
            Look { led: if v.state == TState::Stopped { color::DARK_RED } else { color::RED }, blink: false }
        } else {
            off
        };
        l[18 + t] = Look { led: if v.fx_on { color::AQUA } else { color::BLACK }, blink: false };
    }
    l[12] = Look { led: if f.any_playing { color::GREEN } else { color::GRAY }, blink: false };
    l[13] = Look { led: if f.can_undo_last { color::BLUE } else { color::GRAY }, blink: false };
    l[14] = Look { led: if f.rhythm { color::ORANGE } else { color::GRAY }, blink: false };
    l[15] = Look { led: if f.beat_flash { color::WHITE } else { color::GRAY }, blink: false };
    l[16] = Look { led: color::LIGHT_BLUE, blink: false };
    l[17] = Look { led: color::LIGHT_BLUE, blink: false };
    l
}

/// For any controller: the value to send back to the control bound to
/// `action`, so its light follows the looper (None: nothing to show).
pub fn led_value(action: Action, f: &Feedback, v: &LedValues, blink_on: bool) -> Option<u8> {
    let on = |b: bool| if b { v.play } else { v.off };
    Some(match action {
        Action::RecPlay(t) => {
            let tv = &f.tracks[t];
            let val = match tv.state {
                TState::Empty => v.off,
                TState::Armed | TState::Recording => v.rec,
                TState::Overdubbing => v.dub,
                TState::Playing => v.play,
                TState::Stopped => v.stopped,
            };
            if (tv.waiting || tv.resume) && !blink_on { v.off } else { val }
        }
        Action::StopClear(t) | Action::Stop(t) | Action::Clear(t) => on(f.tracks[t].has_loop),
        Action::UndoRedo(t) => on(f.tracks[t].can_undo || f.tracks[t].can_redo),
        Action::TrackFx(t) => on(f.tracks[t].fx_on),
        Action::AllStartStop => on(f.any_playing),
        Action::UndoRedoLast => on(f.can_undo_last),
        Action::Rhythm => on(f.rhythm),
        Action::TapTempo => on(f.beat_flash),
        _ => return None,
    })
}

/// The live (not saved) message that shows `look` on preset `p`.
pub fn look_message(model: u8, p: usize, look: Look) -> Vec<u8> {
    other_data(model, p as u8, TEMP, None, Some(look.blink), look.led, color::WHITE)
}

/// For controllers without colour LEDs (MC6 MkII, MC8 ...): engage or
/// disengage the toggle of preset `p` with CC2 / CC3 on its channel.
pub fn simple_message(channel: u8, p: usize, on: bool) -> [u8; 3] {
    let ch = channel.clamp(1, 16) - 1;
    [0xB0 | ch, if on { 2 } else { 3 }, p as u8]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_and_layout() {
        let m = sysex(MC6_PRO, 0x05, [1, 0, 0, 0, 0], &[0x7F, 0x00]);
        assert_eq!(&m[..8], &[0xF0, 0x00, 0x21, 0x24, 0x06, 0x00, 0x70, 0x05]);
        assert_eq!(m[8], 1);
        assert_eq!(*m.last().unwrap(), 0xF7);
        let cs = m[..m.len() - 2].iter().fold(0u8, |a, b| a ^ b) & 0x7F;
        assert_eq!(m[m.len() - 2], cs);
        assert!(m[1..m.len() - 1].iter().all(|b| *b < 0x80));
        // other data: 16 header bytes + 13 payload + checksum + F7 = 31
        assert_eq!(look_message(MC6_PRO, 3, Look { led: 2, blink: true }).len(), 31);
    }

    #[test]
    fn bank_matches_the_mapping() {
        let map = Mapping::default_for(16);
        for sw in bank_layout() {
            let cc = default_cc(sw.press).unwrap();
            assert_eq!(map.cc(16, cc, 127), Some(sw.press));
        }
        assert_eq!(bank_layout().len(), 24);
        let msgs = program_bank(16, MC6_PRO);
        assert_eq!(msgs.len(), 1 + 24 * (2 + 16 + 1));
    }

    #[test]
    fn learn_replaces() {
        let mut m = Mapping::default_for(16);
        m.learn(Action::TapTempo, 1, 5, Kind::Cc);
        assert_eq!(m.cc(1, 5, 100), Some(Action::TapTempo));
        assert_eq!(m.cc(16, 65, 127), None);
        // program changes, toggles and continuous controls
        m.learn(Action::RecPlay(2), 3, 9, Kind::Program);
        assert_eq!(m.lookup(Kind::Program, 3, 9, 0), Some((Action::RecPlay(2), 127)));
        assert_eq!(m.lookup(Kind::Cc, 1, 5, 0), None);
        m.set_toggle(Action::TapTempo, true);
        assert_eq!(m.lookup(Kind::Cc, 1, 5, 0), Some((Action::TapTempo, 127)));
        m.learn(Action::TrackLevel(0), 1, 7, Kind::Cc);
        assert_eq!(m.lookup(Kind::Cc, 1, 7, 33), Some((Action::TrackLevel(0), 33)));
        // old saved maps (without the new fields) still load
        let old: Binding = serde_json::from_str(r#"{"channel":16,"cc":20,"note":false,"action":{"RecPlay":0}}"#).unwrap();
        assert_eq!(old.kind(), Kind::Cc);
    }

    #[test]
    fn map_file_merge() {
        let text = r#"{"format":"ouroboros-midi-map","version":1,"controllers":["MIDI Mix"],
            "bindings":[{"channel":1,"cc":19,"note":false,"program":false,"toggle":false,"action":{"TrackLevel":0}},
                        {"channel":16,"cc":20,"note":false,"program":false,"toggle":false,"action":"TapTempo"},
                        {"channel":10,"cc":36,"note":true,"program":false,"toggle":true,"action":{"RecPlay":0}}]}"#;
        let f = MapFile::parse(text).unwrap();
        let mut m = Mapping::default();
        let n = m.bindings.len();
        m.merge(&f.bindings, false);
        assert_eq!(m.bindings.len(), n + 2); // CC 20 ch 16 replaced, two added
        assert_eq!(m.cc(16, 20, 127), Some(Action::TapTempo));
        assert_eq!(m.lookup(Kind::Cc, 1, 19, 64), Some((Action::TrackLevel(0), 64)));
        assert_eq!(m.note(10, 36), Some(Action::RecPlay(0)));
        m.merge(&f.bindings, true);
        assert_eq!(m.bindings.len(), 3);
        assert!(MapFile::parse(r#"{"format":"other","bindings":[]}"#).is_err());
    }
}
