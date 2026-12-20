#!/usr/bin/env bash
# Python and yt-dlp for the Android app, so that links to YouTube and similar
# sites play. Makes .devlibs/python-android/<abi>/:
#   lib/*.so     Python, OpenSSL, QuickJS and the launcher (apps/android/python/launcher.c)
#   python.zip   Python's own modules and yt-dlp; the app unpacks it once
#
#   scripts/fetch-python-android.sh [arm64-v8a] [x86_64]     default: both
#
# Python: python.org's build for Android. yt-dlp: its release file. QuickJS runs the
# JavaScript that YouTube's pages need; built here from its source.
set -euo pipefail

NDK_VERSION=30.0.16248370 # as in build-android.sh
API=26
PYTHON=3.14.9
PYTHON_SHA_arm64_v8a=e2601ffefb36bd34f49e8743d7ba3dad793bb4478fe879d45773311868b85cc5
PYTHON_SHA_x86_64=af218190e6ad0fbce98e46c17ea495383db045488298cfdeb081278a86941170
YTDLP=2026.11.23
YTDLP_SHA=e8665ed64d6b9172773e812f891fb707a0cb1ee8d9ef4fc1acb00cabee4c5256
QUICKJS=0.18.0
QUICKJS_SHA=28bcd89aa3683fd2a946537e5ce3f11cc46b5cbf3383c7561aaef3df5ff9f1dd

root="$(cd "$(dirname "$0")/.." && pwd)"
bin="${ANDROID_HOME:-$HOME/Android/Sdk}/ndk/$NDK_VERSION/toolchains/llvm/prebuilt/linux-x86_64/bin"
out="$root/.devlibs/python-android"
downloads="$out/downloads"
[[ -x "$bin/clang" ]] || { echo "error: $bin/clang is missing" >&2; exit 1; }
for tool in curl unzip zip; do
    command -v "$tool" >/dev/null || { echo "error: $tool is missing" >&2; exit 1; }
done
abis=("$@")
((${#abis[@]})) || abis=(arm64-v8a x86_64)
mkdir -p "$downloads"

fetch() { # <file> <sha256> <url>
    if [[ ! -f "$downloads/$1" ]]; then
        curl -fsSL --retry 3 -o "$downloads/$1.part" "$3"
        mv "$downloads/$1.part" "$downloads/$1"
    fi
    echo "$2  $downloads/$1" | sha256sum -c --quiet ||
        { echo "error: $1 doesn't match its pinned checksum" >&2; rm -f "${downloads:?}/${1:?}"; return 1; }
}

fetch "yt-dlp-$YTDLP" "$YTDLP_SHA" "https://github.com/yt-dlp/yt-dlp/releases/download/$YTDLP/yt-dlp"
fetch "quickjs-$QUICKJS.tar.gz" "$QUICKJS_SHA" \
    "https://github.com/quickjs-ng/quickjs/archive/refs/tags/v$QUICKJS.tar.gz"
for abi in "${abis[@]}"; do
    case "$abi" in
        arm64-v8a) arch=aarch64 sha=$PYTHON_SHA_arm64_v8a ;;
        x86_64) arch=x86_64 sha=$PYTHON_SHA_x86_64 ;;
        *) echo "error: unknown ABI $abi (arm64-v8a or x86_64)" >&2; exit 1 ;;
    esac
    file="python-$PYTHON-$arch-linux-android.tar.gz"
    fetch "$file" "$sha" "https://www.python.org/ftp/python/$PYTHON/$file"

    work="$out/$abi.part"
    rm -rf "${work:?}"
    mkdir -p "$work/src" "$work/lib" "$work/python/lib"
    tar xf "$downloads/$file" -C "$work/src" ./prefix
    prefix="$work/src/prefix"
    modules="$work/python/lib/python3.14"
    cp -r "$prefix/lib/python3.14" "$modules"
    # Not needed to run yt-dlp.
    (cd "$modules" && rm -rf test idlelib ensurepip tkinter turtledemo turtle.py pydoc_data \
        unittest/mock.py config-3.14-* site-packages venv sqlite3 \
        lib-dynload/_test* lib-dynload/xx* lib-dynload/_xxtest* lib-dynload/_ctypes_test* lib-dynload/_sqlite3*)
    find "$modules" -name __pycache__ -prune -exec rm -rf {} +
    # (A zip file with a line for Unix in front: unzip warns about that.)
    unzip -q "$downloads/yt-dlp-$YTDLP" -d "$work/python/yt-dlp" || [[ $? == 1 ]]
    [[ -f "$work/python/yt-dlp/yt_dlp/__init__.py" ]] || { echo "error: no yt_dlp in its file" >&2; exit 1; }

    for lib in libpython3.14 libcrypto_python libssl_python; do
        "$bin/llvm-strip" --strip-unneeded -o "$work/lib/$lib.so" "$prefix/lib/$lib.so"
    done
    "$bin/llvm-strip" --strip-unneeded "$modules"/lib-dynload/*.so
    "$bin/$arch-linux-android$API-clang" -O2 -Wall -Wextra -Werror -fPIE -pie \
        -Wl,-z,max-page-size=16384 -o "$work/lib/libytdlp.so" \
        "$root/apps/android/python/launcher.c" -L"$work/lib" -lpython3.14
    # (A program, named like the launcher for the same reason.)
    tar xf "$downloads/quickjs-$QUICKJS.tar.gz" -C "$work/src"
    (
        cd "$work/src/quickjs-$QUICKJS"
        "$bin/$arch-linux-android$API-clang" -O2 -DNDEBUG -D_GNU_SOURCE -DQUICKJS_NG_BUILD \
            -std=gnu11 -funsigned-char -w -fPIE -pie -s -Wl,-z,max-page-size=16384 \
            -o "$work/lib/libqjs.so" quickjs.c dtoa.c libregexp.c libunicode.c quickjs-libc.c \
            qjs.c gen/repl.c gen/standalone.c -lm -ldl
    )
    # What is inside, so that the app unpacks it again after an update.
    echo "python $PYTHON yt-dlp $YTDLP" >"$work/python.version"
    (cd "$work/python" && zip -q -9 -r -X ../python.zip .)
    rm -rf "${work:?}/src" "${work:?}/python" "${out:?}/${abi:?}"
    mv "$work" "$out/$abi"
    echo "$out/$abi ($(du -sh "$out/$abi" | cut -f1))"
done
