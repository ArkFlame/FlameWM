# Hunk: wire `drm::flip_ts` into the flip feed (not yet applied)

File owner: `crates/flamewm-wm-wayland/src/drm/mod.rs` (shared). Not edited here.
New file: `crates/flamewm-wm-wayland/src/drm/flip_ts.rs` (pure, self-tested, `#![allow(dead_code)]`,
not registered).

Verification status: not compiled, not run. The repo rule for this job forbids cargo.

## 1. Module line in `drm/mod.rs`

Add directly after the `mod frame_clock;` line (currently line 171). If `vrr` is also wired, put
it on the line after `mod vrr;`:

```rust
mod flip_ts;
```

## 2. Feed path in `feed_frame_clock` (`drm/mod.rs`, currently lines 753-765)

Today the function accepts only `DrmEventTime::Monotonic`, and it passes `meta.sequence` (already
`u32`) to `on_flip_u32`. The sequence path needs no change: `on_flip_u32` unwraps the 32-bit counter
itself, and `flip_ts::widen_sequence` mirrors that rule for diagnostics.

Replace the body from `let DrmEventTime::Monotonic(time) = meta.time else {` through
`out.frame_clock.on_flip_u32(meta.sequence, ts_ns);` with:

```rust
    let ts_ns = match meta.time {
        DrmEventTime::Monotonic(time) => saturating_ns(time),
        // Realtime stamps are rebased with the offset measured once per output (see step 3).
        DrmEventTime::Realtime(time) => match out.realtime_offset_ns {
            Some(offset) => match flip_ts::realtime_to_monotonic(saturating_ns(time), offset) {
                Some(ts) => ts,
                None => return,
            },
            None => return,
        },
    };
    if ts_ns == 0 {
        return;
    }
    // The DRM vblank sequence is 32-bit and wraps: `on_flip_u32` unwraps it against the last
    // accepted flip, so a wrap is an advance and a repeated flip is stale.
    out.frame_clock.on_flip_u32(meta.sequence, ts_ns);
```

The rest of the function (`out.flip_epoch = Some((observed, ts_ns));`) stays as it is.

Caveat, not verified here: the `DrmEventTime::Realtime` variant name is assumed. Confirm it in the
pinned smithay source before applying. If the variant does not exist, drop the `Realtime` arm and
keep only the `Monotonic` path; the `flip_ts` functions stay unused.

## 3. Realtime offset (owner: `OutputSurface` in `drm/mod.rs`)

Only needed if step 2's `Realtime` arm is kept. Add a field to `OutputSurface`:

```rust
    /// `CLOCK_REALTIME - CLOCK_MONOTONIC` in ns, measured once for the output. `None` until measured.
    realtime_offset_ns: Option<i64>,
```

Initialise it to `None` where `OutputSurface` is constructed. Measure it once, on the first
realtime flip, with `clock_gettime` for both clocks taken back to back: the offset is
`realtime_ns - monotonic_ns` as `i64`. The measurement is the owner's code, not in this hunk.

## 4. Stamp helper for raw DRM fields (optional, no call site today)

If a raw legacy vblank path (`tv_sec`, `tv_usec`, `sequence` read directly from the event
structure) is added, use this instead of hand-rolled arithmetic:

```rust
let stamp = flip_ts::stamp_from_vblank(tv_sec, tv_usec, sequence)?;
out.frame_clock.on_flip_u32(stamp.seq, stamp.ts_ns);
```

`stamp_from_vblank` returns `None` for `tv_usec >= 1_000_000` and for a zero timestamp.

## 5. Test hook

`drm::flip_ts` has its own `#[cfg(test)] mod tests` with 16 tests covering the stamp conversion,
u32 sequence wrap, stale flips and realtime rebasing. Run them only after the owner adds
`mod flip_ts;`.
