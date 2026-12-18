# V34 checkpoint (campaign ID, not an app version). SOURCE-REVIEWED / UNBUILT / UNTESTED

Phase: land-without-build. No builds, tests, lint, benchmarks or app runs; no push (pre-push hook runs `cargo fmt --check` and `tools/architecture_guard.py`, both prohibited). Push blocker recorded; commits stay local.

## Start state (recovered live)
HEAD `44693d119`, 550 commits ahead of `origin/main`, nothing pushed. Dirty: only the two untracked user files (`2026-12-07-113358-local-command-caveat...txt`, `FLAMEWM_V0.0.21_UI_REFERENCE.html`), untouched. V33 history: `docs/fusion/V33-CHECKPOINT.md` (cohorts to 171). Launch-stall scout (V33 cohort 169) exists and was inspected.

## Providers
Tier 1 (CommandCode DeepSeek V4.1 Flash): weekly quota, resets 2026-12-22T12:03Z. Tier 2 `opencode/subq-savant-1.4-free`: available (PONG probes). Tier 3, 4: not needed yet.

## Workers (read-only scouts, no write claims yet)
- `mxsc92j3-a2bcbd` memory bounds (wallpaper, blur, lock rasters), running.

## Accepted source slices this campaign
none yet. (Counted so far from V33: tray pending cap `abc5fa187`, brightness key bound `0a6bd4ec0`, terminal focus-loss autoscroll `c4dad7ee3`.)

## Ranked ready queue
1. Settings synchronous D-Bus toggle and select writes plus rollback.
2. Tray DBusMenu `GetLayout` decode limits before allocation.
3. Explorer fact-batch coalescing, post-sort path index, bounded arrow damage.
4. Lock-screen raster copies and wake/startup stalls (privacy intact).
5. X11 idle brightness polling with external updates preserved.
6. Catalog warm at WM startup (memory tradeoff), Wayland logind inhibitor off-loop.
