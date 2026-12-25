# Patched crates

`nih-plug-standalone-audio.patch` changes how nih-plug's standalone apps use sound
through CoreAudio and WASAPI: `--input-device default` opens the default input, any
sample rate, number of channels and block size works (a mono microphone is heard on
both sides), and the app still runs if the input can't be opened. On Windows it can use an
interface's own ASIO driver (`asio/` in ouroboros-studio), and changes over while the app is
open. It's only used for
the macOS and Windows apps; `packaging/native-audio.sh` applies it. Its tests:
`cargo test --no-default-features --features standalone,vst3 --lib input_feed` in the
patched copy.

`nih_plug_egui/` is nih-plug's egui adapter (ISC license, (c) Robbert van der
Helm), copied from nih-plug commit de42101. The only change is `srgb: false` in
`src/editor.rs`. baseview's X11 code panics if the GLX driver has no
sRGB-capable framebuffer config, and in a plugin that panic takes the DAW down
with it. egui looks the same without one.
