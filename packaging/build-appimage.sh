#!/usr/bin/env bash
# Build dist/LibreFlux-x86_64.AppImage.
#
# Downloads appimagetool (and, through it, the AppImage runtime) the first
# time; LibreFlux itself never uses the network.
set -euo pipefail
cd "$(dirname "$0")/.."

ID=io.github.think_ly.LibreFlux
ARCH=x86_64
TOOLS=packaging/.tools
TOOL="$TOOLS/appimagetool-$ARCH.AppImage"

mkdir -p "$TOOLS" dist
if [ ! -x "$TOOL" ]; then
    curl -fL -o "$TOOL" \
        "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-$ARCH.AppImage"
    chmod +x "$TOOL"
fi

# Rewrite source paths recorded in the binary (used in error messages) so it
# doesn't contain the builder's home folder or username.
CARGO_DIR="${CARGO_HOME:-$HOME/.cargo}"
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$PWD=libreflux --remap-path-prefix=$CARGO_DIR=cargo --remap-path-prefix=$HOME=home"
# A separate build folder, so normal (unremapped) builds aren't redone each time.
export CARGO_TARGET_DIR=target/appimage
cargo build --release --locked

APPDIR="$(mktemp -d)/LibreFlux.AppDir"
trap 'rm -rf "$(dirname "$APPDIR")"' EXIT
install -Dm755 target/appimage/release/libreflux "$APPDIR/usr/bin/libreflux"
install -Dm644 "assets/$ID.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/$ID.svg"
install -Dm644 "assets/$ID.svg" "$APPDIR/$ID.svg"
install -Dm644 "assets/$ID.desktop" "$APPDIR/usr/share/applications/$ID.desktop"
install -Dm644 "assets/$ID.desktop" "$APPDIR/$ID.desktop"
ln -s "$ID.svg" "$APPDIR/.DirIcon"

# Launched with no arguments (e.g. double-clicked), open the settings window;
# otherwise pass the command through (`run`, `install`, `toggle`, ...).
cat > "$APPDIR/AppRun" <<'APPRUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
[ "$#" -eq 0 ] && set -- settings
exec "$HERE/usr/bin/libreflux" "$@"
APPRUN
chmod +x "$APPDIR/AppRun"
# Normal permissions throughout (the temporary folder starts owner-only).
chmod -R u=rwX,go=rX "$APPDIR"

# Refuse to ship anything that mentions the builder's home folder or username.
if grep -rqaF -e "$HOME" -e "/home/$USER" "$APPDIR"; then
    echo "error: the AppImage contents still mention $HOME" >&2
    exit 1
fi

OUT="dist/LibreFlux-$ARCH.AppImage"
# Run the tool without FUSE, so the build works anywhere.
ARCH=$ARCH APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" --no-appstream "$APPDIR" "$OUT"
echo "Built $OUT"
