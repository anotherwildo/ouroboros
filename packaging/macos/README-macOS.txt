Ouroboros for macOS
===================

What's in this folder
  Ouroboros.app      the looper app
  Ouroboros.clap     the plugin, for Bitwig and other CLAP hosts
  Ouroboros.vst3     the plugin, for VST3 hosts
  ouroboros-jam      the jam session server (only needed to host a session all the time)

Install
  1. Drag Ouroboros.app into Applications.
  2. Copy the plugins:
       Ouroboros.clap  ->  ~/Library/Audio/Plug-Ins/CLAP/
       Ouroboros.vst3  ->  ~/Library/Audio/Plug-Ins/VST3/
     (In Finder: Go > Go to Folder…, type the folder, and create it if it isn't there.)
  3. The first time, right-click Ouroboros.app and choose Open, then Open again.
     Ouroboros isn't signed with an Apple developer account, so macOS asks once.
     If macOS says the app "is damaged", run this in Terminal and try again:
       xattr -dr com.apple.quarantine /Applications/Ouroboros.app ~/Library/Audio/Plug-Ins/CLAP/Ouroboros.clap ~/Library/Audio/Plug-Ins/VST3/Ouroboros.vst3
  4. Allow microphone access when asked, so Ouroboros can hear your input.

MIDI
  Ouroboros finds an MC6 Pro by name and connects to it. Other controllers are
  picked in the MIDI controllers tab. Other apps (BeatPad, Bitwig) can use the
  "Ouroboros clock out" and "Ouroboros clock in" MIDI ports.

Jam
  The Jam tab works as on Linux. The audio interface must run at 48 kHz
  (Audio MIDI Setup).

More: https://github.com/anotherwildo/ouroboros
