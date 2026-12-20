#!/usr/bin/env bash
# Build the playback engine (FFmpeg + libplacebo + libmpv) and the ffmpeg and
# ffprobe programs (they convert what a TV can't play while casting) for Android into
# .devlibs/engine-android/<abi>/ (git-ignored). scripts/build-android.sh puts
# these libraries in the APK.
#
#   scripts/build-engine-android.sh                    arm64-v8a and x86_64
#   scripts/build-engine-android.sh arm64-v8a          only that one
#
# After a failure the next run goes on with the libraries still missing;
# delete .devlibs/build-engine-android/ to start from nothing.
#
# arm64-v8a is for phones and tablets, x86_64 for the emulator.
# Needs the Android NDK below in $ANDROID_HOME (default ~/Android/Sdk), and
# ninja, nasm, gperf, pkg-config, make, git, unzip and python3-jinja2.
# Tools that are not installed can also be unpacked here, without root:
#   apt-get download gperf && dpkg-deb -x <each>.deb .devlibs/host-tools
#
# The build steps follow the mpv-android project's build scripts
# (github.com/mpv-android/mpv-android, MIT license).
set -euo pipefail

NDK_VERSION=30.0.16248370
# Android 8.0: the first with AAudio and the image reader that hardware
# decoding without copying uses.
API=26

# Same FFmpeg, libplacebo and mpv as scripts/build-engine.sh.
FFMPEG_VERSION=9.1
LIBPLACEBO_TAG=v7.387.0
MPV_TAG=v0.42.0

# name|file name|sha256|url. Checksums taken when pinned, 2026-12-19; FFmpeg's
# tarball was checked against its release signature then.
sources=(
    "ffmpeg|ffmpeg-$FFMPEG_VERSION.tar.xz|1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433|https://ffmpeg.org/releases/ffmpeg-$FFMPEG_VERSION.tar.xz"
    "mbedtls|mbedtls-3.6.8.tar.bz2|bc54b818e87f49c0b3281dd85d24adaede0e63b4e822e3fbd49c005a38b9595b|https://github.com/Mbed-TLS/mbedtls/releases/download/mbedtls-3.6.8/mbedtls-3.6.8.tar.bz2"
    "dav1d|dav1d-1.5.4.tar.xz|686616b7c69eb88d44459391ab25cac13b6647a3b288835c5784e71c1514a5c5|https://downloads.videolan.org/pub/videolan/dav1d/1.5.4/dav1d-1.5.4.tar.xz"
    "libxml2|libxml2-2.15.4.tar.xz|98087fd181d9070724f3fbc65c7377db03038eb92bd882374daff44940138821|https://download.gnome.org/sources/libxml2/2.15/libxml2-2.15.4.tar.xz"
    "freetype|freetype-2.15.0.tar.xz|93cd47eb719c325107f2d3cf087d06299e944c3b48a40b55537302304dea1dd5|https://download.savannah.gnu.org/releases/freetype/freetype-2.15.0.tar.xz"
    "fribidi|fribidi-1.0.18.tar.xz|1de5e8073d035388b71d0b2d452b1da1f8caeea8a7702997b401fe1b6250727f|https://github.com/fribidi/fribidi/releases/download/v1.0.18/fribidi-1.0.18.tar.xz"
    "harfbuzz|harfbuzz-15.2.0.tar.xz|e2ec49090744383cdbe7df808c1cedaafba06a97be8dc4211fe546ba585f12cb|https://github.com/harfbuzz/harfbuzz/releases/download/15.2.0/harfbuzz-15.2.0.tar.xz"
    "unibreak|libunibreak-8.0.1.tar.gz|ac0dcc96c395bc86ff7f86f6b91d8b45bc8c39db775f3f1e73f947a11520737b|https://github.com/adah1972/libunibreak/releases/download/libunibreak_8_0_1/libunibreak-8.0.1.tar.gz"
    "fontconfig|fontconfig-2.18.4.tar.gz|cecf4125622ed674d5630b6deaeff43e3695afe197bdcc560363a1820d858112|https://gitlab.freedesktop.org/fontconfig/fontconfig/-/archive/2.18.4/fontconfig-2.18.4.tar.gz"
    "libass|libass-0.17.5.tar.xz|2dca25c0e0c837ddf00b52011b3f82cac1e4ddd3ad018227806b0c2288864acc|https://github.com/libass/libass/releases/download/0.17.5/libass-0.17.5.tar.xz"
    "lame|lame-3.100.tar.gz|ddfe36cab873794038ae2c1210557ad34857a4b6bdc515785d1da9e175b1da1e|https://downloads.sourceforge.net/project/lame/lame/3.100/lame-3.100.tar.gz"
    "lua|lua-5.2.4.tar.gz|b9e2e4aad6789b3b63a056d442f7b39f0ecfca3ae0f1fc0ae4e9614401b69f4b|https://www.lua.org/ftp/lua-5.2.4.tar.gz"
)
# fontconfig needs a newer Meson than Ubuntu has (pure Python, runs from its
# folder; nothing is installed).
meson_wheel="meson|meson-1.11.2-py3-none-any.whl|7e4f6e83fec83e3eaac928e058b073c7557b282c35b6a2024cea143a39926a39|https://files.pythonhosted.org/packages/1d/c5/680527bdddf039807f22041882678b7f21d3380b4cdbc46abf2f24e2db6c/meson-1.11.2-py3-none-any.whl"

