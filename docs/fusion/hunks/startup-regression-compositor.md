# Startup regression hunt: flamewm-wm-wayland 4c3e83d09 (0.2.35, worked) to HEAD 2d2b12d5c

Read-only review. No cargo, no edits. Evidence is static diff reading; nothing was run.
Note: HEAD is 2d2b12d5c (after 6a2f66717), so this covers 6a2f66717 plus one rustfmt commit.

## Ranked suspects

1. **Watchdog abort during first loop iterations** (`src/watchdog.rs:17,105-140`, `src/main.rs` ~10646-10655).
   New thread aborts the process when the loop heartbeat is older than 8 s (`DEFAULT_LIMIT_MS`). Beats start only
   inside `event_loop.run`. A first-output or first-frame stall over 8 s on an iGPU kills the session with no
   visible error. Check stderr for `flamewm-watchdog` or `frozen` lines before anything else.
   Minimal fix: `watchdog.rs:17` `DEFAULT_LIMIT_MS = 30_000`, or call `watchdog::set_suspended(true)` before the loop and clear it after the first `stage=presented`.

2. **Output power registration on first output** (`src/drm/outputs.rs:368-371`, `power_capability` 10-25).
   `register` plus `init_output_power_global` run on every output's success path. Probes use `get_properties`/`get_property`
   with `.ok()?`, so no panic. Risk is low: a missing `DPMS` and `ACTIVE` gives `Capability::None`, and the global is skipped.
   Only a DRM property read that hangs would matter. Fix if suspected: none needed; gate with `if capability != None` (already implied).

3. **Startup globals and init order** (`src/state/mod.rs:714-716`, `src/handlers.rs:1546,1636`, `src/protocols/idle_notify.rs:28`).
   Checked for duplicates: each of tearing, security-context, idle-notify, pointer-warp and output-power is created once
   (output-power is idempotent via `global.is_some()`). No `?` or `unwrap` on these paths. Cleared, not the cause.

4. **Idle timer armed at construction** (`src/state/mod.rs` ~20309, `src/drm/outputs.rs:116-134`).
   Runs `loop_handle.insert_source` in `State::new` with the default `idleDisplayOffMinutes`. Non-zero default would
   DPMS-off after N minutes, not at startup. Cleared unless the default is 0-minute, which disables it.

5. **Work area recompute** (`src/state/mod.rs:1692-1701`, `src/output_layout.rs:303-334`).
   Clamped with i64 and `saturate`. No panic path. Cleared.

## Cleared (not executed at startup or no fault found)
- `drm/allocator.rs`: pure; `init.rs:127-134` only adds an `eprintln!` (`display_only`, `for_selection`).
- `drm/scaling.rs`, `drm/pacing.rs`: `#![allow(dead_code)]`, not called.
- `drm/mod.rs` scanout and callback changes: only run per frame; `control` is an `Option` read with `is_some_and`.

## Next step for the user
Send the stderr of the failed start, specifically the `gpu_role`, `output ... WxH` and any `flamewm-watchdog` line.
A run with `FLAMEWM_WATCHDOG_MS=0` that succeeds confirms suspect 1.
