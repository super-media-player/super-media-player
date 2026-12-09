# Patched flacenc

Super Media Player uses this copy of `flacenc` 0.5.1 from crates.io (the
newest release, December 2025) through `[patch.crates-io]` in the workspace
`Cargo.toml`. License: Apache-2.0, see `LICENSE`.

The main change: it uses `heapless` 0.9.4 instead of 0.8.0. heapless 0.8 has nine
security advisories (RUSTSEC-2026-0574 to 0582), fixed in 0.9.4. flacenc only
uses `heapless::Vec` of plain numbers, which none of them touch, but this keeps
the old version out of the build. In `Cargo.toml` the heapless version is
0.9.4, and in `src/component/datatype.rs` two `map_err(|()| …)` became
`map_err(|_| …)`: heapless 0.9 reports a full list with `CapacityError`
instead of `()`.

Two newer helper crates (December 2026, v0.74.1): `md-5` 0.11.0 instead of
0.10.6 (it then shares `digest` 0.11 with `sha1`/`sha2`, so the old digest 0.10
crates leave the build) and `built` 0.9.0 instead of 0.7.7 (build script only).
No code changes were needed. flacenc's own tests (163) pass.

When flacenc has a release on heapless 0.9 or newer: remove this folder and
its line under `[patch.crates-io]`.
