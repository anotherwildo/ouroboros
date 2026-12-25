//! The audio interface's inputs, for the tracks that have one of their own. Only in the app: a
//! plugin gets its one input from the DAW.

use crate::looper::Source;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// How many of them the app takes.
pub const N: usize = 16;

/// What the screen shows of them, and what the audio thread needs to know.
pub struct Inputs {
    /// Their names (some empty). None when nobody can say what there is.
    pub names: Mutex<Option<Vec<String>>>,
    /// Which of them the main input is: the first, and how many.
    main: [AtomicU32; 2],
    /// How loud each has been lately, as f32 bits.
    peaks: [AtomicU32; N],
}

impl Default for Inputs {
    fn default() -> Self {
        Self { names: Mutex::new(None), main: [AtomicU32::new(0), AtomicU32::new(2)], peaks: Default::default() }
    }
}

impl Inputs {
    pub fn main(&self) -> (usize, usize) {
        (self.main[0].load(Relaxed) as usize, self.main[1].load(Relaxed) as usize)
    }

    fn set(&self, names: Option<Vec<String>>, main: (usize, usize)) {
        *self.names.lock() = names;
        self.main[0].store(main.0 as u32, Relaxed);
        self.main[1].store(main.1 as u32, Relaxed);
    }

    /// From the audio thread, for every block.
    pub fn listen(&self, channels: &[&[f32]]) {
        for (c, p) in channels.iter().zip(&self.peaks) {
            let now = c.iter().fold(0.0f32, |a, x| a.max(x.abs()));
            if now > f32::from_bits(p.load(Relaxed)) {
                p.store(now.to_bits(), Relaxed);
            }
        }
    }

    /// A few times a second: let the levels fall.
    pub fn fall(&self) {
        for p in &self.peaks {
            p.store((f32::from_bits(p.load(Relaxed)) * 0.7).to_bits(), Relaxed);
        }
    }

    pub fn peak(&self, c: usize) -> f32 {
        self.peaks.get(c).map_or(0.0, |p| f32::from_bits(p.load(Relaxed)))
    }

    /// The ones a track can choose, single ones and pairs.
    pub fn choices(&self) -> Vec<Source> {
        let n = self.names.lock().as_ref().map_or(N, |x| x.len().min(N));
        let one = (0..n).map(|first| Source { first, stereo: false });
        one.chain((0..n / 2).map(|p| Source { first: p * 2, stereo: true })).collect()
    }

    /// "Input 3  (Mic 3)"
    pub fn describe(&self, s: Source) -> String {
        let what = if s.stereo { format!("Inputs {} and {}", s.first + 1, s.first + 2) } else { format!("Input {}", s.first + 1) };
        let names = self.names.lock();
        let named: Vec<&str> = names.iter().flatten().skip(s.first).take(s.inputs().len()).map(|x| x.as_str()).filter(|x| !x.is_empty()).collect();
        if named.is_empty() { what } else { format!("{what}  ({})", named.join(", ")) }
    }
}

/// Keeps up with what the interface has. Call `look` now and then, away from the audio thread.
#[derive(Default)]
pub struct Watch {
    #[cfg(target_os = "linux")]
    jack: linux::Wires,
}

impl Watch {
    pub fn look(&mut self, inputs: &Inputs) {
        #[cfg(target_os = "linux")]
        self.jack.look(inputs);
        // on an ASIO driver; otherwise the first two are the main input
        #[cfg(not(target_os = "linux"))]
        match ouroboros_asio::app::inputs() {
            Some((names, main)) => inputs.set(Some(names), main),
            None => inputs.set(None, (0, 2)),
        }
    }
}

/// On Linux the app has a JACK port for each input, "track_inputs_1" to 16. This connects them to
/// the interface's inputs. Connections you make yourself (in qpwgraph, say) are left alone.
#[cfg(target_os = "linux")]
mod linux {
    use super::{Inputs, N};
    use jack::{Client, ClientOptions, PortFlags};

    #[derive(Default)]
    pub struct Wires {
        client: Option<Client>,
        tries: u32,
        /// our own ports: the main input's, and the tracks'
        ours: Option<(Vec<String>, Vec<String>)>,
        /// the interface's input that each of the 16 is for
        slots: Vec<String>,
        /// the ones that were there last time
        there: Vec<String>,
    }

