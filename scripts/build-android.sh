#!/usr/bin/env bash
# Build the Android app (apps/android) into dist/super-media-player-<version>-android-<abi>.apk.
#
#   scripts/build-android.sh                  arm64-v8a, for phones and tablets
#   scripts/build-android.sh x86_64           for the emulator
#   scripts/build-android.sh arm64-v8a x86_64 both, one APK each
#
# Needs the engine (scripts/build-engine-android.sh), Python and yt-dlp for links to
# YouTube and similar sites (scripts/fetch-python-android.sh; without them only those
# don't play), a JDK (javac), zip, and in
# $ANDROID_HOME (default ~/Android/Sdk) the NDK, platform and build tools below:
#   sdkmanager "platform-tools" "platforms;android-36" "build-tools;36.0.0" "ndk;30.0.16248370"
# (or scripts/fetch-android-sdk.sh), and Rust's targets: rustup target add aarch64-linux-android x86_64-linux-android
# Tools that are not installed can also be unpacked here, without root:
#   apt-get download openjdk-21-jdk-headless openjdk-21-jre-headless && dpkg-deb -x <each>.deb .devlibs/host-tools
#
# The APK is signed with a test key made on first use and kept in
# ~/.android/smp-test.keystore. SMP_ANDROID_KEYSTORE, SMP_ANDROID_KEY_ALIAS and
# SMP_ANDROID_KEYSTORE_PASS name another one. Android only updates an installed app
# with an APK signed by the same key.
set -euo pipefail

NDK_VERSION=30.0.16248370
BUILD_TOOLS=36.0.0
PLATFORM=36
MIN_SDK=26 # as in build-engine-android.sh
TARGET_SDK=36

root="$(cd "$(dirname "$0")/.." && pwd)"
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
export ANDROID_NDK_ROOT="$ANDROID_HOME/ndk/$NDK_VERSION"
tools="$ANDROID_HOME/build-tools/$BUILD_TOOLS"
jar="$ANDROID_HOME/platforms/android-$PLATFORM/android.jar"
bin="$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/bin"
app="$root/apps/android"
work="$root/target/android-apk"

# $JAVA_HOME, or the JDK unpacked into .devlibs, or the system's.
jdk="$root/.devlibs/host-tools/usr/lib/jvm/java-21-openjdk-amd64"
[[ -z "${JAVA_HOME:-}" && -x "$jdk/bin/javac" ]] && export JAVA_HOME="$jdk"
[[ -n "${JAVA_HOME:-}" ]] && export PATH="$JAVA_HOME/bin:$PATH"

for f in "$bin/clang" "$tools/aapt2" "$jar"; do
    [[ -e "$f" ]] || { echo "error: $f is missing (see the top of this script)" >&2; exit 1; }
done
for tool in javac keytool zip; do
    command -v "$tool" >/dev/null || { echo "error: $tool is missing" >&2; exit 1; }
done

