#!/bin/sh
# Release build of the scratch SDK against the pinned moonlight-qt-deps v8 libraries.
set -eu
B=$(cd "$(dirname "$0")" && pwd)
export MISE_RUST_VERSION=1.100.1 MISE_CMAKE_VERSION=3.31.12
prefix=$B/deps
export CARGO_HOME="$B/cargo-home"
export OPENSSL_DIR="$prefix" OPENSSL_ROOT_DIR="$prefix" MACOSX_DEPLOYMENT_TARGET=13.0
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig"
export RUSTFLAGS="-C link-arg=-Wl,-rpath,@executable_path/../Frameworks"
cargo build --manifest-path "$B/sdk/examples/client/Cargo.toml" --locked --release "$@"
mkdir -p "$B/app/MacOS"
# Real files, as packaged: the libraries resolve each other via @loader_path/../Frameworks.
[ -L "$B/app/Frameworks" ] && rm "$B/app/Frameworks"
mkdir -p "$B/app/Frameworks"
find "$prefix/lib" -maxdepth 1 -type f -name '*.dylib' -exec cp {} "$B/app/Frameworks/" \;
cp "$B/sdk/examples/client/target/release/standalone-client" "$B/app/MacOS/standalone-client"
