#!/bin/bash
# The app's sound on macOS and Windows. Run it before building the app there:
#   eval "$(packaging/native-audio.sh)"
#
# nih-plug's own CoreAudio and WASAPI code never opens an audio input unless it's
# told a device's name, needs that device to have exactly two channels at 48 kHz, and
# stops working when Windows picks another block size. This gets the version of
# nih-plug that Cargo.lock pins, applies patches/nih-plug-standalone-audio.patch and
# tells Cargo (through the environment) to use it. Linux uses JACK and doesn't need it,
# and the plugins are the same either way.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
rev="$(sed -n 's|^source = "git+https://github.com/robbert-vdh/nih-plug.git#\(.*\)"|\1|p' "$here/Cargo.lock" | head -1)"
dir="$here/target/nih-plug-$rev"
if [ ! -e "$dir/.patched" ]; then
    rm -rf "$dir"
    git clone -q -c core.autocrlf=false https://github.com/robbert-vdh/nih-plug.git "$dir" >&2
    git -C "$dir" checkout -q "$rev"
    git -C "$dir" apply --ignore-whitespace "$here/patches/nih-plug-standalone-audio.patch"
    touch "$dir/.patched"
fi
case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) dir="$(cygpath -m "$dir")" ;; esac
mkdir -p "$here/target"
printf '[patch."https://github.com/robbert-vdh/nih-plug.git"]\nnih_plug = { path = "%s" }\n' "$dir" > "$here/target/native-audio.toml"
config="$here/target/native-audio.toml"
case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) config="$(cygpath -m "$config")" ;; esac
echo "export NATIVE_AUDIO=1 NATIVE_AUDIO_CONFIG='$config'"
