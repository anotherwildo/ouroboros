# Ouroboros

A six-track live looper for Linux, macOS and Windows in the style of the BOSS RC-600. It works as an
**app** and as a **CLAP / VST3 plugin** for your DAW. Play it from **any MIDI
controller**, with your feet or your hands: footswitches, pads, keyboards, knobs and
pedals. Buttons with lights show whether each track is recording, dubbing, playing or
stopped. There's also a ready-made bank for the Morningstar MC6 Pro pedal.

![Ouroboros](docs/screenshot.png)

## What it does

- **Six stereo tracks.** Each press goes record → overdub → play (or
  record → play → overdub). You get undo/redo, reverse, one-shot, level and pan,
  and overdub or replace dubbing. Start can be immediate or a fade-in. Stop can
  be immediate, a fade-out, or at the end of the loop.
- **Everything locked to one clock.** The clock can be Bitwig's transport, its
  own internal clock, or MIDI clock from BeatPad or other gear. With the
  internal clock, the first loop sets the tempo. Presses are quantized to the
  measure or the beat. A loop's length can be Auto (whole measures), Free, or
  a fixed 1–32 measures, after which recording stops on its own.
- **Play modes.** In Multi mode tracks play together; in Single mode one track
  plays at a time. You also get all start/stop, auto rec (recording starts when
  you play) and a one-measure count-in.
- **Effects.** One input FX and an FX on each track: low-, high- and band-pass
  filters, isolator, phaser, flanger, chorus, tremolo, slicer, delay, tape
  echo, reverb, beat repeat, pitch shift, octave, distortion, lo-fi and
  compressor. Tremolo, slicer, delay and beat repeat follow the tempo.
- **Rhythm guide.** This is BeatPad's drum engine, with 12 guide beats
  (metronome, rock, pop, funk, hip-hop, four on the floor, shuffle, half-time,
  bossa, one drop, waltz, drum & bass). It plays BeatPad's kits, including any
  you saved in BeatPad, and it can open a BeatPad project to use its patterns.
- **Waveform editor.** All six loops are drawn above the tracks with their
  playheads. Drag to select part of a loop, then trim to it, silence it, or
  start the loop there. You can also fade in or out, normalize, make it louder
  or quieter, reverse it, or halve or double its length.
- **Import and export.** Load any WAV file onto a track (mono or stereo, any
  sample rate). Save a loop, all loops, or a mixdown of all loops as WAV files.
- **Record your performance.** One button records everything you hear (input,
  loops, effects, rhythm) to a WAV file in `~/Music/Ouroboros`.
- **Mono or stereo input.** Record both inputs in stereo, or put a guitar or
  mic on input 1 (or input 2) on both sides.
- **An input for each track.** In the app, each track can record an input of your
  audio interface for itself (the first 16, one or a pair): guitar on track 1,
  vocals on track 2, recorded at the same time if you like. Choose it under **In** on
  the track, where a green light shows which inputs have something playing. The
  others record the main input.
- **99 memories.** Each one holds all six loops, their settings and the
  tempo. Step through them from the MC6 Pro.
- **MIDI clock in and out.** Ouroboros and BeatPad can follow each other.

## Install

**Fedora** (Copr): `sudo dnf copr enable anotherwildo/apps && sudo dnf install ouroboros`

