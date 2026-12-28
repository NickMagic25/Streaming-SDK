#!/bin/sh
# Exercise the SDK as shipped. The only binary is the independent consumer.
set -eu
cd "$(dirname "$0")/../.."
binary=${1:-examples/client/target/debug/standalone-client}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export HOME="$work" XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config"
export SDL_VIDEODRIVER=dummy SDL_AUDIODRIVER=dummy
cp "$binary" "$work/standalone-client"
player="$work/standalone-client"
"$player" --help | grep -F 'Usage: standalone-client'
"$player" fixture
"$player" browse | grep -F 'Browse _nvstream._tcp.local. via mDNS'
"$player" sample > "$work/sample.log"
grep -F 'access units 60, decoded 60, submitted 60' "$work/sample.log"
if "$player" play "$work/missing.h264au" > "$work/missing.log" 2>&1; then
    echo "Expected missing fixture playback to fail" >&2
    exit 1
fi
"$player" play runtime/assets/sweep-720p.h264au > "$work/play.log"
grep -F 'access units 60, decoded 60, submitted 60' "$work/play.log"
python3 runtime/tests/test-planar-providers.py "$player"
for module in core-vrr core-repair; do
    cmake -S "modules/client/$module" -B "$work/$module" -DCMAKE_BUILD_TYPE=Release \
        -DBUILD_TESTING=OFF -DCMAKE_INSTALL_PREFIX="$work"
    cmake --build "$work/$module" --parallel 2
    cmake --install "$work/$module"
done
"$player" plugins check-pacing --require-timing-proposals
for example in zoom split pattern; do
    slot=video-draw
    if [ "$example" = pattern ]; then slot=video-source; fi
    cc -std=c11 -shared -fPIC -O2 -Iclient/include "client/examples/draw/$example.c" \
        -lGL -o "$work/core-plugins/core.$slot.$example.so"
    cp "client/examples/draw/$slot.$example.json" "$work/core-plugins/"
done
# The example installs shared libraries for the remaining draw checks.
M7_CORE_SANDBOX=off "$player" plugins check-media
M7_CORE_SANDBOX=off SDL_VIDEODRIVER=offscreen LIBGL_ALWAYS_SOFTWARE=1 "$player" play runtime/assets/sweep-720p.h264au \
    > "$work/draw.log" 2>&1 || { cat "$work/draw.log"; exit 1; }
for plugin in video-draw.zoom video-draw.split video-source.pattern; do
    grep -F "opened core.$plugin " "$work/draw.log"
done
grep -F 'access units 60, decoded 60, submitted 60' "$work/draw.log"
if grep -F 'incident ' "$work/draw.log"; then exit 1; fi
