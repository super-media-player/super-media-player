#!/usr/bin/env bash
# Build the macOS package on a Mac (GitHub Actions: .github/workflows/release.yml):
#
#   dist/super-media-player-<version>-macos-<arch>.dmg    the app, drag to Applications
#
# libmpv and everything it links to come from Homebrew (`brew install mpv
# dylibbundler librsvg`) and are copied into the app with dylibbundler, so the
# Mac it goes to needs nothing installed. yt-dlp's macOS build is bundled too
# (checked against the release's checksum list; SMP_NO_YTDLP=1 leaves it out),
# with QuickJS for the YouTube videos that need JavaScript.
#
# The app is not signed with an Apple Developer ID: the first start needs a
# right-click → Open (or System Settings → Privacy & Security → Open Anyway).
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
for tool in cargo brew dylibbundler rsvg-convert iconutil hdiutil curl shasum; do
    command -v "$tool" >/dev/null || { echo "error: '$tool' is required (brew install mpv dylibbundler librsvg)" >&2; exit 1; }
done
version=$(sed -n '/^\[workspace.package\]/,/^\[/ s/^version *= *"\(.*\)"/\1/p' Cargo.toml)
arch=$(uname -m)
libmpv="$(brew --prefix mpv)/lib/libmpv.2.dylib"
[[ -e "$libmpv" ]] || { echo "error: no $libmpv: brew install mpv" >&2; exit 1; }

echo "==> building"
cargo build --release --locked -p super-media-player

app="dist/build-macos/Super Media Player.app"
rm -rf dist/build-macos
mkdir -p "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/Resources"
cp target/release/super-media-player "$app/Contents/MacOS/"
sed "s/@VERSION@/$version/g" packaging/macos/Info.plist > "$app/Contents/Info.plist"

echo "==> libmpv and its libraries"
# The player looks for libmpv in lib/ next to itself: Contents/MacOS/lib.
cp -L "$libmpv" "$app/Contents/Frameworks/libmpv.2.dylib"
chmod u+w "$app/Contents/Frameworks/libmpv.2.dylib"
dylibbundler -of -b -cd -x "$app/Contents/Frameworks/libmpv.2.dylib" \
    -d "$app/Contents/Frameworks" -p @loader_path/ >/dev/null
install_name_tool -id @loader_path/libmpv.2.dylib "$app/Contents/Frameworks/libmpv.2.dylib"
ln -s ../Frameworks "$app/Contents/MacOS/lib"

echo "==> checking library references"
bad_refs=$(otool -L "$app/Contents/MacOS/super-media-player" "$app/Contents/Frameworks/"*.dylib | grep -E '(/opt/homebrew|/usr/local)' || true)
if [[ -n "$bad_refs" ]]; then
    echo "error: bundled binaries reference non-system library paths:" >&2
    echo "$bad_refs" >&2
    exit 1
fi

if [[ -z "${SMP_NO_YTDLP:-}" ]]; then
    echo "==> yt-dlp"
    rel=https://github.com/yt-dlp/yt-dlp/releases/latest/download
    curl -fsSL -o dist/build-macos/SUMS "$rel/SHA2-256SUMS"
    want=$(awk '$2 == "yt-dlp_macos" {print $1}' dist/build-macos/SUMS)
    [[ -n "$want" ]] || { echo "error: no checksum for yt-dlp_macos" >&2; exit 1; }
    curl -fsSL -o "$app/Contents/MacOS/yt-dlp" "$rel/yt-dlp_macos"
    echo "$want  $app/Contents/MacOS/yt-dlp" | shasum -a 256 -c --quiet
    chmod 755 "$app/Contents/MacOS/yt-dlp"
    scripts/fetch-quickjs.sh "darwin-$arch" "$app/Contents/MacOS/qjs"
fi

echo "==> icon"
iconset=dist/build-macos/smp.iconset
mkdir -p "$iconset"
for s in 16 32 128 256 512; do
    rsvg-convert -w $s -h $s packaging/linux/super-media-player.svg -o "$iconset/icon_${s}x${s}.png"
    rsvg-convert -w $((s * 2)) -h $((s * 2)) packaging/linux/super-media-player.svg -o "$iconset/icon_${s}x${s}@2x.png"
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/smp.icns"
cp LICENSE "$app/Contents/Resources/LICENSE.txt"

echo "==> signing (inside-out)"
# Changed libraries and binaries need an ad-hoc signature on Apple silicon.
for dylib in "$app/Contents/Frameworks/"*.dylib; do
    codesign --force --sign - "$dylib" >/dev/null
done
for helper in "$app/Contents/MacOS/yt-dlp" "$app/Contents/MacOS/qjs"; do
    [[ -f "$helper" ]] && codesign --force --sign - "$helper" >/dev/null
done
codesign --force --sign - "$app/Contents/MacOS/super-media-player" >/dev/null
codesign --force --sign - "$app" >/dev/null

echo "==> disk image"
dmg="dist/super-media-player-$version-macos-$arch.dmg"
rw_dmg="dist/build-macos/rw.dmg"
staging=dist/build-macos/dmg
volname="Super Media Player"
mkdir -p "$staging/.background"
cp -R "$app" "$staging/"
ln -s /Applications "$staging/Applications"
cp packaging/macos/dmg-background.png "$staging/.background/background.png"
rm -f "$dmg" "$rw_dmg"

# Create a read-write DMG, configure Finder window background & icon layout
# (showing the preview screenshots and drag-to-Applications drop zone), then
# convert to a compressed UDZO image.
hdiutil create -quiet -volname "$volname" -srcfolder "$staging" -ov -format UDRW "$rw_dmg"
mount_dir=$(hdiutil attach -readwrite -noverify -noautoopen "$rw_dmg" | awk '/\/Volumes\// {sub(/^.*\/Volumes\//, "/Volumes/"); print; exit}')
if [[ -n "$mount_dir" ]]; then
    chflags hidden "$mount_dir/.background" 2>/dev/null || true
    # Finder styling needs a WindowServer session; tolerate headless CI gracefully.
    osascript <<EOF 2>/dev/null || true
tell application "Finder"
    tell disk "$volname"
        open
        set current view of container window to icon view
        set toolbar visible of container window to false
        set statusbar visible of container window to false
        set the bounds of container window to {120, 120, 780, 580}
        set opts to the icon view options of container window
        set arrangement of opts to not arranged
        set icon size of opts to 96
        set background picture of opts to file ".background:background.png"
        set position of item "Super Media Player.app" of container window to {180, 355}
        set position of item "Applications" of container window to {480, 355}
        close
        open
        update without registering applications
        delay 2
    end tell
end tell
EOF
    sync
    hdiutil detach -quiet "$mount_dir" || hdiutil detach -force -quiet "$mount_dir"
fi
hdiutil convert -quiet "$rw_dmg" -format UDZO -imagekey zlib-level=9 -o "$dmg"
rm -f "$rw_dmg"
echo "==> $dmg ($(du -h "$dmg" | cut -f1))"
