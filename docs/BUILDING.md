# Building and developing Super Media Player

For using the player, see the [user guide](guide/README.md). The roadmap and
design notes are in [PLAN.md](../PLAN.md), skins in [SKINS.md](../SKINS.md).

## Layout

| Path | What it is |
|---|---|
| `crates/mpv-sys` | FFI bindings to libmpv, loaded at runtime (no build-time link) |
| `crates/player-core` | Safe player API: commands, events, OpenGL render context |
| `crates/online` | Internet radio directory, links and playlist files, for both apps |
| `crates/casting` | Casting to Chromecast and DLNA devices, for both apps |
| `apps/desktop` | Desktop app (Slint UI in `ui/`, Rust glue in `src/`) |
| `apps/android` | Android test app: plays the phone's videos (see [Android](#android-test-app)) |
| `scripts/` | Development helpers |

## Building and running (Linux)

Requirements: Rust 1.95+, and libmpv at runtime.

```sh
sudo apt install libmpv-dev          # or, without root: scripts/fetch-dev-libmpv.sh
scripts/dev-run.sh [FILE|FOLDER|URL]...   # runs the app (uses .devlibs/ if present)
```

Copy-protected DVDs need libdvdcss: `sudo apt install libdvd-pkg && sudo
dpkg-reconfigure libdvd-pkg`, or without root `scripts/fetch-dev-dvdcss.sh`
(builds it into `.devlibs/`). Commercial Blu-rays need libaacs (`sudo apt
install libaacs0 libbdplus0`) and a key database (Tools → Download Blu-ray key
database). Whether decrypting discs is allowed depends on where you live.

The app looks for libmpv in this order: `$SMP_LIBMPV`, next to the
executable (and `lib/` beside it), then the system library path.

Optional helpers, each built into `.devlibs/` without root and picked up by
`dev-run.sh` and `package-linux.sh`. The player works without them; only that
feature is missing:

| Helper | Feature | Get it |
|---|---|---|
| libchromaprint | Finding series intros and credits by listening | `sudo apt install libchromaprint1` (usually already installed) |
| libprojectM 4 + presets | MilkDrop visualizer | `scripts/fetch-projectm.sh` (needs `libgles-dev libegl-dev cmake`) |
| whisper.cpp `whisper-cli` | Subtitles from speech | `scripts/fetch-whisper.sh` (GPU through Vulkan when `libvulkan-dev glslc` are installed) |

## Packaging

The release packages are built in a container, so the build machine needs only
podman (rootless) and none of the build packages:

```sh
scripts/in-container.sh --image                      # once: the smp-build image (Ubuntu 22.04)
scripts/in-container.sh scripts/build-engine.sh      # FFmpeg + libmpv, see below
scripts/in-container.sh scripts/package-linux.sh     # the Linux packages
scripts/in-container.sh scripts/package-windows.sh   # the Windows packages
```

Built on Ubuntu 22.04, the Linux packages run on 22.04 / Mint 21 / Debian 12 /
Fedora 36 and every newer distribution (glibc only works forwards).

`scripts/package-linux.sh` writes to `dist/`. All of them bundle libmpv, FFmpeg
and the codec libraries, so the target machine needs nothing downloaded:

- `super-media-player-<version>-x86_64.AppImage`: one file; `chmod +x` and run it.
- `super-media-player_<version>_amd64.deb`: `sudo apt install ./dist/super-media-player_*.deb`
  installs it to `/opt/super-media-player`. Its dependencies are only base desktop
  libraries (OpenGL, X11/Wayland, audio), which every desktop already has.
- `super-media-player-<version>-1.x86_64.rpm`: the same for Fedora and openSUSE
  (`sudo dnf install ./…rpm`).
- `super-media-player-<version>-linux-x86_64.tar.gz`: unpack anywhere and run
  `./install.sh` to add it to the applications menu for the current user
  (`./install.sh --uninstall` removes it). No root needed.
- `SHA256SUMS-<version>`: checksums of all of them.

