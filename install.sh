#!/bin/sh
# Install Ouroboros for your user:
#   the app         ~/.local/bin/ouroboros (+ menu entry and icon)
#   the plugins     ~/.clap/Ouroboros.clap and ~/.vst3/Ouroboros.vst3
# Run it from the unzipped release, or from the source folder (it builds first).
set -e
cd "$(dirname "$0")"
if [ -e Ouroboros.clap ]; then
    src=.
else
    command -v cargo >/dev/null || { echo "Rust isn't installed: sudo dnf install cargo alsa-lib-devel opus-devel"; exit 1; }
    cargo xtask bundle ouroboros --release
    cargo build --release -p ouroboros-jam
    cp target/release/ouroboros-jam target/bundled/
    src=target/bundled
fi
mkdir -p "$HOME/.local/bin" "$HOME/.clap" "$HOME/.vst3" \
    "$HOME/.local/share/applications" "$HOME/.local/share/icons/hicolor/scalable/apps"
install -m 0755 "$src/Ouroboros" "$HOME/.local/bin/ouroboros"
[ -e "$src/ouroboros-jam" ] && install -m 0755 "$src/ouroboros-jam" "$HOME/.local/bin/ouroboros-jam"
cp -f "$src/Ouroboros.clap" "$HOME/.clap/"
rm -rf "$HOME/.vst3/Ouroboros.vst3"
cp -r "$src/Ouroboros.vst3" "$HOME/.vst3/"
d=data; [ -e ouroboros.desktop ] && d=.
cp -f "$d/ouroboros.desktop" "$HOME/.local/share/applications/"
cp -f "$d/ouroboros.svg" "$HOME/.local/share/icons/hicolor/scalable/apps/"
command -v update-desktop-database >/dev/null && update-desktop-database -q "$HOME/.local/share/applications" || true
echo "Installed. Open Ouroboros from your app menu, or restart Bitwig (or rescan plug-ins) and add it to an audio track."
