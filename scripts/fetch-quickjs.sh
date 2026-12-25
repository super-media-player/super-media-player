#!/usr/bin/env bash
# QuickJS for a package: it runs the JavaScript of YouTube's pages for yt-dlp,
# for the videos that need it. The project's own build, one file that needs
# nothing else (quickjs-ng, MIT license), checked against its SHA-256.
#
#   scripts/fetch-quickjs.sh <system> <file>
#
# <system>: linux-x86_64, linux-aarch64, darwin-arm64, darwin-x86_64 or
# windows-x86_64.exe. <file>: where to put it. The same version is built from
# source for Android (fetch-python-android.sh).
set -euo pipefail
VERSION=0.18.0
[[ $# == 2 ]] || { echo "usage: $0 <system> <file>" >&2; exit 2; }
case "$1" in
    linux-x86_64) want=85ded23b9fabe8c1644fc40a8d2bbdd71157affcbd807359c618cc717ee24d7d ;;
    linux-aarch64) want=2c005c7171424a598d31c53c8dc4a0ae2e4958eb6fbb37908c885a307c78187c ;;
    darwin-arm64) want=91fe89916d3b0a6c01c4dc8382a99c3c1fd91ecfc214aa81ca051902bcce590d ;;
    darwin-x86_64) want=fa2c5dc78095daff566b32fab995ced12927875253b84216b91b834af2ef2b74 ;;
    windows-x86_64.exe) want=ff03398d74ea6e6bd3a8e58058f7003225abcac229d7d57775b7aaae812a49c7 ;;
    *) echo "error: no QuickJS for $1" >&2; exit 1 ;;
esac
# macOS has shasum only.
if command -v sha256sum >/dev/null; then sum=(sha256sum); else sum=(shasum -a 256); fi
cache="$(cd "$(dirname "$0")/.." && pwd)/dist/cache"
mkdir -p "$cache"
file="$cache/qjs-$VERSION-$1"
good() { echo "$want  $file" | "${sum[@]}" -c >/dev/null 2>&1; }
if ! { [[ -f "$file" ]] && good; }; then
    curl -fsSL -o "$file" "https://github.com/quickjs-ng/quickjs/releases/download/v$VERSION/qjs-$1"
    good || { echo "error: $file doesn't have the SHA-256 it should" >&2; exit 1; }
fi
cp "$file" "$2"
chmod 755 "$2"
echo "    QuickJS $VERSION"
