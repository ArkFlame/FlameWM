# Hunk: render budget and u32 flip counter hooks (for `drm/mod.rs` owner)

Owner of `drm/mod.rs` applies these. Nothing here is wired yet. `frame_clock.rs` and
`render_budget.rs` are `#![allow(dead_code)]` until the hooks below land.

## 1. Module declaration

In `crates/flamewm-wm-wayland/src/drm/mod.rs`, next to `mod frame_clock;` (line ~169):

```rust
mod render_budget;
```

Name note: `drm/sync.rs` exports a function `render_budget(journal, elapsed, vblank)`. Rust keeps
modules and functions in separate namespaces, so both compile, but at the call site (`mod.rs`
line ~2114) prefer `sync::render_budget(...)` or rename the function to avoid reader confusion.

## 2. Output field

`struct OutputSurface` (`drm/mod.rs` line ~997, next to `frame_clock`):

```rust
render_budget: render_budget::RenderBudget,
```

Constructor, `drm/outputs.rs` line ~796 (next to `frame_clock`):

```rust
render_budget: super::render_budget::RenderBudget::for_vblank(
    Duration::from_nanos(frame_clock.interval_ns()),
),
```

`for_vblank` sets start 4 ms (same as the retired constant), floor 2 ms, ceiling 2 vblanks.

## 3. Replace the constant

`drm/mod.rs` line ~704: delete

```rust
const RETRY_RENDER_BUDGET: Duration = Duration::from_millis(4);
```

`clock_retry_at` (line ~769): replace

```rust
let delay = clock_retry_delay(&out.frame_clock, now_ns, RETRY_RENDER_BUDGET, safety)?;
```

with

```rust
let delay = clock_retry_delay(&out.frame_clock, now_ns, out.render_budget.budget(), safety)?;
```

## 4. Feed the estimator

Right after a paint completes and its wall time is measured (the same place `sync::render_budget`
gets `elapsed`), add:

```rust
out.render_budget.record(elapsed);
```

On a mode or refresh change, where `set_mode` is called on the clock, also call
`out.render_budget.set_bounds(Duration::from_millis(2), Duration::from_nanos(2 * interval_ns))`
with the new interval, or `out.render_budget = RenderBudget::for_vblank(new_vblank)`.

## 5. Flip path: use the 32-bit sequence

The DRM vblank sequence is `u32` and wraps. Where the flip completion is handled (the
`on_flip(seq, ts)` call site, around `drm/mod.rs` line ~2312, and `events.rs` if the event is
read there), replace a widened `on_flip(seq as u64, ts)` with:

```rust
let outcome = out.frame_clock.on_flip_u32(seq, ts_ns);
```

`on_flip_u32` unwraps the counter against the last accepted flip. Keep `on_flip` only for tests.

Optional telemetry: `out.frame_clock.drift_resyncs()` and `out.frame_clock.missed_flips()`.

## 6. Tests

`drm/mod.rs` test module at line ~3032 already imports `frame_clock::{FrameClock, Mode}`. Add
`render_budget::RenderBudget` to that import if a hook-level test is added. The pure tests in
`render_budget.rs` and `frame_clock.rs` run without DRM.

## Gate (owner runs it, not this hunk)

No cargo was run by the author of these files (rule: no cargo/git by workers). The owner must run
the crate tests once after applying the hooks.
