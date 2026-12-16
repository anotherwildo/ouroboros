# Patched crates

`nih_plug_egui/` is nih-plug's egui adapter (ISC license, (c) Robbert van der
Helm), copied from nih-plug commit de42101. The only change is `srgb: false` in
`src/editor.rs`. baseview's X11 code panics if the GLX driver has no
sRGB-capable framebuffer config, and in a plugin that panic takes the DAW down
with it. egui looks the same without one.
