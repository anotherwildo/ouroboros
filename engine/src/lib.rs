//! Ouroboros's engine: the six-track looper, its 18 effects, track editing,
//! the MC6 Pro mapping, memories, and the rhythm guide (BeatPad's engine, from
//! `beatpad-core`). Pure Rust with no plugin, UI or OS-specific code, so the
//! Ouroboros app and plugin, Ouroboros Studio, and Mac or iOS versions all
//! share it.
pub use beatpad_core as beatpad;
pub mod edit;
pub mod fx;
pub mod looper;
pub mod mc6;
pub mod memory;
pub mod platform;
pub mod rhythm;
