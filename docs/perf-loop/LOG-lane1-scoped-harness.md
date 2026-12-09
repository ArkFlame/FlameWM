# Lane 1 — scoped 1-second perf harness (2026-12-07)

## Harness

- `scripts/perf/scoped-scenarios` — one private Xvfb + nested winit compositor, scenarios
  `idle|pointer|marquee|x11-content|window-move|glass-on|glass-off`, profiler
  `FLAMEWM_PROFILE_COMPOSE=1` one-second ticks + per-PID `/proc` utime/stime and ctxt deltas.
  Writes `compositor.log`, `client.log`, `environment.txt`, `pid-cpu.txt`, `summary.md`,
  `profiles/*.profile.log` under `--out`. No cargo build, no sudo, no host process signalled.
- `scripts/perf-compose` — repaired zero-length window: the old `read -t N <> <(:)` hit EOF in
  ~10 ms; now a FIFO is held read-write. Measured `elapsed_ms=1069` for `perf-compose PID 1`.
- `scripts/compose-scenario` (read-only) patterns reused: FIFO pause, XWayland display discovery,
  busiest-eligible-tick parsing, 60 s-anchored first tick exclusion.

## Commands and exits (all real, current staged 0.2.13 binaries)

```
bash -n scripts/perf/scoped-scenarios scripts/perf-compose            exit=0
scripts/perf/scoped-scenarios --scenario x11-content --samples 3 --out docs/perf-loop/evidence/final-x11-content   exit=0
scripts/perf/scoped-scenarios --scenario pointer      --samples 3 --out docs/perf-loop/evidence/final-pointer      exit=0
scripts/perf/scoped-scenarios --scenario glass-off    --samples 3 --out docs/perf-loop/evidence/final-glass-off    exit=0
scripts/perf/scoped-scenarios --scenario window-move  --samples 1 --out docs/perf-loop/evidence/final-window-move  exit=0
scripts/perf/scoped-scenarios --scenario marquee      --out docs/perf-loop/evidence/final-marquee                  exit=3 (MARQUEE-UNDRIVABLE)
scripts/perf-compose <cpu-spinner-pid> 1                                                                           exit=0, 1069 ms window
```

## Environment

Ubuntu 26.10, Linux 7.3.0-11-generic x86_64, 11th Gen Intel i5-11400H, private Xvfb 1600x900x24,
nested winit compositor, llvmpipe software GL, Xwayland `:2`, 3 sampled seconds per run.
Binary: `.target/stage/flamewm-0.2.13/usr/bin/flamewm-wayland`
sha256 `0b399e2d70bcca85b12a0d5bfa11869d557f81c1ff5ab2c39465a144773d5d4a`;
terminal `flamewm-terminal` from the same stage. Commit `cf5ec213`.
Full captured environment: each `evidence/final-*/environment.txt`.

## Measured composition (shares of the busiest eligible 1 s tick, not absolute CPU)

| Scenario | Top 3 shares (self wall) |
| --- | --- |
| x11-content (terminal PTY bursts) | `render` 6.0%, `wait` 94.0%, `wayland`/`flush` 0.0% |
| glass-off (same feed + blur-zero settings) | `render` 9.7%, `wait` 90.2%, `wayland`/`flush` 0.0% |
| pointer (scripted motion, no client) | `wait` 100.0%, `flush` 0.0%; no subsystem above noise |
| window-move (no DRAG_FROM) | `wait` 100.0%, `flush` 0.0%; no drag was started |

Per-PID deltas over the same 3 s, x11-content: compositor 17 ticks / 71 ctxt, terminal
58 ticks / 344 ctxt (77% / 23% of sampled process ticks). `final-x11-content/pid-cpu.txt`
holds raw before/after rows. No `COUNTERS:` rows appeared in these ticks: zero CounterPoint
increments were recorded, so no input/layout/blur counter share is claimed.

Category mapping: `render` covers raster+damage+copy inseparably; `wayland`/`xwayland` cover
client dispatch/copy; `wait` is the parked loop. No measured layout or blur share; no gain claimed.

## Raw evidence

`docs/perf-loop/evidence/final-{x11-content,pointer,glass-off,window-move,marquee}/`
(compositor.log, client.log, environment.txt, pid-cpu.txt, summary.md, profiles/).

## Caveats / unresolved blockers

- Private Xvfb + nested winit pacing differs from the live DRM session; frame callbacks are
  starved, so most ticks are `wait`. An idle-looking tick is not evidence that a path is free.
- `FLAMEWM_WAYLAND_SCRIPT_MOVE` calls `state.on_motion` directly, bypassing the backend input
  span and `pointer_stats`; pointer-only input share is 0 by construction, not a measurement.
- Marquee was previously blocked by the missing XTest driver; resolved by the repository-owned
  helper in the section below (supersedes the old `MARQUEE-UNDRIVABLE` exit 3 result).
