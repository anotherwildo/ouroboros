//! The standalone app. On Linux, audio goes through JACK (PipeWire provides it
//! on Fedora) and the footswitch, clock and LEDs through the ALSA sequencer; on
//! macOS, through CoreAudio and CoreMIDI.

use nih_plug::prelude::*;

fn main() {
    ouroboros::STANDALONE.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut args: Vec<String> = std::env::args().collect();
    // hear and record the default input unless told otherwise
    // (on macOS the app uses CoreAudio and its default input instead)
    if cfg!(target_os = "linux") && !args.iter().any(|a| a.starts_with("--connect-jack-inputs")) && !args.iter().any(|a| a == "--help" || a == "-h") {
        args.push("--connect-jack-inputs".into());
        args.push("system:capture_1,system:capture_2".into());
    }
    nih_export_standalone_with_args::<ouroboros::Ouroboros, _>(args);
}
