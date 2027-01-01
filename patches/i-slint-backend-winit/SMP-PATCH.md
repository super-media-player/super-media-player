# Patched Slint winit backend

Super Media Player uses this copy of `i-slint-backend-winit` 1.19.1 from
crates.io (Slint commit 5d235f5f, `internal/backends/winit`) through
`[patch.crates-io]` in the workspace `Cargo.toml`. License: see `LICENSES/`.

Two changes, each marked "Super Media Player" in the code.

1. In `renderer/femtovg/glcontext.rs`: on Linux the OpenGL context is
made with EGL first, GLX only when EGL is missing. Slint's own choice is GLX
first on X11. mpv's zero-copy hardware decoding (VA-API) needs EGL; under GLX
it copies each frame through system memory, which makes 4K video stutter.

2. In `winitwindowadapter.rs` (`dispatch_winit_window_event`) and `event_loop.rs`
(`about_to_wait`): on X11 only the newest of the sizes waiting is handled, and the
window is drawn while more keep coming. winit's X11 loop draws only once no event is
left; with a fast mouse that stopped the video for as long as the window was being
resized.

When Slint is updated: copy the new release of this crate here, make the same
changes again, and update the version in this file. `scripts/check-deps.sh`
warns when the patch no longer matches the Slint in use.
