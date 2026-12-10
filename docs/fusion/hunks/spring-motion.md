# Hunk: wire `state/spring.rs` (not applied)

Shared file, so not edited in this pass. Apply when the first animation consumer lands.

File: `crates/flamewm-wm-wayland/src/state/mod.rs`, after line 6 (`mod frame_pacing;`):

```rust
mod spring;
```

Visibility: if a sibling needs it, use `pub(crate) mod spring;`. Until a caller exists, add
`#[cfg_attr(not(feature = "drm"), allow(dead_code))]` on the items the caller uses, matching
`frame_pacing.rs`. Without that the default build warns on unused items.

Verification when applied: `docs/fusion/gaps-cosmic.md` row 1 changes to covered only after the
`state::spring` tests pass through `.agents/runtime/pk-build-scheduler.sh`-style gates for this
repo (the repo's own gate command), with the exit code read from the real finish record.