    impl Wires {
        pub fn look(&mut self, inputs: &Inputs) {
            if self.client.is_none() {
                // without JACK or PipeWire there's only the main input
                inputs.set(Some(vec![]), (0, 2));
                self.tries += 1;
                if self.tries > 20 {
                    return;
                }
                self.client = Client::new("ouroboros-wires", ClientOptions::NO_START_SERVER).ok().map(|c| c.0);
            }
            let Some(c) = &self.client else { return };
            if self.ours.is_none() {
                self.ours = ours(c);
            }
            let Some((main, tracks)) = &self.ours else { return };
            let connected = |port: &str| connections(c, port);

            let there = c.ports(None, Some("audio"), PortFlags::IS_OUTPUT | PortFlags::IS_PHYSICAL);
            if there != self.there {
                let first_time = self.slots.is_empty();
                place(&mut self.slots, &there);
                for (port, input) in tracks.iter().zip(&self.slots) {
                    // new ones only: what you've connected or disconnected stays that way
                    if there.contains(input) && !self.there.contains(input) && connected(port).is_empty() {
                        let _ = c.connect_ports_by_name(input, port);
                    }
                }
                // the main input starts on the first two
                if first_time && std::env::args().all(|a| !a.starts_with("--connect-jack-inputs")) && main.iter().all(|p| connected(p).is_empty()) {
                    for (port, input) in main.iter().zip(&self.slots) {
                        let _ = c.connect_ports_by_name(input, port);
                    }
                }
                self.there = there;
            }

            // what they're connected to now
            let from: Vec<String> = tracks.iter().map(|t| connected(t).into_iter().next().unwrap_or_default()).collect();
            let last = from.iter().rposition(|x| !x.is_empty()).map_or(0, |i| i + 1);
            let devices: std::collections::HashSet<&str> = from.iter().filter_map(|p| p.split_once(':')).map(|x| x.0).collect();
            let names = from[..last].iter().map(|p| match p.split_once(':') {
                Some((device, port)) if devices.len() > 1 => format!("{device}: {}", short(port)),
                Some((_, port)) => short(port).to_string(),
                None => String::new(),
            });
            let names = names.collect();
            let at = |port: Option<&String>| {
                let c = port.map(|p| connected(p))?;
                from.iter().position(|f| !f.is_empty() && c.contains(f))
            };
            let main = match (at(main.first()), at(main.get(1))) {
                (Some(a), Some(b)) if b == a + 1 => (a, 2),
                (Some(a), Some(b)) if a == b => (a, 1),
                _ => (0, 0),
            };
            inputs.set(Some(names), main);
        }
    }

    /// What a port is connected to; it can be another client's, as the app's are for this one.
    fn connections(c: &Client, port: &str) -> Vec<String> {
        let Some(p) = c.port_by_name(port) else { return vec![] };
        let mut all = vec![];
        // a list of strings that ends with a null, for us to free; or null for none
        unsafe {
            let list = jack_sys::jack_port_get_all_connections(c.raw(), p.raw());
            if list.is_null() {
                return all;
            }
            let mut at = list;
            while !(*at).is_null() {
                all.push(std::ffi::CStr::from_ptr(*at).to_string_lossy().into_owned());
                at = at.add(1);
            }
            jack_sys::jack_free(list as *mut _);
        }
        all
    }

    fn short(port: &str) -> &str {
        port.strip_prefix("capture_").unwrap_or(port)
    }

    /// This app's ports.
    fn ours(c: &Client) -> Option<(Vec<String>, Vec<String>)> {
        let ports = c.ports(Some("^ouroboros[^:]*:"), Some("audio"), PortFlags::IS_INPUT);
        // with two loopers open, the newest is this one
        let client = ports.iter().filter(|p| p.contains(":track_inputs_")).last()?.split_once(':')?.0.to_string();
        let mine = |what: &str, n: usize| -> Vec<String> { (1..=n).map(|i| format!("{client}:{what}_{i}")).filter(|p| ports.contains(p)).collect() };
        let (main, tracks) = (mine("input", 2), mine("track_inputs", N));
        (tracks.len() == N).then_some((main, tracks))
    }

    /// Gives new inputs a place, the device with the most inputs first (the interface before the
    /// laptop's microphone). Ones that have a place keep it, even while they're unplugged.
    pub(super) fn place(slots: &mut Vec<String>, there: &[String]) {
        let device = |p: &str| p.split_once(':').map_or(String::new(), |x| x.0.to_string());
        let mut new: Vec<&String> = there.iter().filter(|p| !slots.contains(p)).collect();
        let count = |p: &str| there.iter().filter(|q| device(q) == device(p)).count();
        new.sort_by_key(|p| (std::cmp::Reverse(count(p)), device(p)));
        slots.extend(new.into_iter().cloned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_track_can_choose() {
        let i = Inputs::default();
        assert_eq!(i.choices().len(), 16 + 8);
        i.set(Some(vec!["Mic".into(), "Inst".into(), String::new()]), (1, 1));
        assert_eq!(i.main(), (1, 1));
        let c = i.choices();
        assert_eq!(c.iter().map(|s| s.label()).collect::<Vec<_>>(), ["1", "2", "3", "1+2"]);
        assert_eq!(i.describe(c[3]), "Inputs 1 and 2  (Mic, Inst)");
        assert_eq!(i.describe(c[2]), "Input 3");
        i.listen(&[&[0.0, -0.5], &[0.1]]);
        assert_eq!((i.peak(0), i.peak(1), i.peak(2)), (0.5, 0.1, 0.0));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_interface_comes_first_and_inputs_keep_their_place() {
        let p = |d: &str, n: usize| (1..=n).map(|i| format!("{d}:capture_{i}")).collect::<Vec<_>>();
        let mut slots = vec![];
        linux::place(&mut slots, &[p("Laptop", 2), p("Interface", 4)].concat());
        assert_eq!(slots, [p("Interface", 4), p("Laptop", 2)].concat());
        linux::place(&mut slots, &p("Laptop", 2)); // unplugged
        linux::place(&mut slots, &[p("Big", 8), p("Interface", 4)].concat());
        assert_eq!(slots, [p("Interface", 4), p("Laptop", 2), p("Big", 8)].concat());
    }
}