- Window move/resize needs a titlebar coordinate (`DRAG_FROM`/`DRAG_TO`); without it the
  scripted drag is not armed and the scenario is parked.
- Glass on/off writes `settings.toml` (`glassBlurPx`, `surfaceBlur`) into an isolated config dir;
  the shell's applied style was not independently confirmed, so no blur-share comparison.
- Profiler's first report uses the 10 s minimum interval; the harness waits past it and
  selects the busiest later tick. Samples vary (13.3%, 6.0%, 9.7%) with feed pacing/llvmpipe;
  distributions, not a single best run, must drive any later decision.

## Marquee: repository-owned XTest helper and 3 one-second samples (2026-12-07, continued lane)

`scripts/perf/xinject_drag.c` is a documented port of the visual agent's private
`.agents/runtime/perf-visual/xinject_drag.c` with a `marquee` mode: one held left-button
drag sweeping an expanding/shrinking ellipse across the icon-grid box, with rapid
reversal every 12 motions and 8 ms steps. `scripts/perf/build-input-helper` compiles it
locally with `cc -lXtst -lX11 -lm`; the artifact stays at
`scripts/perf/.build/xinject_drag` and is never installed or pointed at a host display.
`scripts/perf/README-input-helper.md` documents both. `scripts/perf/scoped-scenarios`
now builds/uses the helper for `marquee`, launches `flamewm-desktop` on the compositor's
private XWayland so the drag crosses real icons, and records the helper's absolute work
counters plus the desktop client's profiler window in each summary.

Commands (current staged 0.2.13 binaries; no cargo, no sudo, no commits):

```
scripts/perf/build-input-helper --force                                      exit=0
bash -n scripts/perf/scoped-scenarios scripts/perf/build-input-helper        exit=0
scripts/perf/scoped-scenarios --scenario marquee --samples 3 --out docs/perf-loop/evidence/marquee-1s-s1   exit=0
scripts/perf/scoped-scenarios --scenario marquee --samples 3 --out docs/perf-loop/evidence/marquee-1s-s2   exit=0
scripts/perf/scoped-scenarios --scenario marquee --samples 3 --out docs/perf-loop/evidence/marquee-1s-s3   exit=0
```

Environment: private Xvfb 1600x900x24, nested winit compositor on llvmpipe, Xwayland `:2`,
staged `.target/stage/flamewm-0.2.13/usr/bin/{flamewm-wayland,flamewm-desktop}`;
helper sha256 `79ce291b4c5a6933525bd22cbd96e3d244fd9d01c734b117559283734298c8ea`.
Each `evidence/marquee-1s-sN/` holds compositor.log, desktop.log, client.log, xtest.log,
environment.txt, pid-cpu.txt, summary.md and profiles/.

Compositor `FLAMEWM_PROFILE_COMPOSE` shares of the busiest eligible 1 s tick
(self wall; not absolute CPU):

| Sample | render (raster+damage+copy) | wayland | flush | wait |
| --- | --- | --- | --- | --- |
| s1 | 33.4% | 0.6% | 0.2% | 65.8% |
| s2 | 42.5% | 0.5% | 0.2% | 56.7% |
| s3 | 55.9% | 0.6% | 0.4% | 43.1% |

Top three avoidable contributors are stable across all three samples in the order
`wmwayland.dispatch.render` >> `wmwayland.dispatch.wayland` > `wmwayland.dispatch.flush`;
the compositor recorded no non-zero `COUNTERS:` rows, so no compositor CounterPoint
share is claimed. Absolute work counters from the helper: 121/119/116 motions,
10/9/9 reversals, 5/4/4 sweeps, planned 1000 ms, elapsed 1005/1003/1004 ms.

The desktop client's own profiler window is 10 s (minimum interval, startup included),
not the 1 s tick. Its CounterPoint values in s1 were `desktop.selection.visible=92`,
`desktop.selection.begin=1`, `desktop.render.sync=3` (s2: 61/1/3, s3: 46/1/3), proving
the held-button drag actually drove marquee selection across the icon grid. Its
10 s composition ranks `icon.resolve.semantic` 6.2%/6.6%/4.1%, `icon.queue.wait`
1.3%/1.6%/- and `render.draw` -/-/1.1% next; the large `wait` remainder includes startup.
Per-PID CPU deltas over the same 3 s windows: s1 compositor 6 ticks/61 ctxt and
desktop 1 tick/23 ctxt; s2 4/29 and 0/16; s3 5/25 and 0/28. Raw rows are in each
`pid-cpu.txt`. No gain is claimed; render share varies 33-56% with private-Xvfb pacing.

Remaining limitations: nested winit still starves frame callbacks, so `wait` is a
pacing artifact rather than proof the path is free; `render` cannot be split into
raster/damage/copy inside that one span; the desktop composition window is 10 s and
includes icon startup; no live DRM/GL driver telemetry or host desktop was touched.
