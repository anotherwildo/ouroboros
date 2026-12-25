//! The standalone app. On Linux, audio goes through JACK (PipeWire provides it
//! on Fedora) and the footswitch, clock and LEDs through the ALSA sequencer; on
//! macOS, through CoreAudio and CoreMIDI; on Windows, through WASAPI, an ASIO driver
//! (or JACK, if it's running) and Windows's MIDI.

// no console window behind the app
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use nih_plug::prelude::*;

fn main() {
    ouroboros::STANDALONE.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut args: Vec<String> = std::env::args().collect();
    let given = |args: &[String], names: &[&str]| args.iter().any(|a| names.iter().any(|n| a.starts_with(n)));
    // hear and record the default input unless told otherwise
    if !given(&args, &["--connect-jack-inputs", "--help", "-h"]) {
        if cfg!(target_os = "linux") {
            args.push("--connect-jack-inputs".into());
            args.push("system:capture_1,system:capture_2".into());
        }
        // "default" is an addition of ours: see packaging/native-audio.sh
        if option_env!("NATIVE_AUDIO").is_some() && !given(&args, &["--input-device"]) {
            args.push("--input-device".into());
            args.push("default".into());
        }
    }
    // a Windows app has no terminal to write to, so say what went wrong in a file
    if cfg!(windows) && std::env::var_os("NIH_LOG").is_none() {
        let dir = ouroboros::platform::data_home().join("ouroboros");
        if std::fs::create_dir_all(&dir).is_ok() {
            let log = dir.join("log.txt");
            let _ = std::fs::remove_file(&log);
            std::env::set_var("NIH_LOG", log);
        }
    }
    if cfg!(windows) {
        // the ASIO driver chosen in the Audio menu
        ouroboros_asio::app::enable(ouroboros::platform::data_home().join("ouroboros").join("audio.txt"));
    }
    nih_export_standalone_with_args::<ouroboros::Ouroboros, _>(args);
}
