#!/usr/bin/env bash
# Builds target/MeowProvider-x86_64.AppImage from a release build.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage"
TOOLS="$ROOT/target/tools"
TOOL="$TOOLS/appimagetool-x86_64.AppImage"
APPDIR="$ROOT/target/appimage/MeowProvider.AppDir"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
OUT="$ROOT/target/MeowProvider-$VERSION-x86_64.AppImage"

cargo build --release

if [ ! -x "$TOOL" ]; then
    mkdir -p "$TOOLS"
    curl -fL --retry 3 -o "$TOOL.part" "$APPIMAGETOOL_URL"
    chmod +x "$TOOL.part"
    mv "$TOOL.part" "$TOOL"
fi

rm -rf "$APPDIR"
install -Dm755 target/release/meow-provider "$APPDIR/usr/bin/meow-provider"
install -Dm755 packaging/AppRun "$APPDIR/AppRun"
install -Dm644 packaging/meow-provider.desktop "$APPDIR/meow-provider.desktop"
install -Dm644 packaging/meow-provider.desktop "$APPDIR/usr/share/applications/meow-provider.desktop"
install -Dm644 packaging/meow-provider.png "$APPDIR/meow-provider.png"
install -Dm644 packaging/meow-provider.png "$APPDIR/usr/share/icons/hicolor/256x256/apps/meow-provider.png"
install -Dm644 packaging/meow-provider.svg "$APPDIR/usr/share/icons/hicolor/scalable/apps/meow-provider.svg"
install -Dm644 assets/fonts/LICENSE.txt "$APPDIR/usr/share/licenses/meow-provider/GEIST-OFL.txt"
ln -sf meow-provider.png "$APPDIR/.DirIcon"
mkdir -p "$APPDIR/usr/lib"

# Extract-and-run avoids needing FUSE for the tool itself.
# Build next to the target and rename over it: the old file may be running (busy for writing).
rm -f "$OUT.tmp"
APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 "$TOOL" --no-appstream "$APPDIR" "$OUT.tmp"
mv -f "$OUT.tmp" "$OUT"
echo "built $OUT"

# Point ~/.local/share/applications/meow-provider.desktop at the build just made.
"$OUT" --register-desktop || echo "desktop registration skipped"