It also runs outside the container (`sudo apt install patchelf`, plus libmpv as
above): then the packages need that machine's distribution or a newer one, and
the .rpm and AppImage are made only when `rpmbuild` and `appimagetool` are installed.

`scripts/package-windows.sh` cross-compiles the 64-bit Windows program with
cargo-xwin and writes `super-media-player-<version>-windows-x64-setup.exe` (an
NSIS installer: Start menu, "Open with" for media files, an uninstaller) and a
portable `…-windows-x64.zip`. libmpv comes from shinchiro's mpv-winbuild (pinned
in the script, SHA-256 checked). On Windows, DVDs and Blu-rays play from drive
letters; audio CDs and disc decryption are Linux-only so far.

macOS packages need a Mac: `scripts/package-macos.sh` (Homebrew's mpv,
dylibbundler, librsvg) makes a `.dmg`, and `.github/workflows/release.yml` runs
it on GitHub's Apple silicon and Intel runners for every `v*` tag and adds
the `.dmg` files to that tag's GitHub release.

The Linux packages also bundle:

- [`yt-dlp`](https://github.com/yt-dlp/yt-dlp) (standalone build, checked against
  the release's SHA-256 list) for YouTube and ~1800 other sites. The player
  keeps it current by itself (weekly check, Settings → Update automatically)
  and can update it from Settings; set `SMP_NO_YTDLP=1` to leave it out.
- [QuickJS](https://github.com/quickjs-ng/quickjs) (`qjs`, pinned in
  `scripts/fetch-quickjs.sh`, SHA-256 checked), also in the Windows and macOS
  packages. yt-dlp uses it for the YouTube videos that need JavaScript. It adds
  over ten seconds, so the player tries without it first.
- The disc decryption libraries libbluray and libdvdread load at runtime:
  libaacs, libbdplus and libdvdcss, so discs play on machines that have none
  of them installed. The build machine needs libdvdcss (see above); the script
  stops if it is missing. Set `SMP_NO_DVDCSS=1` to build without it on purpose,
  where its use isn't allowed. The script ends with a list of what was bundled.
- libcdio-paranoia (reading audio CDs exactly), libprojectM with its presets
  (MilkDrop) and whisper.cpp (subtitles from speech), built once by
  `scripts/fetch-projectm.sh` and `scripts/fetch-whisper.sh`.

### Newer FFmpeg in the packages

By default the packages carry the distribution's FFmpeg. To ship a newer one,
build the engine from source first (the release packages always do):

```sh
scripts/build-engine.sh --deps       # prints the one-time `sudo apt install ...` line
scripts/build-engine.sh              # FFmpeg 9.1 + libplacebo + libmpv 0.42 → .devlibs/engine/
scripts/package-linux.sh             # now bundles that engine
```

Where the distribution's are too old (Ubuntu 22.04), dav1d and libdisplay-info
are built too and bundled, and a newer libdrm is built only to compile against
(the packages use the system's, which must match its GPU drivers). The engine
includes x264, LAME and Opus (saved clips, casting) and audio CD support; mpv's
PipeWire output only where libpipewire is 0.3.57 or newer (on 22.04 it plays
through the PulseAudio output, which PipeWire desktops serve too).

FFmpeg and libmpv are built together as one matched set: libmpv only works
with the FFmpeg it was compiled against, so FFmpeg is never replaced on its
own. The versions are pinned at the top of `scripts/build-engine.sh`; bump
them there for the next release. `scripts/dev-run.sh` uses the same engine,
and deleting `.devlibs/engine/` goes back to the system's. In the app,
Tools → Update FFmpeg then reports that FFmpeg travels with the player.

### Android (test app)

`apps/android` is a test version that lists the phone's videos and plays them, internet
radio stations and links, and playlists of them (ordinary `.m3u8` files, which the
desktop app opens too).
The sound goes on when you leave the app, with controls in the notification.
Swipe up or down over the video for brightness (left side) and volume (right
side), and left or right to go to another place in it. Subtitles in a file of their own (`.srt`, `.ass`, `.vtt`…) can be opened under
"Sound and subtitles". The app then keeps a copy for the next time.

The cast button plays on a Chromecast or a DLNA TV in the same Wi-Fi. A device that is
not found can be added by its address. When the TV can't play a file, the phone
converts it, which uses more battery. YouTube's sponsor parts can be skipped with a
button or by themselves (see the settings).

It needs the Android SDK in `~/Android/Sdk` (or `$ANDROID_HOME`), a JDK, gperf, and
Rust's Android targets:

```sh
sdkmanager "platform-tools" "platforms;android-36" "build-tools;36.0.0" "ndk;30.0.16248370"
sudo apt install openjdk-21-jdk-headless gperf nasm ninja-build python3-jinja2
rustup target add aarch64-linux-android x86_64-linux-android
scripts/build-engine-android.sh           # once: FFmpeg, its programs + libmpv → .devlibs/engine-android/
scripts/fetch-python-android.sh           # Python + yt-dlp, for links to YouTube and similar sites
scripts/build-android.sh                  # dist/super-media-player-<version>-android-arm64-v8a.apk
scripts/build-android.sh x86_64           # the same for the emulator
adb install -r dist/super-media-player-*-android-arm64-v8a.apk
adb logcat -s smp                         # the app's messages
```

The app gets newer versions of yt-dlp by itself, from its GitHub releases
(`apps/android/python/update.py`; test it with
`python3 -I apps/android/python/test_update.py`).

When it starts, and then once a day, the app asks GitHub for a newer release with an
Android file and offers to download it (`crates/online/src/release.rs`, which the
desktop app uses too). It can be turned off in the app's settings.

Some YouTube videos need JavaScript. `fetch-python-android.sh` builds QuickJS for it.
It is slow, so the app uses it only for a video that can't be found without it.

It runs on Android 8.0 and newer. The APK is signed with a test key kept in
`~/.android/`. Android only updates an installed app with an APK signed by the
same key. The APK in a release is signed with the release key, which only the
build machine has. To go from a test APK to a release (or back), uninstall the
app first; that deletes its settings and playlists.

`scripts/fetch-android-sdk.sh` gets Google's build tools without Android Studio.
The container has everything else:

```sh
scripts/in-container.sh "export ANDROID_HOME=/src/.devlibs/android-sdk; scripts/fetch-android-sdk.sh &&
    scripts/build-engine-android.sh arm64-v8a && scripts/fetch-python-android.sh arm64-v8a &&
    scripts/build-android.sh arm64-v8a"
```

### Releases

Releases are built on a separate build machine with the commands above, and
published as GitHub releases. The macOS `.dmg` files come from GitHub Actions
(`.github/workflows/release.yml`), which runs when a version tag
(`v0.59.0`) is pushed. The Android app is in them for arm64 phones and tablets.

## Tests

```sh
SMP_LIBMPV=... cargo test --workspace
```

`player-core` tests drive a headless mpv with sample files generated by the
`ffmpeg` CLI. They are skipped when libmpv or ffmpeg is missing.

## The guide's pictures

The pictures in `docs/images` come from the real app on a virtual display, in a
sandbox with an invented home folder:

```sh
scripts/docs/demo-media.sh ~/smp-demo       # once: an open movie, made-up music, a DVD
cargo build --release -p super-media-player
scripts/docs/capture.sh ~/smp-demo          # or some: capture.sh ~/smp-demo radio dvd
```

The scenes are in `scripts/docs/scenes.sh`; they need Xvfb, bubblewrap, ffmpeg,
xwd and python3 (the DVD also dvdauthor, spumux, mkisofs and Pillow). The
`panel-*.png` files come from `cargo run -p super-media-player --example
render-views -- <folder>`.

## Dev aids

| | |
|---|---|
| `SMP_MPV_LOG=file` | mpv's own detailed log |
| `SMP_MPV_OPTIONS="scale=bilinear;dither=no"` | mpv options for this run |
| `SMP_TEST_DVD=/dev/sr0 cargo test walk_a_disc -- --ignored --nocapture` | walk a DVD's menus without a window |
| `scripts/fake-cast-devices.py` | a fake Chromecast and DLNA TV to cast to |
