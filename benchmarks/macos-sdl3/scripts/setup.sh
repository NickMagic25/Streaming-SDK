#!/bin/sh
# Build the same standalone player and use the same media archive as PR #2.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
B=${BENCH_WORK:-$here/../work}
mkdir -p "$B"
B=$(cd "$B" && pwd)
prefix=$B/deps

download() {
  url=$1
  archive=$2
  checksum=$3
  if [ ! -f "$archive" ]; then
    curl -fsSL --retry 3 "$url" -o "$archive.part"
    mv "$archive.part" "$archive"
  fi
  printf '%s  %s\n' "$checksum" "$archive" | shasum -a 256 -c -
}

# Separate marker from the SDL 2 benchmark's setup. The pinned archive includes both.
if [ ! -f "$prefix/.sdl3-ready" ]; then
  download https://github.com/moonlight-stream/moonlight-qt-deps/releases/download/v8/macOS-universal.zip \
    "${BENCH_CACHE:-$B}/deps.zip" a671b212d7fa7b73eaa7be2b8f50e69009f2a6c9fcc14439910682a6e56a6501
  unzip -q -o "${BENCH_CACHE:-$B}/deps.zip" -d "$prefix"
  for lib in avcodec.62 avutil.60 swscale.9 ssl.3 crypto.3 opus.0; do
    ln -sf "lib$lib.dylib" "$prefix/lib/lib${lib%.*}.dylib"
  done
  mkdir -p "$prefix/lib/pkgconfig"
  pc() {
    printf 'Name: %s\nDescription: pinned moonlight-qt-deps %s\nVersion: %s\nCflags: -I%s/include\nLibs: -L%s/lib %s\n' \
      "$1" "$1" "$2" "$prefix" "$prefix" "$3" > "$prefix/lib/pkgconfig/$1.pc"
  }
  pc libavcodec 62.28.101 -lavcodec
  pc libavutil 60.26.101 -lavutil
  pc libswscale 9.5.101 -lswscale
  pc openssl 3.6.3 "-lssl -lcrypto"
  pc opus 1 -lopus
  pc sdl3 3.4.12 -lSDL3
  touch "$prefix/.sdl3-ready"
fi

if [ ! -f "$B/clips/manifest.json" ]; then
  download https://github.com/NickMagic25/Streaming-SDK/releases/download/macos-metal-poc-data/macos-metal-clips.tar \
    "${BENCH_CACHE:-$B}/clips.tar" f3c823197c3e68727be5f31bb5f0ac109a657fea0e464ab90882e7bd40f191c4
  tar -xf "${BENCH_CACHE:-$B}/clips.tar" -C "$B"
fi

export OPENSSL_DIR="$prefix" OPENSSL_ROOT_DIR="$prefix" MACOSX_DEPLOYMENT_TARGET=13.0
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig"
export RUSTFLAGS="-C link-arg=-Wl,-rpath,@executable_path/../Frameworks"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$B/target}"
export MISE_RUST_VERSION=1.100.1 MISE_CMAKE_VERSION=3.31.12
if command -v mise >/dev/null 2>&1; then
  set -- mise exec -- cargo
else
  set -- cargo +1.100.1
fi
"$@" build --manifest-path "$repo/examples/client/Cargo.toml" --locked --release --features bench-metal-direct
# The media dylibs' install names reference ../Frameworks relative to the loader.
mkdir -p "$B/app/MacOS" "$B/app/Frameworks"
for lib in libSDL3 libavcodec.62 libavutil.60 libswscale.9 libssl.3 libcrypto.3 libopus.0; do
  cp "$prefix/lib/$lib.dylib" "$B/app/Frameworks/"
done
cp "$CARGO_TARGET_DIR/release/standalone-client" "$B/app/MacOS/standalone-client"
printf 'Player ready at %s\n' "$B/app/MacOS/standalone-client"