**Debian 13 / Ubuntu 26.04** (after adding the
[apt repository](https://github.com/anotherwildo/Packages#install)): `sudo apt install ouroboros`

**Arch** (AUR): `yay -S ouroboros`

These packages update with the rest of your system. Or, from the
[release zip](https://github.com/anotherwildo/ouroboros/releases), unzip it and run `./install.sh`. From the source, run
`./install.sh`; it builds first, which needs `sudo dnf install cargo alsa-lib-devel`.

This installs:

- the app, as **Ouroboros** in your app menu (`~/.local/bin/ouroboros`)
- `Ouroboros.clap` in `~/.clap` and `Ouroboros.vst3` in `~/.vst3`

The app uses JACK for audio, which PipeWire provides on Fedora (the
`pipewire-jack-audio-connection-kit` package, normally already installed). It
records from your default input. To use other inputs, choose one for each
track under **In**, run
`ouroboros --connect-jack-inputs 'device:capture_1,device:capture_2'` or
connect the app's `input_1` and `input_2` in qpwgraph. The ports called `track_inputs`
are the ones the tracks choose from: the app connects them to your interface.

### Windows 10 or 11

Run `Ouroboros-…-Windows-Setup.exe` from the
[latest release](https://github.com/anotherwildo/ouroboros/releases) that has one. It
installs the app and, if you leave them ticked, the CLAP and VST3 plugins. Until it's
signed, Windows warns you: click **More info**, then **Run anyway**.

- **Sound:** the app uses Windows's default input and output (Settings > System > Sound),
  which adds some delay to what you play.
- **Playing live:** use your interface's own ASIO driver, which has the least delay. Pick it
  in the app's **Audio** menu (it shows once an ASIO driver is installed), then the smallest
  block size that doesn't crackle, and which of its inputs and outputs to use. You can change
  over while the app is open; your loops
  stay, and stop playing if the new driver runs at another sample rate. For Jam, set the
  driver to 48 kHz. The plugin in a DAW, or [JACK](https://jackaudio.org) started before the
  app, work too.
- **No input?** Check Settings > Privacy & security > Microphone, and *Let desktop apps
  access your microphone*. `%APPDATA%\ouroboros\log.txt` says which devices were opened.
- **MIDI controllers** often work with one program at a time. If one says *in
  use by another program*, turn it off in your DAW or close the program that uses it, such
  as the maker's editor.
- **MIDI clock with BeatPad:** Windows apps can't make MIDI ports. Make ports named
  `BeatPad clock out` and `BeatPad clock in` in a virtual MIDI cable program such as
  loopMIDI, and the buttons under *Clock & sync* find them.

### macOS

Download the zip from the releases page; the notes inside say what goes where. The app
uses the Mac's default input and output (System Settings > Sound) and asks to use the
microphone the first time.

## In Bitwig

1. Put **Ouroboros** on an audio track whose input is your guitar, mic or
   synth, and turn on the track's monitoring.
2. Set **Clock** to *Bitwig / DAW* (the default in the plugin). Loops lock to
   Bitwig's tempo and restart with its transport. Even when Bitwig is stopped,
   the looper keeps running at Bitwig's tempo.
3. Your controller connects to the plugin directly. Leave it **off** as a
   controller in Bitwig's settings, or untick *Connect to controllers directly*
   to take its MIDI from the DAW track.

The plugin's settings are saved with your Bitwig project. Save the loops
themselves to a **memory** (*Write*), because loops are not stored in the
Bitwig project.

## Any MIDI controller

Under **MIDI controllers**, tick each device you want to play the looper from,
then press **Learn** next to an action and press a button, pad or switch (or
move a knob, fader or expression pedal). Learn works with CCs, notes and
program changes. Tick **toggle** for latching switches that send on and off on
alternate presses. Knobs and pedals can set each track's level and FX mix, the
output level and the rhythm level. With **Light their buttons** on, each
mapped button gets a value for its state (off, rec, dub, play, stopped).
Values above 0 light most buttons, and pad controllers pick colours by value.

**Import map… / Export map…** (next to *Reset to MC6 Pro bank*) load and save
the MIDI map as a file, so you can keep maps for different setups or share
them. **Find a map…** opens the [controller map library](https://williammaitland.net/controller-maps),
where you can download maps other people made and share your own. Importing adds the file's controls to your map and keeps the rest (the
MC6 Pro's switches stay), and ticks the controllers the map is for if they're
plugged in. [Ouroboros Controllers](https://github.com/anotherwildo/akai-configurator)
(formerly Akai Configurator) makes ready-to-play maps for the Akai MIDImix and
MPD218 this way. It comes with Ouroboros on Linux: the Fedora, Debian/Ubuntu and
Arch packages install it too.

## The MC6 Pro

To name every switch, give it your own colours and messages, or set the pedal
up for Bitwig as well, click **Customise the bank in Ouroboros Controllers…**
on the *MIDI controllers* tab. Its MC6 Pro tab writes the same looper bank,
with a name and colours for every switch, and can save banks as files.

Plug the MC6 Pro in over USB. Ouroboros finds it on its own and shows
*Connected* on the **MIDI controllers** tab.

**Load the bank.** On the MC6 Pro, go to an empty bank. Then, in
Ouroboros, choose **Write the looper bank to the MC6 Pro… → Write it**. This
writes 24 switches over 4 pages into that bank. Move between pages with
**E+F** (next page) and **D+E** (previous page), the MC6 Pro's default
two-switch presses.

| Page | A–F (press) | Hold |
|---|---|---|
| 1 Tracks | Rec / Dub / Play track 1–6 | Undo / redo that track |
| 2 Stop | Stop track 1–6 | Clear that track |
| 3 Control | All start/stop · Undo/redo last · Rhythm · Tap tempo · Memory − · Memory + | — |
| 4 Track FX | Track FX 1–6 on/off | — |

**Lights.** On page 1, red means recording, yellow overdubbing, green playing
and white stopped. A light blinks while a press waits for the next measure.
Page 2 is red for tracks that have a loop, page 3 shows the rhythm and
all-play state, and page 4 lights each track FX that's on.

Every switch sends a CC on channel 16 (CC 20–25 rec/play, 30–35 stop/clear,
40–45 undo, 50–55 FX, 60–71 control). You can program another controller by
hand from [docs/MC6-PRO.md](docs/MC6-PRO.md), or use **Learn** in the MIDI map
to use any switch for any action. Other Morningstar controllers (MC6 MkII,
MC8) get on/off lights instead of colours ("Switch lights" setting).

> Morningstar marks its SysEx documentation as a work in progress. The lights
> and bank writing follow that documentation, but they haven't been tested on
> every firmware. If something looks off, set *Switch lights* to *Off* and
> program the bank in the Morningstar Editor from the table in docs/MC6-PRO.md.

## With BeatPad

- **In Bitwig**, both plugins follow Bitwig, so they're already in sync.
- **As apps**, open *Clock & sync*:
  - **Follow BeatPad** makes the loops follow BeatPad's tempo and play/stop.
    BeatPad sends clock while it plays.
  - **BeatPad follows the looper** sends Ouroboros's clock to BeatPad. Also
    turn on *Settings → Follow MIDI clock* in BeatPad.
- The **rhythm guide** plays BeatPad's kits and can open BeatPad projects.

## Memories

Memories are saved in `~/.local/share/ouroboros/memories/01` … `99` (on a Mac, in
`~/Library/Application Support/ouroboros`; on Windows, in `%APPDATA%\ouroboros`), as
32-bit WAV files (one per track) plus `memory.json`, so you can open the loops
in Bitwig or Audacity. Choosing an empty memory clears the tracks, like on the
RC-600.

## Jam: playing live together

The **Jam** tab lets you play live with other people over the internet. Each
player hears everyone else as they play, about 20–40 ms late for players
within roughly 500–1,000 miles on wired connections. Join someone's session
with their address and session code, or press **Host a session here**. For a
server that's always on, run `ouroboros-jam` (or the Docker image in `jam/`)
on a home server and forward UDP port 22150 to it. See [docs/JAM.md](docs/JAM.md).

## Building

    cargo xtask bundle ouroboros --release   # app, CLAP and VST3 in target/bundled
    cargo build --release -p ouroboros-jam   # the jam server on its own
    cargo test --release --workspace --lib

Building needs the Opus library (`opus-devel` on Fedora, `libopus-dev` on
Debian and Ubuntu, `opus` on Arch).

It's written in Rust with [nih-plug](https://github.com/robbert-vdh/nih-plug)
and egui. Footswitch input, the lights and MIDI clock go through the ALSA
sequencer, so they work the same in the app and the plugin.

## License

GPL-3.0-or-later. The rhythm guide uses BeatPad's engine and sounds (also GPL).