abis=("$@")
((${#abis[@]})) || abis=(arm64-v8a)
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | sed -n 1p)"
base_version="${version%%-*}"
base_version="${base_version%%+*}"
IFS=. read -r major minor patch <<<"$base_version"
# Android compares this number to tell which APK is newer.
code=$((10#$major * 1000000 + 10#$minor * 1000 + 10#$patch))

# ---- signing key ----
keystore="${SMP_ANDROID_KEYSTORE:-$HOME/.android/smp-test.keystore}"
alias="${SMP_ANDROID_KEY_ALIAS:-smp}"
keystore_pass="${SMP_ANDROID_KEYSTORE_PASS:-smp-test}"
unset SMP_ANDROID_KEYSTORE_PASS
if [[ ! -f "$keystore" ]]; then
    [[ -z "${SMP_ANDROID_KEYSTORE:-}" ]] || { echo "error: no key in $keystore" >&2; exit 1; }
    mkdir -p "$(dirname "$keystore")"
    SMP_ANDROID_KEYSTORE_PASS="$keystore_pass" keytool -genkeypair \
        -keystore "$keystore" -storetype PKCS12 -storepass:env SMP_ANDROID_KEYSTORE_PASS \
        -alias "$alias" -keyalg RSA -keysize 3072 -validity 10000 -dname "CN=Super Media Player test"
fi

# ---- Java and resources: the same for every ABI ----
mkdir -p "$work" "$root/dist"
rm -rf "${work:?}/common"
mkdir -p "$work/common/classes" "$work/common/dex"
"$tools/aapt2" compile --dir "$app/res" -o "$work/common/res.zip"
# Writes R.java, the resources' numbers; each APK below is linked the same way.
"$tools/aapt2" link -I "$jar" --manifest "$app/AndroidManifest.xml" --java "$work/common/gen" \
    --min-sdk-version "$MIN_SDK" --target-sdk-version "$TARGET_SDK" \
    -o "$work/common/unused.apk" "$work/common/res.zip"
javac -encoding UTF-8 -Xlint:all,-options,-deprecation -Werror --release 17 -classpath "$jar" \
    -d "$work/common/classes" "$app"/java/io/github/super_media_player/*.java \
    "$work"/common/gen/io/github/super_media_player/R.java
"$tools/d8" --release --min-api "$MIN_SDK" --lib "$jar" --output "$work/common/dex" \
    "$work"/common/classes/io/github/super_media_player/*.class

for abi in "${abis[@]}"; do
    case "$abi" in
        arm64-v8a) target=aarch64-linux-android ;;
        x86_64) target=x86_64-linux-android ;;
        *) echo "error: unknown ABI $abi (arm64-v8a or x86_64)" >&2; exit 1 ;;
    esac
    engine="$root/.devlibs/engine-android/$abi"
    [[ -f "$engine/libmpv.so" ]] ||
        { echo "error: no engine for $abi; run scripts/build-engine-android.sh $abi" >&2; exit 1; }

    echo "==> $abi: app"
    under="${target//-/_}"
    upper="${under^^}"
    (
        export "CC_$under=$bin/$target$MIN_SDK-clang" "CXX_$under=$bin/$target$MIN_SDK-clang++"
        export "AR_$under=$bin/llvm-ar"
        export "CARGO_TARGET_${upper}_LINKER=$bin/$target$MIN_SDK-clang"
        # 16 KB pages: needed by phones since Android 15.
        export "CARGO_TARGET_${upper}_RUSTFLAGS=-Clink-arg=-Wl,-z,max-page-size=16384"
        export ANDROID_PLATFORM="android-$PLATFORM" ANDROID_BUILD_TOOLS_VERSION="$BUILD_TOOLS"
        cd "$root"
        cargo build --release --locked --target "$target" -p super-media-player-android
    )

    echo "==> $abi: APK"
    stage="$work/$abi"
    rm -rf "${work:?}/${abi:?}"
    mkdir -p "$stage/lib/$abi"
    cp "$root/target/$target/release/libsuper_media_player.so" "$engine"/*.so "$stage/lib/$abi/"
    cp "$work/common/dex/classes.dex" "$stage/"
    python="$root/.devlibs/python-android/$abi"
    mkdir -p "$stage/assets"
    if [[ -f "$python/python.zip" ]]; then
        cp "$python"/lib/*.so "$stage/lib/$abi/"
        cp "$python"/python.zip "$python"/python.version "$stage/assets/"
    else
        echo "    note: no Python, so no YouTube (scripts/fetch-python-android.sh)"
    fi
    if [[ -x "$bin/llvm-readelf" ]]; then
        for so in "$stage/lib/$abi"/*.so; do
            while read -r align; do
                if (( align < 16384 )); then
                    echo "warning: $(basename "$so") has LOAD segment alignment < 16 KB ($align)" >&2
                fi
            done < <("$bin/llvm-readelf" -lW "$so" | awk '$1 == "LOAD" { print $NF }')
        done
    fi
    "$tools/aapt2" link -I "$jar" --manifest "$app/AndroidManifest.xml" \
        --min-sdk-version "$MIN_SDK" --target-sdk-version "$TARGET_SDK" \
        --version-code "$code" --version-name "$version" \
        -A "$stage/assets" -o "$stage/app.apk" "$work/common/res.zip"
    (
        cd "$stage"
        zip -q app.apk classes.dex
        # Android unpacks them (extractNativeLibs in the manifest).
        zip -q -9 app.apk "lib/$abi"/*.so
    )
    "$tools/zipalign" -P 16 4 "$stage/app.apk" "$stage/aligned.apk"
    apk="$root/dist/super-media-player-$version-android-$abi.apk"
    SMP_ANDROID_KEYSTORE_PASS="$keystore_pass" "$tools/apksigner" sign \
        --ks "$keystore" --ks-key-alias "$alias" \
        --ks-pass env:SMP_ANDROID_KEYSTORE_PASS --out "$apk" "$stage/aligned.apk"
    rm -f "${apk:?}.idsig"
    "$tools/apksigner" verify "$apk"
    "$tools/zipalign" -c -P 16 4 "$apk" >/dev/null
    echo "$apk ($(du -h "$apk" | cut -f1))"
done
