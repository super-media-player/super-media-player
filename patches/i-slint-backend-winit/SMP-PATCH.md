# Patched Slint winit backend

Super Media Player uses this copy of `i-slint-backend-winit` 1.19.1 from
crates.io (Slint commit 5d235f5f, `internal/backends/winit`) through
`[patch.crates-io]` in the workspace `Cargo.toml`. License: see `LICENSES/`.

One change, in `renderer/femtovg/glcontext.rs`: on Linux the OpenGL context is
made with EGL first, GLX only when EGL is missing. Slint's own choice is GLX
first on X11. mpv's zero-copy hardware decoding (VA-API) needs EGL; under GLX
it copies each frame through system memory, which makes 4K video stutter.

When Slint is updated: copy the new release of this crate here, make the same
change again, and update the version in this file. `scripts/check-deps.sh`
warns when the patch no longer matches the Slint in use.
