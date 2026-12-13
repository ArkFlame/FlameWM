# V24 Checkpoint

BASE bac1497a3 (0.2.48) · V23 start 8661a7774 · HEAD at V24 recovery 3895f5fda, now ce0409f82+
MODELS: Luna openai/gpt-6-luna + Ember opencode-go/muse-ember-1.1-free only; 5+5 target.
Rules: ABSOLUTE SOURCE ONLY. All commits UNBUILT/UNTESTED.

## Push blockers fixed (source)
1b438a3: tray_host.rs let-chain rewritten nested-if (shell crate edition 2021);
rustfmt system.rs + control-dbus lib.rs (2024).
PUSH RESULT: succeeded — `bac1497a3..0400ad5fc main -> main` (exit 0, real
output). Guard fixes along the way: 4ce1b8bb4 full-range rustfmt, 0400ad5fc
ARCHITECTURE_EXCEPTIONS entry for settings set_focus_node false positive.
Local HEAD after push: 0400ad5fc + later V24 commits.
PUSH 2: succeeded — `0400ad5fc..8d181a95e main -> main` (exit 0). Remote now
at 8d181a95e; local HEAD ahead by checkpoint commit only.
PUSH 3: succeeded — `8d181a95e..ee7d360ea main -> main` (exit 0).
PUSH 4: succeeded — `ee7d360ea..53539af61 main -> main` (exit 0).
PUSH 5: succeeded — `53539af61..7aaadb314 main -> main` (exit 0).
PUSH 6: succeeded — `7aaadb314..6abef3427 main -> main` (exit 0).
PUSH 7-10: succeeded through `e81646f` (status parity, gamma LUT reset).
PUSH 11-14: succeeded through `02159b8` (status parity, matches_needle,
solid connector keys; note plain `rustfmt` without --edition breaks guard
import ordering — always pass edition).
PUSH 15-18: succeeded through `a38efe0` (audio paging, solid LRU stamps).
PUSH 19-24: succeeded through `73d0db4`. NOTE: b9405f6 referenced missing
idle_ever_fired field (compile break + wake never runs); fixed 6398d5d with
set/clear lifecycle.
PUSH 25-27: succeeded through `576ed85`.
PUSH 28-29: succeeded through `842dd1f` (sigma folds, power lifecycle).
PUSH 30-32: succeeded through `0ab48d9` (launcher recents saver, idle rearm).
PUSH 33-35: succeeded through `3a7220a` (saver drain, idle deadline origin,
durable recents save).
PUSH 36-37: succeeded through `6a31c65` (bounded recents load, escaped ids).
PUSH 38-39: succeeded through `c56ad8d` (recents save sync, load cap).
PUSH 40-43: succeeded through `2661bcc` (recents load/bounds, UPower idempotent).
PUSH 44-45: succeeded through `2ef721f` (GetAll timeout, trimmed cache key).
PUSH 46-47: succeeded through `e6b3cff` (trim equivalence, finder trim reuse).
PUSH 48-51: succeeded through `9e83139` (match-rule pinning, finder keys).
PUSH 52-55: succeeded through `32f1efa` (finder narrows, NM path pins).
PUSH 56-59: succeeded through `efa1b27` (watch deadline, UPower owner recovery).
PUSH 60-63: succeeded through `4b9c044` (watch poll/batch/rebuild convergence).
PUSH 64-67: succeeded through `28d1fdb` (watch sort/rewatch diff, power cap).
PUSH 68-78: succeeded through `90116eb` (battery visibility/time, watch wd/ENOSPC).
PUSH 68-73: succeeded through `327c24c` (battery visibility, watch wd retire).
PUSH 74-81: succeeded through `df44518` (time passthrough, retire errnos, cache skip).
PUSH 74-76: succeeded through `f00ec06` (time passthrough/gating, retire errnos).
PUSH 77-87: succeeded through `27c44df` (watch, build publish/staging).
PUSH 77-84: succeeded through `f36d389` (watch, build tree recursion, publish).
PUSH 85-94: succeeded through `b83274d` (build staging/publish, canonical overlap).
PUSH 95-97: succeeded through `c498c87` (tokens.css, secondary css, lock rerun).
PUSH 95-96: succeeded through `6576ef6` (settings tokens, desktop secondary css).
PUSH 85-89: succeeded through `ab8b09c` (broken symlinks, build publish).
PUSH 95: succeeded through `f97d57f` (settings tokens.css rerun tracking).
PUSH 90-92: succeeded through `0748e64` (build errors, dest collision).
PUSH 68-69: succeeded through `aae1c99` (battery visibility doc, watch stat/bind).
PUSH 70: succeeded through `4c3f54f` (UPower pending-state mapping).
PUSH 64-65: succeeded through `2db04c2` (watch sort, finder/power audits).
PUSH 60: succeeded through `f5a6e32` (watch poll-until-deadline).
PUSH 56-57: succeeded through `34cf1ae` (finder index bound).
Deferred fixture: power.rs test_provider needs pending_get_all_since.
Deferred fixture: bluetooth.rs:1138-1153 asserts MATCH_OBJECTS payload (now path-pinned).
Deferred fixture: power.rs mapping tests expect raw 5/6 Unknown (now Charging/Discharging).
Deferred fixture: battery_popup_tests compiled-doc test should assert both battery-time nodes present (Some("") when no estimate; time_text None → empty).

## V24 active lanes (first pool)
Ember: A retained task cells typed per-document key (replaces 443e281 global u64
hash in app/panels.rs), G07 2021 let-chain sweep in shell crate, C02/C06 network
adapter per-row (projection/network.rs + network.html), I Explorer marquee
(crates/flamewm-explorer app/marquee+input), E tray/menu lifecycle (shell app/tray.rs + startup tooltip section read-only others).
Luna: F DRM pipeline (wm-wayland/src/drm/**), H Task Manager row pool
(task-manager app/lib + ui/task-manager), J Terminal dirty rows
(flamewm-terminal app/screen), D XWayland scoped damage contract
(wm-wayland state/redraw.rs + scene.rs), C03 BT discovery lease popup lifecycle
(shell quick_controls bluetooth projection/host files).

## Reconciled V23 outstanding
119 landed 025d029 · 120 landed 443e281 (hash — V24-A reworks to typed key) ·
126 landed 4e15a0e docs · 127 no-gap · 128 landed 582853b bound.

## Deferred fixtures (do not edit tests)
TM app/tests.rs:164,175 · NM tests.rs:212 · network projection tests :521,:1287,:1298 (historical lines).

## Ready queue (20+)
H01 typed task key · H02 same-target no-op proof · H04 disjoint dedup planner→painter ·
C01 NM teardown unify vanish/replacement · C04 BT pairing cancel · C05 airplane ack ·
C07 mixer final ack shell side · A01 TM overscan pool · A02 PID identity audit ·
A04 marquee outline damage · A08 terminal selection offsets · A11 imageviewer thumb
identity · G01 DRM fence/flip · G02 scanout eligibility · G05 GameMode leases ·
G08 DTO/wire completeness for SetBluetoothDiscovering · G09 push guard re-attempt
once after format fixes · Explorer metadata generation · Finder async index ·
Settings percent ack · Start session keyboard focus ring distinction.
