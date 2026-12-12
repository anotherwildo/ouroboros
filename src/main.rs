//! The standalone app. Audio and MIDI go through JACK (PipeWire provides it on
//! Fedora); the footswitch, clock and LEDs go through the ALSA sequencer.

use nih_plug::prelude::*;

fn main() {
    ouroboros::STANDALONE.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut args: Vec<String> = std::env::args().collect();
    // hear and record the default input unless told otherwise
    if !args.iter().any(|a| a.starts_with("--connect-jack-inputs")) && !args.iter().any(|a| a == "--help" || a == "-h") {
        args.push("--connect-jack-inputs".into());
        args.push("system:capture_1,system:capture_2".into());
    }
    nih_export_standalone_with_args::<ouroboros::Ouroboros, _>(args);
}
