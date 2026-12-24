# Client-side scoped composition bench (shell, desktop, explorer, UI renderer)

Tool: `scripts/perf/shell-bench` (registered `@exec` in `packaging/source-manifest.txt`).
Method: one scenario = private Xvfb + nested winit `flamewm-wayland` + the client(s) under
test, a scripted XTest input action, then ONE 1 s sample. Shares come from the existing
`scripts/perf-compose` (per-thread CPU ticks), wakeups from voluntary + nonvoluntary
context-switch deltas, and profiler dumps from `FLAMEWM_PROFILE=1`. The whole run executes
inside `bwrap` (read-only root, tmpfs `/tmp`, private pid/net/ipc namespaces, private
HOME/XDG_*, no DBUS, no host DISPLAY). Release binaries from this branch
(`CARGO_TARGET_DIR=/home/linsaftw/.cache/cargo-target-bs`); nothing is built by the bench.

Evidence: `docs/perf/evidence/shell-bench-final/` (`summary.txt`, `<scenario>.txt`,
`profiles/`, `logs/`). One full run of all nine scenarios, with the reviewed script.

## Ranked hot spots (final run)

Shares are of each scenario's sampled total. Only scenarios with total CPU >= 50 ms are ranked.

| rank | scenario | where | share | CPU ms in 1 s | damage area | suggested fix |
|---|---|---|---|---|---|---|
| 1 | explorer-scroll | compositor `llvmpipe-*` worker threads (software GL) | 62.7% | 1141 | not measured | Find what the software GL draws per scroll step: the render pass at `crates/flamewm-wm-wayland/src/render/mod.rs:1898` (see 2). |
| 2 | desktop-select | compositor `llvmpipe-*` worker threads | 56.7% | 96 | not measured | Same render path as 1; a marquee drag should damage only the marquee rect. |
| 3 | explorer-scroll | `flamewm-explorer` | 25.3% | 460 | not measured | Scroll path in the explorer UI: profile before changing. |
| 4 | explorer-scroll | compositor `flamewm-wayland` main thread | 8.2% | 148 | not measured | Dispatch/input work, small. |
| 5 | desktop-select | `flamewm-desktop` | 5.9% | 10 | not measured | Small; no action. |

Compositor share of render (profiler, explorer-scroll): `wmwayland.dispatch.render` is
41% of wall time in the sample (4 renders, 410 ms wall, 334 ms CPU, worst single render
268 ms CPU, 2 of 4 over 16 ms). The span is the whole render pass
(`crates/flamewm-wm-wayland/src/render/mod.rs:1898`, `let _span = crate::profile::render();`),
so it does not yet say which step inside the pass costs the time.

Wakeups (context switches per second, compositor): desktop-select 3858, explorer-scroll 7701,
shell-hover 1428, idle 2-7. Client explorer-scroll 3447/s. Under input the compositor wakes
thousands of times a second. Suggested first check: coalesce pointer motion to one wake per
frame (the profiler already counts `motion_events_s` vs `motion_applied_s` in
`FLAMEWM-WAYLAND-POINTER`).

## Variance (read before acting)

Three earlier full or partial runs of explorer-scroll gave compositor CPU of 110, 180 and
1360 ms and explorer 10 to 460 ms. The ranking (compositor render above explorer) held in
every run, but the magnitudes did not. Take each share as one noisy sample. Rerun 3x and
compare medians before acting on a share below about 20%.

## What the numbers do not show

- **Software GL.** The nested compositor renders with `llvmpipe` (software) on this machine,
  so the render shares are software rasterization, not the GPU path of a real DRM session.
  Use them for ranking, not for absolute frame cost.
- **Shell start menu and search typing: no activity.** The start-button position is a guess
  (`START_XY`, default: left edge, taskbar height). The click reached the nested window
  (`logs/shell-start.input.log`), but nothing was drawn, and the keyboard search needs focus
  that was not verified. Calibrate with a screenshot before trusting these rows.
- **Idle and low-signal scenarios** (shell-idle, desktop-idle, explorer-idle, session-idle,
  shell-hover, shell-start, shell-search): total CPU under 50 ms in the 1 s window. They are
  listed in `summary.txt` as excluded; their per-process rows are tick noise.
- **Not covered yet:** clock tick, window title change, desktop wallpaper, static desktop
  icons, layout / text shaping / paint split, and damage size. The profiler reports only the
  render total for the compositor.
- **Profiler CPU totals disagree with the tick counters.** The compositor dump's
  `PROCESS cpu_total` is 0.00 ms while its span `total_cpu` is 334 ms. Treat span CPU as
  relative only until the profiler's CPU clock is checked.
- **Profiler overhead is inside the sample.** Each scenario runs with `FLAMEWM_PROFILE=1` and
  a 1 s dump interval, so the shares include profiler work.
- **Summed CPU can exceed 1 s.** `cpu_ms` sums all threads in the sample, so the renderer's
  worker pool can exceed 1000 ms in a 1 s window.
- **Xvfb needs host device nodes.** Inside bwrap, `/dev` is bound from the host, because the
  minimal `--dev` segfaults in the NVIDIA EGL probe. The display and session bus are still
  isolated. The sandbox runs Xvfb as root in a user namespace (`--uid 0`), because Xvfb refuses
  a non-root X socket dir.

## How to run

```
CARGO_TARGET_DIR=/home/linsaftw/.cache/cargo-target-bs nice -n 19 cargo build --release -j3 \
  -p flamewm-wm-wayland -p flamewm-shell -p flamewm-desktop -p flamewm-explorer \
  -p flamewm-terminal -p flamewm-task-manager
CARGO_TARGET_DIR=/home/linsaftw/.cache/cargo-target-bs scripts/perf/shell-bench \
  [--scenario explorer-scroll]... [--out DIR]
```

`--list` prints the scenarios. Output: `DIR/summary.txt` (ranked hot spots, grouped by thread
name, low-signal scenarios excluded), `DIR/<scenario>.txt` (per-process ticks, shares,
wakeups), `DIR/profiles/`, `DIR/logs/` (compositor, client, XTest input, compose stderr).

## Next units

1. Calibrate the shell start-button and taskbar coordinates from a screenshot of the nested window.
2. Split `render/mod.rs:1898` into layout / text / paint / damage / flip sub-spans, then rerun `explorer-scroll` and `desktop-select`.
3. Rerun all scenarios 3x; report medians per scenario.
4. Add `clock-tick` and `title-change` scenarios.