root="$(cd "$(dirname "$0")/.." && pwd)"
sdk="${ANDROID_HOME:-$HOME/Android/Sdk}"
toolchain="$sdk/ndk/$NDK_VERSION/toolchains/llvm/prebuilt/linux-x86_64"
final="$root/.devlibs/engine-android"
work="$root/.devlibs/build-engine-android"
downloads="$work/downloads"

abis=("$@")
((${#abis[@]})) || abis=(arm64-v8a x86_64)
for abi in "${abis[@]}"; do
    case "$abi" in
        arm64-v8a | x86_64) ;;
        *) echo "error: unknown ABI $abi (arm64-v8a or x86_64)" >&2; exit 1 ;;
    esac
done
[[ -d "$toolchain" ]] || { echo "error: no Android NDK $NDK_VERSION in $sdk/ndk" >&2; exit 1; }
export PATH="$root/.devlibs/host-tools/usr/bin:$PATH"
for tool in ninja nasm gperf pkg-config make git curl unzip; do
    command -v "$tool" >/dev/null || { echo "error: $tool is missing" >&2; exit 1; }
done
python3 -c 'import jinja2' 2>/dev/null || { echo "error: python3-jinja2 is missing" >&2; exit 1; }

# The ABIs build side by side, sharing the processors.
jobs=$(($(nproc) / ${#abis[@]}))
((jobs > 0)) || jobs=1
# No new compilers start while the computer is this busy.
load=$(nproc)

# ---- downloads ----
mkdir -p "$downloads"
fetch() {
    local name file sha url
    IFS='|' read -r name file sha url <<<"$1"
    if [[ ! -f "$downloads/$file" ]]; then
        curl -fsSL --retry 3 -o "$downloads/$file.part" "$url"
        mv "$downloads/$file.part" "$downloads/$file"
    fi
    echo "$sha  $downloads/$file" | sha256sum -c --quiet ||
        { echo "error: $file doesn't match its pinned checksum" >&2; rm -f "${downloads:?}/${file:?}"; return 1; }
}
clone() { # <folder> <tag> <url>
    [[ -d "$downloads/$1-$2" ]] && return
    rm -rf "${downloads:?}/${1:?}.part"
    git -c advice.detachedHead=false clone -q --depth 1 --branch "$2" \
        --recurse-submodules --shallow-submodules "$3" "$downloads/$1.part"
    mv "$downloads/$1.part" "$downloads/$1-$2"
}
# Wait for steps running side by side; fails when one of them did.
wait_all() {
    local pid bad=0
    for pid in "$@"; do wait "$pid" || bad=1; done
    return "$bad"
}
echo "==> sources"
pids=()
for s in "${sources[@]}" "$meson_wheel"; do fetch "$s" & pids+=($!); done
clone libplacebo "$LIBPLACEBO_TAG" https://code.videolan.org/videolan/libplacebo.git & pids+=($!)
clone mpv "$MPV_TAG" https://github.com/mpv-player/mpv.git & pids+=($!)
wait_all "${pids[@]}"

tools="$work/tools"
IFS='|' read -r _ wheel _ <<<"$meson_wheel"
if [[ ! -x "$tools/$wheel/meson" ]]; then
    mkdir -p "$tools/$wheel"
    unzip -qo "$downloads/$wheel" -d "$tools/$wheel"
    printf '#!/usr/bin/env python3\nimport sys\nfrom mesonbuild.mesonmain import main\nsys.exit(main())\n' >"$tools/$wheel/meson"
    chmod +x "$tools/$wheel/meson"
fi
export PATH="$tools/$wheel:$PATH"

# ---- one ABI ----
build_abi() {
    local abi="$1"
    case "$abi" in
        arm64-v8a) triple=aarch64-linux-android family=aarch64 cpu=armv8-a ;;
        x86_64) triple=x86_64-linux-android family=x86_64 cpu=generic ;;
    esac
    build="$work/$abi"
    prefix="$build/prefix"
    logs="$build/logs"
    mkdir -p "$prefix/lib/pkgconfig" "$logs"

    export PATH="$toolchain/bin:$PATH"
    export CC="$triple$API-clang" CXX="$triple$API-clang++"
    export AR=llvm-ar RANLIB=llvm-ranlib NM=llvm-nm STRIP=llvm-strip
    # 16 KB pages: needed by phones since Android 15.
    export LDFLAGS="-Wl,-O1,--icf=safe -Wl,-z,max-page-size=16384"
    unset CFLAGS CXXFLAGS CPPFLAGS PKG_CONFIG_PATH PKG_CONFIG_SYSROOT_DIR
    # Only our own libraries, never the computer's.
    export PKG_CONFIG_LIBDIR="$prefix/lib/pkgconfig"

    cat >"$build/cross.txt" <<CROSS
[built-in options]
buildtype = 'release'
default_library = 'static'
wrap_mode = 'nodownload'
prefix = '$prefix'
libdir = 'lib'
c_link_args = ['-Wl,-z,max-page-size=16384']
cpp_link_args = ['-Wl,-z,max-page-size=16384']
[binaries]
c = '$CC'
cpp = '$CXX'
ar = 'llvm-ar'
nm = 'llvm-nm'
strip = 'llvm-strip'
pkg-config = 'pkg-config'
[host_machine]
system = 'android'
cpu_family = '$family'
cpu = '$family'
endian = 'little'
CROSS

    # Each group needs the ones before it.
    local pids=() s
    for s in mbedtls dav1d libxml2 freetype fribidi harfbuzz unibreak lame lua libplacebo; do
        # Nine at once: a share of the processors each.
        (jobs=$(((jobs + 3) / 4)); step "$abi" "$s") & pids+=($!)
    done
    wait_all "${pids[@]}" || return 1
    pids=()
    step "$abi" ffmpeg & pids+=($!)
    { step "$abi" fontconfig && step "$abi" libass; } & pids+=($!)
    wait_all "${pids[@]}" || return 1
    step "$abi" mpv || return 1

    # What the APK needs, without debug symbols.
    local out="$build/out" lib
    mkdir -p "$out"
    for lib in mpv avcodec avfilter avformat avutil swresample swscale; do
        llvm-strip --strip-unneeded -o "$out/lib$lib.so" "$prefix/lib/lib$lib.so"
    done
    # Named like libraries: Android unpacks and runs nothing else.
    for lib in ffmpeg ffprobe; do
        llvm-strip --strip-unneeded -o "$out/lib$lib.so" "$prefix/bin/$lib"
    done
    llvm-strip --strip-unneeded -o "$out/libc++_shared.so" "$toolchain/sysroot/usr/lib/$triple/libc++_shared.so"

    # Nothing may be needed that is neither here nor part of Android.
    local needed n
    needed=$(for lib in "$out"/*.so; do llvm-readelf -d "$lib"; done | sed -n 's/.*(NEEDED).*\[\(.*\)\].*/\1/p' | sort -u)
    for n in $needed; do
        [[ -f "$out/$n" || -f "$toolchain/sysroot/usr/lib/$triple/$API/$n" ]] ||
            { echo "error: $abi needs $n, which is missing" >&2; return 1; }
    done
    mkdir -p "$final"
    rm -rf "${final:?}/${abi:?}"
    mv "$out" "$final/$abi"
    echo "==> $abi done"
}

# unpack <library>: its source, fresh, in the build folder.
unpack() {
    local s name file
    rm -rf "${build:?}/${1:?}"
    case "$1" in
        libplacebo) cp -r "$downloads/libplacebo-$LIBPLACEBO_TAG" "$build/libplacebo" ;;
        mpv) cp -r "$downloads/mpv-$MPV_TAG" "$build/mpv" ;;
        *)
            for s in "${sources[@]}"; do
                IFS='|' read -r name file _ <<<"$s"
                [[ "$name" == "$1" ]] || continue
                mkdir -p "$build/$1"
                tar xf "$downloads/$file" -C "$build/$1" --strip-components=1
                return
            done
            return 1
            ;;
    esac
}

