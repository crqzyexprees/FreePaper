#!/usr/bin/env bash
# Build FreePaper-x86_64.AppImage.
#
# Needs appimagetool (https://github.com/AppImage/appimagetool) on PATH or in
# $APPIMAGETOOL. The AppImage runs on distros with the same or newer glibc as
# the build machine — build on an older distro (CI uses Ubuntu 22.04) for a
# widely compatible AppImage.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT=$PWD
APPIMAGETOOL=${APPIMAGETOOL:-appimagetool}
ARCH=${ARCH:-x86_64}
OUT=${OUT:-$ROOT/dist}
APPDIR=$ROOT/target/FreePaper.AppDir

command -v "$APPIMAGETOOL" >/dev/null || {
    echo "appimagetool not found (set APPIMAGETOOL=/path/to/appimagetool)" >&2
    exit 1
}

cargo build --release --locked

rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" \
         "$APPDIR/usr/share/icons/hicolor/256x256/apps" "$APPDIR/usr/share/icons/hicolor/scalable/apps"

install -m755 target/release/FreePaper "$APPDIR/usr/bin/FreePaper"
install -m644 packaging/FreePaper.desktop "$APPDIR/usr/share/applications/FreePaper.desktop"
install -m644 packaging/FreePaper.png "$APPDIR/usr/share/icons/hicolor/256x256/apps/FreePaper.png"
install -m644 ui/icon.svg "$APPDIR/usr/share/icons/hicolor/scalable/apps/FreePaper.svg"

# AppDir root entries required by the AppImage spec.
cp packaging/FreePaper.desktop "$APPDIR/FreePaper.desktop"
cp packaging/FreePaper.png "$APPDIR/FreePaper.png"
ln -sf FreePaper.png "$APPDIR/.DirIcon"
cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE=$(dirname "$(readlink -f "$0")")
exec "$HERE/usr/bin/FreePaper" "$@"
EOF
chmod +x "$APPDIR/AppRun"

mkdir -p "$OUT"
ARCH=$ARCH "$APPIMAGETOOL" --no-appstream "$APPDIR" "$OUT/FreePaper-$ARCH.AppImage"
if [ -f "$OUT/FreePaper-$ARCH.AppImage" ]; then
    echo "Built $OUT/FreePaper-$ARCH.AppImage"
else
    echo "AppDir ready at $APPDIR (appimagetool produced no file)" >&2
fi
