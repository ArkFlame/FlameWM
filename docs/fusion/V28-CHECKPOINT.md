# FlameWM V0.0.28 checkpoint

## Identity
- Root `/run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender`, branch `main`.
- HEAD at V28 start: `fe6e6fad7`, 0 ahead of origin (push through `fe6e6fad7` verified EXIT:0).
- Release baseline `0.2.48` intact; no version change.
- Model policy: default configured subagent model; every call omits the model argument.

## Live workers (retained from the V27 launch cohort; not restarted)
| Lane | Brief | Session ID |
|---|---|---|
| 01 P0 | Open With chooser end-to-end (Explorer mime/menus/projection + chooser templates) | ses_d8a7ad632ffe7iiJWJtE50Tg8w |
| 02 P0 | O02 MIME resolver/writer backend (settings-core xdg_applications + applications opener) | ses_d8a7ad61effejuAnJTU4p82riF |
| 05 | U01 Start geometry authority (async_projection/start_view + shell-core popup) | ses_d8a7ad61dffeA7tCkap9qGblx0 |
| 03 P0 | G01 Wayland frame ownership (drm/mod + render/mod + state/redraw) | ses_d8a7ad607ffeQAsAMWBHyDoL6F |
| 07 | C01 X11 event lifecycle (wm/events + window_ops + runtime/mod) | ses_d8a7ad606ffeXL88ATEeOYVl57 |
| 08 | R01 raster residency (image-core decode_cache + imageviewer decode) | ses_d8a7ad5faffetUkZH606Jh01Ao |
| 09 | G07 session ownership (session-core lib + lock run/tick) | ses_d8a7ad5d2ffeboLNQOMjPs3qsf |
| 09/08 | H07 control pending maps (control_actions + control-core mutations + control-dbus queue) | ses_d8a7ad5d1ffeu4spT7HDSXqxJt |
| 05/10 | U07 Start selection UX (app/start_view + projection/start) | ses_d8a7ad5acffe2xCqGKiuvgKJPg |
| 10 | D01 Task Manager viewport/sampling (TM app.rs + model.rs) | ses_d8a7a879fffe8KiUby5Fg0DwT2 |

## Retired / already closed (do not replay)
- Q05 pending IDs balanced; Q06 outcome queues have per-process consumers; Q07 five-slot popup surfaces; E05/E05b PipeWire crate is a pure codec; O01 equal-size setter no-ops.
- TIM1/TIM2/TIM3 timer work landed earlier (`699cee2`, `294e454`, `ac25b45`).
- V26 deferred fixture debt: 12 verified items / 30 sites, recorded in `docs/fusion/V26-CHECKPOINT.md` (authority `202fe8677`).

## Current local state
- One in-flight shell edit from a live worker; no unowned dirty paths claimed.
- All changes UNBUILT/UNTESTED. Source-only phase: no build/test/run evidence exists.

## Limits
- No measured CPU/RAM/FPS claims. Runtime validation deferred to an authorized phase.

## Ownership note (V28 wave 2)
- P0c (chooser scrollbar) and B02 (fact window) were both granted crates/flamewm-explorer/src/app/projection.rs: one-writer violation by the parent. Both diffs are in the tree; commit 1e0142f2d contains the combined hunk and is not rustfmt-clean. Reconcile and format projection.rs only after P0c returns (do not edit while it runs).
- Second one-writer violation: OW-FIX (ses_d8a6531daffe...) and F05a (ses_d8a661fe6ffe...) were both granted explorer input.rs + menus.rs. F05a edits are on disk but NOT committed; reconcile both diffs after OW-FIX returns, then rustfmt --edition 2024 and commit once.
