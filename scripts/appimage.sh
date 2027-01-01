#!/usr/bin/env bash
# Packs the release binary into dist/Keepsake-x86_64.AppImage (and its .zsync).
#   usage: scripts/appimage.sh
#   needs: appimagetool (continuous), zsyncmake (for the .zsync), and a
#          release binary in target/release (built here if missing).
#   env:   APPIMAGETOOL=path to appimagetool (default: on PATH)
#          BIN=folder of the binary (default: target/release)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
TOOL=${APPIMAGETOOL:-appimagetool}
[[ $TOOL == */* ]] && TOOL=$(realpath "$TOOL")
BIN=${BIN:-target/release}
ARCH=x86_64
ID=io.github.starlifezzz.Keepsake
NAME=Keepsake-$ARCH.AppImage

[[ -x $BIN/keepsake ]] || cargo build --release -p keepsake

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
APPDIR=$WORK/Keepsake.AppDir

install -Dm755 "$BIN/keepsake" "$APPDIR/usr/bin/keepsake"
install -Dm644 "packaging/linux/$ID.desktop" "$APPDIR/usr/share/applications/$ID.desktop"
install -Dm644 "packaging/linux/$ID.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/$ID.png"
install -Dm644 LICENSE "$APPDIR/usr/share/doc/keepsake/LICENSE"
install -Dm644 THIRD-PARTY-NOTICES.md "$APPDIR/usr/share/doc/keepsake/THIRD-PARTY-NOTICES.md"

ln -s "usr/share/applications/$ID.desktop" "$APPDIR/$ID.desktop"
ln -s "usr/share/icons/hicolor/256x256/apps/$ID.png" "$APPDIR/$ID.png"
ln -s "$ID.png" "$APPDIR/.DirIcon"
cat > "$APPDIR/AppRun" <<'APPRUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/keepsake" "$@"
APPRUN
chmod 755 "$APPDIR/AppRun"

mkdir -p dist
rm -f dist/Keepsake-*.AppImage dist/Keepsake-*.AppImage.zsync
# appimagetool writes the .zsync into its working folder, which its AppRun
# takes from OWD (unset when it runs extracted, as in CI: it would be $HOME).
# Keep zstd at level 22 for size; 256 KiB SquashFS blocks keep startup reads
# small.
(cd dist && OWD=$PWD ARCH=$ARCH "$TOOL" --no-appstream \
  --comp zstd \
  --mksquashfs-opt -Xcompression-level --mksquashfs-opt 22 \
  --mksquashfs-opt -b --mksquashfs-opt 262144 \
  --mksquashfs-opt -no-xattrs \
  --mksquashfs-opt -no-exports \
  "$APPDIR" "$NAME")
