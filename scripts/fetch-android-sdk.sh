#!/usr/bin/env bash
# The parts of Google's Android SDK that the Android app is built with, into
# $ANDROID_HOME (default .devlibs/android-sdk): the NDK, the platform and the
# build tools. About 0.9 GB to download, 2.5 GB on disk. What is there stays.
#
#   ANDROID_HOME=$PWD/.devlibs/android-sdk scripts/fetch-android-sdk.sh
#
# The build machine uses this. With Android Studio or sdkmanager you have them
# already (see build-android.sh). Google's license for the SDK applies:
# https://developer.android.com/studio/terms
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
sdk="${ANDROID_HOME:-$root/.devlibs/android-sdk}"

# folder in the SDK|folder in the zip|sha256|file. The versions are the ones
# in build-android.sh. Checksums taken when pinned, 2026-12-20, from files that
# matched Google's own list (repository2-3.xml).
parts=(
    "ndk/30.0.16248370|android-ndk-r30|753611f410d002cfcd3f3dc2ef49aad532089d3180b436c060a90bf0fcb64df2|android-ndk-r30-linux.zip"
    "build-tools/36.0.0|android-16|5d9ac77fb6ff43d9da518a337b4fcf8f9097113df531d99ccefe80ef7ce8250b|build-tools_r36_linux.zip"
    "platforms/android-36|android-36|37607369a28c5b640b3a7998868d45898ebcb777565a0e85f9acf36f29631d2e|platform-36_r02.zip"
)

work="$sdk/.part"
trap 'rm -rf "${work:?}"' EXIT
for part in "${parts[@]}"; do
    IFS='|' read -r folder inside sha file <<<"$part"
    [[ -d "$sdk/$folder" ]] && continue
    echo "==> $folder"
    rm -rf "${work:?}"
    mkdir -p "$work/unpacked" "$(dirname "$sdk/$folder")"
    curl -fsSL --retry 3 -o "$work/$file" "https://dl.google.com/android/repository/$file"
    echo "$sha  $work/$file" | sha256sum -c --quiet ||
        { echo "error: $file doesn't match its pinned checksum" >&2; exit 1; }
    unzip -q "$work/$file" -d "$work/unpacked"
    mv "$work/unpacked/$inside" "$sdk/$folder"
done
echo "Android SDK in $sdk"
