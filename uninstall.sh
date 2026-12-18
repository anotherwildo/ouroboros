#!/bin/sh
rm -f "$HOME/.local/bin/ouroboros" "$HOME/.local/bin/ouroboros-jam" "$HOME/.clap/Ouroboros.clap" \
    "$HOME/.local/share/applications/ouroboros.desktop" \
    "$HOME/.local/share/icons/hicolor/scalable/apps/ouroboros.svg"
rm -rf "$HOME/.vst3/Ouroboros.vst3"
echo "Ouroboros removed. Your memories are still in ~/.local/share/ouroboros."
