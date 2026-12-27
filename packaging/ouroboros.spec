# Ouroboros: the app plus the CLAP and VST3 plugins. Built on Fedora Copr from
# a source RPM made by .copr/Makefile. The build downloads the Rust crates
# pinned in Cargo.lock, so it runs with networking on (copr-cli --enable-net on):
# nih-plug pins two revisions of baseview, which `cargo vendor` can't bundle.
%global fallback_version 0.5.0
%global debug_package %{nil}

Name:           ouroboros
Version:        %{?pkg_version}%{!?pkg_version:%{fallback_version}}
Release:        1%{?dist}
Summary:        Six-track live looper (RC-600 style) for the Morningstar MC6 Pro

License:        GPL-3.0-or-later
URL:            https://github.com/anotherwildo/ouroboros
Source0:        %{name}-%{version}.tar.gz

ExclusiveArch:  x86_64
BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  pkgconfig(alsa)
BuildRequires:  pkgconfig(jack)
BuildRequires:  pkgconfig(opus)
BuildRequires:  pkgconfig(x11)
BuildRequires:  pkgconfig(x11-xcb)
BuildRequires:  pkgconfig(xcb)
BuildRequires:  pkgconfig(gl)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  desktop-file-utils
Requires:       pipewire-jack-audio-connection-kit
# Edits the MC6 Pro bank and the Akai controllers' presets (Linux, Python)
Requires:       ouroboros-controllers

%description
Ouroboros is a six-track live looper in the style of the BOSS RC-600, as a
standalone app and as CLAP and VST3 plugins for Bitwig Studio and other DAWs.
It writes a ready-made bank to a Morningstar MC6 Pro and shows each track's
state on the switch lights. It has quantized recording locked to the DAW, its
own clock or MIDI clock, undo/redo, track and input effects, a rhythm guide
built on BeatPad's drum engine, and 99 memories.

%prep
%autosetup -n %{name}-%{version}

%build
export CARGO_HOME=$PWD/.cargo-home
cargo build --release --locked -p ouroboros -p ouroboros-jam

%install
install -Dpm 0755 target/release/ouroboros %{buildroot}%{_bindir}/ouroboros
install -Dpm 0755 target/release/ouroboros-jam %{buildroot}%{_bindir}/ouroboros-jam
install -Dpm 0755 target/release/libouroboros.so %{buildroot}%{_prefix}/lib/clap/Ouroboros.clap
mkdir -p %{buildroot}%{_prefix}/lib/vst3/Ouroboros.vst3/Contents/x86_64-linux
ln -s ../../../../clap/Ouroboros.clap \
    %{buildroot}%{_prefix}/lib/vst3/Ouroboros.vst3/Contents/x86_64-linux/Ouroboros.so
install -Dpm 0644 data/ouroboros.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/ouroboros.svg
desktop-file-install --dir=%{buildroot}%{_datadir}/applications data/ouroboros.desktop

%check
export CARGO_HOME=$PWD/.cargo-home
cargo test --release --locked --lib -p ouroboros -p ouroboros-jam

%files
%license LICENSE
%doc README.md docs/MC6-PRO.md docs/JAM.md
%{_bindir}/ouroboros
%{_bindir}/ouroboros-jam
%dir %{_prefix}/lib/clap
%{_prefix}/lib/clap/Ouroboros.clap
%dir %{_prefix}/lib/vst3
%{_prefix}/lib/vst3/Ouroboros.vst3
%{_datadir}/applications/ouroboros.desktop
%{_datadir}/icons/hicolor/scalable/apps/ouroboros.svg

%changelog
* Sun Dec 27 2026 anotherwildo - 0.5.0-1
- Any MIDI controller first; the MC6 Pro bank is an extra
- Find and share controller maps on williammaitland.net
- Windows version (with ASIO), audio input on macOS, an interface input for each track

* Mon Dec 21 2026 anotherwildo - 0.4.1-1
- Jam: the server can send each player separately as well as the mix, so
  Ouroboros Studio can use each jam partner as a room input

* Sun Dec 20 2026 anotherwildo - 0.4.0-1
- Ask the Tutor (Help tab, standalone app): learn Ouroboros with a local AI tutor
  through Ollama, answering from its manual (optional: needs Ollama running)

* Sun Dec 20 2026 anotherwildo - 0.3.1-1
- Installs Ouroboros Controllers (formerly Akai Configurator) with it; "Customise the bank in
  Ouroboros Controllers…" under MC6 Pro & MIDI opens it
- MC6 Pro: white switch screens use white's dim colour, not grey's

* Sat Dec 19 2026 anotherwildo - 0.3.0-1
- MIDI map: Import map… and Export map… (maps from Akai Configurator for the MIDImix and MPD218)
- Engine split into a shared ouroboros-engine crate; loops read one chunk at a time

* Sat Dec 19 2026 anotherwildo - 0.2.0-1
- Jam: play live with other people over the internet (ouroboros-jam server)
- macOS version: app, CLAP and VST3 (CoreMIDI, Mac folders)
- Help: Support Wildo's World

* Tue Dec 15 2026 anotherwildo - 0.1.2-1
- Waveform panel: see all six loops, select, trim, fade, normalize, reverse and more
- Import WAV files onto tracks; export loops, all loops or a mixdown
- Record a whole performance to a WAV file
- Mono input options (input 1, input 2, or both mixed)
- Any MIDI controller: CCs, notes, program changes, toggle switches, knobs and
  pedals for levels, and button lights on other controllers

* Tue Dec 15 2026 anotherwildo - 0.1.1-1
- Fix a crash in Bitwig when opening the plugin (no sRGB framebuffer needed)
- Fix the audio port layout and state reloading flagged by clap-validator

* Sat Dec 12 2026 anotherwildo - 0.1.0-1
- First release
