#!/usr/bin/env bash
# Build dist/LibreFlux.exe from Linux, with MinGW-w64:
#   sudo apt install mingw-w64
#   rustup target add x86_64-pc-windows-gnu
set -euo pipefail
cd "$(dirname "$0")/.."

TARGET=x86_64-pc-windows-gnu
mkdir -p dist

# Rewrite source paths recorded in the binary (used in error messages) so it
# doesn't contain the builder's home folder or username
CARGO_DIR="${CARGO_HOME:-$HOME/.cargo}"
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$PWD=libreflux --remap-path-prefix=$CARGO_DIR=cargo --remap-path-prefix=$HOME=home"
export CARGO_TARGET_DIR=target/windows
cargo build --release --locked --target "$TARGET"

OUT=dist/LibreFlux.exe
cp "target/windows/$TARGET/release/libreflux.exe" "$OUT"

# Refuse to ship anything that mentions the builder's home folder or username
if grep -qaF -e "$HOME" -e "/home/$USER" "$OUT"; then
    rm "$OUT"
    echo "error: the .exe still mentions $HOME" >&2
    exit 1
fi
echo "Built $OUT"
