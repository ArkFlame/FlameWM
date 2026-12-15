# V29 hardware acceptance protocol (user-driven)

Gate E is **not executed** by the agent. This document fixes exactly what to run so the
0.2.48 baseline and the 0.2.49 candidate are compared under identical conditions, with
metrics that cannot be faked by a formatting pass or a build.

## Candidate identity

| Item | Value |
|---|---|
| Version | `0.2.49` (private candidate, no tag, not published) |
| Deb | `.target/dist/flamewm_0.2.49_amd64.deb` |
| Deb SHA256 | see the "Gate D" section of `V29-CHECKPOINT.md` (recorded per build) |
| Built in | `ubuntu:22.04` (glibc 2.35) pinned container from `packaging/target-baseline.toml` |
| Rollback | `.target/dist/flamewm_0.2.48_amd64.deb` (never rebuilt; keep its SHA256) |

Install nothing automatically. The operator decides when 0.2.49 replaces 0.2.48 on the
test machine, and keeps the 0.2.48 `.deb` for rollback.

## Rules that make the comparison valid

- Same machine, same display backend, power profile, refresh rate, driver, resolution,
  fractional scale, wallpaper/effects, game build/map, FPS cap and game settings for both
  arms. Record every one of them in the sheet; a differing row invalidates the pair.
- Run arm order ABBA (baseline, candidate, candidate, baseline) per measurement, at least
  three pairs, preferably five. Never compare across reboots or driver updates.
- Report presented frames and frame intervals, not the game's own FPS counter. A game that
  says 60 while presenting 33 ms frames is a failure, not a pass.
- Report total and per-process CPU core-seconds (compositor, shell, desktop, XWayland, the
  game), PSS from `smaps_rollup` (never summed RSS), voluntary/involuntary wakeups, GPU
  copies/busy where the driver exposes them, and p99/1% tail latency.
- Keep every raw log. `scripts/fullscreen-perf` refuses to compare fewer than five samples
  per arm and refuses mismatched declared settings; that refusal is a pass/fail gate, not
  an obstacle.

## 1. Idle desktop (5 minutes each arm)

```
scripts/measure-idle            # private Xvfb + release FlameWM; prints steady-state CPU/PSS/wakeups
```
Record: total CPU core-seconds, PSS, voluntary/nonvoluntary context switches, wakeups, and
whether memory still grows after warm-up.

## 2. Marquee / hover latency (paired p99, private display)

```
scripts/perf/matched-latency --base <0.2.48-bin-dir> --cand <0.2.49-bin-dir> --pairs 5 \
    --out .agents/runtime/v29/hw/matched-latency
```
Primary metric is the summed p99 of `input_dispatch + dispatch_scene + scene_flip`; the
harness validates XTest timing, motion count, injection bracketing, profiler tick spacing
and that the compositor saw the pointer motion. NA never counts as zero.

This covers the original complaints: 1 s taskbar/tray crossing stalls, same-target work,
ghost pixels and full-scene recapture.

## 3. Fullscreen gaming versus side-by-side composition

```
scripts/fullscreen-perf run --label base-... --pids compositor=<pid>,xwayland=<pid>,shell=<pid> \
    --workload tf2 --resolution 1280x800 --backend x11 --samples 5
scripts/fullscreen-perf run --label cand-...
scripts/fullscreen-perf compare base-... cand-...
```
Run once with the game truly fullscreen (direct scanout path) and once side-by-side with
widgets visible (composition path). They are different mechanisms and are never merged
into one number. Record for each: presented FPS, frame-interval p50/p95/p99, missed flips,
1% lows, WM/XWayland/core CPU share, and whether scanout was entered (the compositor logs
the scanout exit reason; an unexpected exit reason is a finding).

## 4. Fullscreen controls and Alt+Tab

```
scripts/fullscreen-frames --mode fullscreen --size 1280x800 --out .agents/runtime/v29/hw/frames
scripts/fullscreen-frames --mode or --out .agents/runtime/v29/hw/frames-or
```
Asserts the Alt+Enter toggle, borderless decoration-free presentation, workarea snap, the
Alt+Tab switcher appearing over the game, cursor/relative-lock release on Desktop, and no
yellow gaps, from saved PNGs rather than from logs.

## 5. Restore and safety checks

- GameMode: enable it, focus/unfocus the game, disable it, and kill the compositor while a
  helper holds a lease; the helper weight and any quota must return to its pre-candidate
  value (journal-before-mutation makes the restore auditable). Protected/unknown/shared
  scopes must fail open and quotas stay off unless enabled.
- Audio: drag a slider fast and confirm the thumb follows immediately, the final value is
  the backend ack, and a late ack never rewinds the newest position.
- Session/lock: logout, login, lock, unlock and suspend/resume on both X11 and Wayland; the
  lock must be fail-closed and no child process may be orphaned.
- Privacy: PipeWire capture path, clipboard bytes, and screenshot consent behave as
  documented; unsupported capture stays fail-closed.

## 6. Result sheet

Record per row: metric, baseline value, candidate value, delta, verdict, and the raw log
path. Mark each row `hardware-verified` only when both arms ran on the same machine under
the same declared settings in this session. Anything else stays `unverified`.

Public stable release requires every P0 row to be hardware-verified and explicitly
approved; a private candidate with unverified rows is not a release.
