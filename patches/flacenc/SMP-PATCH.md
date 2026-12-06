# Patched flacenc

Super Media Player uses this copy of `flacenc` 0.5.1 from crates.io (the
newest release, December 2025) through `[patch.crates-io]` in the workspace
`Cargo.toml`. License: Apache-2.0, see `LICENSE`.

One change: it uses `heapless` 0.9.4 instead of 0.8.0. heapless 0.8 has nine
security advisories (RUSTSEC-2026-0574 to 0582), fixed in 0.9.4. flacenc only
uses `heapless::Vec` of plain numbers, which none of them touch, but this keeps
the old version out of the build. In `Cargo.toml` the heapless version is
0.9.4, and in `src/component/datatype.rs` two `map_err(|()| …)` became
`map_err(|_| …)`: heapless 0.9 reports a full list with `CapacityError`
instead of `()`. flacenc's own tests (163) pass.

When flacenc has a release on heapless 0.9 or newer: remove this folder and
its line under `[patch.crates-io]`.
