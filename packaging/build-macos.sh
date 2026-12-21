#!/usr/bin/env bash
# Build dist/LibreFlux-macOS.zip: LibreFlux.app for Apple silicon and Intel
# Macs, on a Mac or on Linux.
#
# On a Mac, with Xcode's command line tools:
#   xcode-select --install
#   rustup target add aarch64-apple-darwin x86_64-apple-darwin
#
# On Linux, with zig, cargo-zigbuild, rcodesign and a macOS SDK (set SDKROOT,
# or put it in ~/.local/share/macos-sdk):
#   rustup target add aarch64-apple-darwin x86_64-apple-darwin
#   cargo install --locked cargo-zigbuild apple-codesign
set -euo pipefail
cd "$(dirname "$0")/.."

ID=io.github.think_ly.LibreFlux
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
mkdir -p dist

# Rewrite source paths recorded in the binary (used in error messages) so it
# doesn't contain the builder's home folder or username
CARGO_DIR="${CARGO_HOME:-$HOME/.cargo}"
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$PWD=libreflux --remap-path-prefix=$CARGO_DIR=cargo --remap-path-prefix=$HOME=home"
export CARGO_TARGET_DIR=target/macos
export MACOSX_DEPLOYMENT_TARGET=11.0

APP=dist/LibreFlux.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
EXE="$APP/Contents/MacOS/libreflux"

if [ "$(uname)" = Darwin ]; then
    for target in aarch64-apple-darwin x86_64-apple-darwin; do
        cargo build --release --locked --target "$target"
    done
    lipo -create -output "$EXE" \
        target/macos/aarch64-apple-darwin/release/libreflux \
        target/macos/x86_64-apple-darwin/release/libreflux
else
    if [ -z "${SDKROOT:-}" ]; then
        SDKROOT=$(ls -d "$HOME"/.local/share/macos-sdk/MacOSX*.sdk 2>/dev/null | sort -V | tail -n 1)
    fi
    if [ ! -d "${SDKROOT:-}" ]; then
        echo "error: no macOS SDK; set SDKROOT or put one in ~/.local/share/macos-sdk" >&2
        exit 1
    fi
    export SDKROOT
    # zig links for macOS, and cargo-zigbuild joins both into one binary
    cargo zigbuild --release --locked --target universal2-apple-darwin
    cp target/macos/universal2-apple-darwin/release/libreflux "$EXE"
fi
cp "assets/$ID.icns" "$APP/Contents/Resources/LibreFlux.icns"
sed "s/@VERSION@/$VERSION/g" packaging/macos/Info.plist > "$APP/Contents/Info.plist"

# Refuse to ship anything that mentions the builder's home folder or username
if grep -rqaF -e "$HOME" -e "/Users/$USER" -e "/home/$USER" "$APP"; then
    echo "error: the app still mentions $HOME" >&2
    exit 1
fi

# Apple silicon only runs signed code; without an Apple developer ID this is
# an ad-hoc signature, so macOS still asks before the first launch
OUT=dist/LibreFlux-macOS.zip
rm -f "$OUT"
if [ "$(uname)" = Darwin ]; then
    codesign --force --sign - "$APP"
    ditto -c -k --keepParent "$APP" "$OUT"
else
    rcodesign sign "$APP"
    # Plain zip keeps the program's permission to run
    (cd dist && zip -qry -X "$(basename "$OUT")" "$(basename "$APP")")
fi
echo "Built $OUT"
