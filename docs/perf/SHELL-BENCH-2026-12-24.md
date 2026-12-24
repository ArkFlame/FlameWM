# Client-side scoped composition bench (shell, desktop, explorer, UI renderer)

Tool: `scripts/perf/shell-bench` (registered `@exec` in `packaging/source-manifest.txt`).
Method: one scenario = private Xvfb + nested winit `flamewm-wayland` + the client(s) under
test, a scripted XTest input action, then ONE 1 s sample. Shares come from the existing
`scripts/perf-compose` (per-thread CPU ticks), wakeups from voluntary + nonvoluntary
context-switch deltas, and profiler dumps from `FLAMEWM_PROFILE=1`. The whole run executes
inside `bwrap` (read-only root, tmpfs `/tmp`, private pid/net/ipc namespaces, private
HOME/XDG_*, no DBUS, no host DISPLAY). Only release binaries are used; nothing is built.

Status: **provisional**. The numbers below come from the release binaries at
`/home/linsaftw/.cache/cargo-target-j65/release`, which predate this branch, and the machine
was shared with a concurrent cargo build. Re-measurement with the branch's own release build
(`CARGO_TARGET_DIR=/home/linsaftw/.cache/cargo-target-bs`) is the next step, see below.
Evidence: `docs/perf/evidence/shell-bench-j65-smoke/` (`<scenario>.txt`, `summary.txt`,
`profiles/`, `logs/`).

## What was measured (1 s sample, j65 binaries)

| scenario | compositor CPU ms (share) | client CPU ms (share) | compositor wakeups/s | client wakeups/s | read |
|---|---|---|---|---|---|
| explorer-scroll (15 wheel clicks) | 110 (91.7%) | explorer 10 (8.3%) | 531 | 24 | real load |
| desktop-select (marquee drag) | 10 (100%) | desktop 0 | 273 | 7 | real but tiny |
| shell-hover (taskbar sweep) | 10 (100%) | shell 0 | 139 | 3 | near idle |
| shell-start (click at 26,625) | 0 | shell 0 | 0 | 0 | **no activity: menu did not open** |
| shell-search (start + "term") | 0 | shell 0 | 0 | 0 | **no activity** |
| shell-idle / desktop-idle / explorer-idle / session-idle | 0 | 0 | 0-2 | 0-3 | idle, 0 ticks in 1 s |

Idle rows at 0 ticks are real (a 1 s window of an idle process), not a harness fault.

## Ranked hot spots (measured)

1. **Compositor render pass during explorer scroll: 92% of the sampled second.**
   `wmwayland.dispatch.render`: 5 renders in 1 s, 363 ms wall, 312 ms CPU, one render at
   246 ms CPU (over 16 ms in 2 of 5). Span is at `crates/flamewm-wm-wayland/src/render/mod.rs:1898`
   (`let _span = crate::profile::render();`), which covers the whole render pass, so the
   span is too coarse to point at the callee yet. Suggested next step: split that span into
   layout, text, paint, and damage/flip sub-spans, then re-run `explorer-scroll`.
   Damage area is not yet reported by the harness.
2. **Compositor wakeups during pointer/selection input: 273-531 context switches/s**
   (`desktop-select`, `explorer-scroll`) against 0 when idle. Suggested fix: coalesce input
   motion into one frame per vblank; the profiler already counts `motion_events_s` vs
   `motion_applied_s` in `FLAMEWM-WAYLAND-POINTER`. Confirm that ratio on the branch build.
3. **Explorer scroll client: 10 ms per second (8%)**, 24 wakeups/s. Small, but it is the
   only client-side cost measured with a real action.

## Not established by this run

- **Shell start menu and search typing: no activity.** The start-button position is a guess
  (`START_XY`, default: left edge, taskbar height). The click reached the nested window
  (`logs/shell-start.input.log`), but nothing was drawn. Either the coordinate is wrong or
  the menu needs a different trigger. Calibrate with a screenshot before trusting these rows.
- **Clock tick, window title change, desktop wallpaper, desktop icons (static):** no scenario
  yet. Clock/title need a client action; wallpaper needs a settings change.
- **Layout, text shaping, paint, damage size:** the profiler dumps do not split these out in
  the render span. Only the render total is reported.
- **Profiler CPU totals disagree with the tick counters.** `PROCESS cpu_total=0.00ms` in the
  compositor dump, while its span `total_cpu` is 312 ms and the tick delta is 110 ms.
  Treat span CPU as relative only until the profiler's CPU clock is checked.
- **Profiler overhead is inside the sample.** Each scenario runs with `FLAMEWM_PROFILE=1`
  and a 1 s dump interval, so the shares include profiler work.
- **One sample per scenario.** No repeats, no variance. Rerun 3x before acting on a share
  under 20%.
- **Xvfb needs NVIDIA device nodes.** Inside bwrap, `/dev` is bound from the host (the minimal
  `--dev` segfaults in the EGL probe). The display and session bus are still isolated.

## How to run

```
CARGO_TARGET_DIR=/home/linsaftw/.cache/cargo-target-bs nice -n 19 cargo build --release -j3 \
  -p flamewm-wm-wayland -p flamewm-shell -p flamewm-desktop -p flamewm-explorer \
  -p flamewm-terminal -p flamewm-task-manager
CARGO_TARGET_DIR=/home/linsaftw/.cache/cargo-target-bs scripts/perf/shell-bench \
  [--scenario explorer-scroll]... [--out DIR]
```

`--list` prints the scenarios. Output: `DIR/summary.txt` (ranked hot spots, global share of
each scenario's sample), `DIR/<scenario>.txt`, `DIR/profiles/`, `DIR/logs/`.

## Next units

1. Calibrate shell start-button and taskbar coordinates from a screenshot of the nested window.
2. Split `render/mod.rs:1898` into layout / text / paint / damage / flip sub-spans; re-run `explorer-scroll`.
3. Run all scenarios 3x with the branch build; report the median share per scenario.
4. Add `clock-tick` (wait for a minute boundary, or read the clock timer) and `title-change`.