# step <abi> <library>: build it, showing the log only when it fails.
step() {
    local start=$SECONDS
    if [[ -f "$logs/$2.done" ]]; then
        echo "    $1 $2 (already built)"
        return
    fi
    unpack "$2" || { echo "error: no source for $2" >&2; return 1; }
    if (cd "$build/$2" && "build_$2") >"$logs/$2.log" 2>&1; then
        touch "$logs/$2.done"
        echo "    $1 $2 ($((SECONDS - start)) s)"
    else
        echo "error: $1 $2 failed; $logs/$2.log ends with:" >&2
        tail -n 40 "$logs/$2.log" >&2
        return 1
    fi
}

# The build_* functions run inside `if`, where set -e does nothing: each
# command that can fail says so itself.
meson_build() { # <meson options>
    (
        unset CC CXX AR RANLIB NM STRIP LDFLAGS # the cross file has them
        meson setup _build --cross-file "$build/cross.txt" "$@" &&
            ninja -C _build -j"$jobs" -l"$load" && ninja -C _build install
    ) || exit 1
}

build_mbedtls() {
    # /dev/random can block for no good reason.
    ./scripts/config.py set MBEDTLS_PLATFORM_DEV_RANDOM '"/dev/urandom"' || exit 1
    ./scripts/config.py set MBEDTLS_THREADING_C || exit 1
    ./scripts/config.py set MBEDTLS_THREADING_PTHREAD || exit 1
    # THREADING: anything but pthread, as Android has no -lpthread.
    make THREADING=bionic -j"$jobs" -l"$load" no_test || exit 1
    make THREADING=bionic DESTDIR="$prefix" install || exit 1
}
build_dav1d() {
    meson_build -Denable_tests=false -Denable_tools=false -Dstack_alignment=16
}
build_libxml2() {
    meson_build -Dminimum=true -Dpush=enabled -Dreader=enabled -Dsax1=enabled \
        -Diso8859x=enabled -Dpattern=enabled
}
build_freetype() {
    meson_build -Dharfbuzz=disabled -Dbrotli=disabled -Dbzip2=disabled -Dpng=disabled -Dzlib=internal
}
build_fribidi() {
    meson_build -Dtests=false -Ddocs=false -Dbin=false
}
build_harfbuzz() {
    meson_build -Dtests=disabled -Ddocs=disabled -Dutilities=disabled -Draster=disabled \
        -Dvector=disabled -Dgpu=disabled -Dsubset=disabled
}
build_unibreak() {
    ./configure --host="$triple" --prefix="$prefix" --with-pic --enable-static --disable-shared || exit 1
    make -j"$jobs" -l"$load" install || exit 1
}
build_lame() {
    # Its list of exported names has one that is not there.
    sed -i '/lame_init_old/d' include/libmp3lame.sym || exit 1
    ./configure --host="$triple" --prefix="$prefix" --with-pic --enable-static --disable-shared \
        --disable-frontend --disable-decoder --disable-gtktest || exit 1
    make -j"$jobs" -l"$load" install || exit 1
}
build_lua() {
    # Android's C library lacks localeconv's decimal_point and (as Lua
    # checks for them) ftello and fseeko.
    make CC="$CC" AR="$AR rc" RANLIB="$RANLIB" PLAT=linux LUA_T= LUAC_T= -j"$jobs" -l"$load" \
        MYCFLAGS='-fPIC -Dgetlocaledecpoint\(\)=\(46\) -Dlua_fseek' || exit 1
    make INSTALL_TOP="$prefix" TO_BIN=/dev/null install || exit 1
    cat >"$prefix/lib/pkgconfig/lua.pc" <<PC
Name: Lua
Description: Lua
Version: 5.2.4
Libs: -L$prefix/lib -llua -lm
Cflags: -I$prefix/include
PC
}
build_libplacebo() {
    meson_build -Dvulkan=disabled -Dopengl=enabled -Dglslang=disabled -Dshaderc=disabled \
        -Dlcms=disabled -Ddemos=false -Dtests=false
    # Needed to link it statically (meson issue 11300).
    sed -i '/^Libs:/ s|$| -lc++|' "$prefix/lib/pkgconfig/libplacebo.pc" || exit 1
}
build_ffmpeg() {
    # Trusted certificates come from the phone (apps/android, platform.rs). One
    # that can't be read must not take the others with it: mbedTLS then gives
    # their number, and less than 0 when it read none.
    local tls=libavformat/tls_mbedtls.c
    sed -i 's/\(mbedtls_x509_crt_parse_file(&tls_ctx->ca_cert, shr->ca_file))\) != 0)/\1 < 0)/' "$tls"
    [[ $(grep -c 'ca_cert, shr->ca_file)) < 0)' "$tls") == 1 ]] || { echo "$tls has changed"; exit 1; }
    # Decoders and inputs stay complete. Encoders: screenshots and casting.
    ./configure --prefix="$prefix" --target-os=android --enable-cross-compile \
        --cross-prefix="$toolchain/bin/llvm-" --cc="$CC" --cxx="$CXX" --pkg-config=pkg-config \
        --arch="$family" --cpu="$cpu" \
        --extra-cflags="-I$prefix/include" --extra-ldflags="-L$prefix/lib $LDFLAGS" \
        --enable-jni --enable-mediacodec --enable-mbedtls --enable-libdav1d --enable-libxml2 \
        --disable-vulkan --disable-static --enable-shared --enable-gpl --enable-version3 \
        --enable-libmp3lame \
        --disable-stripping --disable-doc --disable-programs --enable-ffmpeg --enable-ffprobe --disable-avdevice \
        --disable-muxers --disable-encoders --disable-devices \
        --enable-encoder=mjpeg,png,h264_mediacodec,aac,ac3,flac,libmp3lame,subrip \
        --enable-muxer=mov,mp4,matroska,mpegts,mp3,flac,srt || exit 1
    make -j"$jobs" -l"$load" || exit 1
    make install || exit 1
}
build_fontconfig() {
    meson_build -Dtests=disabled -Ddoc=disabled -Dtools=disabled -Dnls=disabled -Dxml-backend=libxml2
}
build_libass() {
    ./configure --host="$triple" --prefix="$prefix" --with-pic --enable-asm \
        --enable-static --disable-shared --enable-libunibreak --enable-fontconfig || exit 1
    make -j"$jobs" -l"$load" install || exit 1
}
build_mpv() {
    # A program that mpv starts (yt-dlp) shares the app's memory until it runs.
    # Resetting SIGSEGV there makes Android's libsigchain log a stack trace,
    # which opens a file; when the app opens one in that moment, Android's check
    # of who owns a file kills the program ("Subprocess failed"). Running a
    # program clears all handlers anyway, only an ignored SIGPIPE stays.
    local spawn=osdep/subprocess-posix.c
    sed -i 's/^        \(sigaction(nr, &sa, NULL);\)$/        if (nr == SIGPIPE) \1/' "$spawn"
    [[ $(grep -c '^        if (nr == SIGPIPE) sigaction(nr, &sa, NULL);$' "$spawn") == 1 ]] ||
        { echo "$spawn has changed"; exit 1; }
    meson_build --default-library=shared -Dlibmpv=true -Dcplayer=false -Dmanpage-build=disabled \
        -Dlua=enabled -Diconv=disabled -Dlibavdevice=disabled -Dlibcurl=disabled -Djavascript=disabled -Dvulkan=disabled \
        -Degl-android=enabled -Dandroid-media-ndk=enabled -Daaudio=enabled -Daudiotrack=enabled
}

pids=()
for abi in "${abis[@]}"; do
    echo "==> $abi"
    (build_abi "$abi") & pids+=($!)
done
wait_all "${pids[@]}"
for abi in "${abis[@]}"; do rm -rf "${work:?}/${abi:?}"; done
echo "Engine installed to $final: FFmpeg $FFMPEG_VERSION, libplacebo $LIBPLACEBO_TAG, mpv $MPV_TAG"
