# V19 checkpoint (SOURCE-ONLY FUSION, UNBUILT/UNTESTED)

Status: all V19 work is UNBUILT and UNTESTED. No cargo, rustc, make, tests, captures, git commit/push, python or sleep loops have run for V19. Compile, test and capture verification is deferred until the user authorizes it.

Baseline: 0.2.47 (9c2c37b81). V18 ledger: docs/fusion/V18-QUEUE.md, docs/fusion/V18-CHECKPOINT.md.

## Commits on main since 85f4dba84^ (oldest first)

All five are marked UNBUILT, UNTESTED.

| commit | slice summary |
|---|---|
| 85f4dba84 | X11 desktop `_NET_WM_STATE_HIDDEN` feeds obscured; hover `then()` empty short-circuit; single-rect damage when box unchanged; lazy decoration hover hit; screencopy frame-destroyed cleanup; autohide deadline gate |
| 96f94f636 | XWayland desktop suspended while fully covered by fullscreen windows (W-OCC, scene hook); settings font picker synced only on Fonts page; thumb queue single lock order |
| c1b225164 | Wayland answers owed frame callbacks before a blocking fence wait by default (`FLAMEWM_CALLBACK_BEFORE_WAIT=0` disables); V19 hub handoff docs |
| 46a421147 | Failed-scanout refusals expire; pointer-lock drops queued motion; dock strut refresh skips non-dock; clipboard/desktop/lock/terminal/render-core worker slices |
| 9ab452f7c | Explorer cached clock and alloc-free icon kinds; platform system revision gate before snapshot clone; timeline deadline ignores finished entries; dock layout key without hover; usage refetch with equal state does not reproject; keysym name cache; unmapped decoration configure dedupe |

## Open items

1. `drm/mod.rs` hub edits unapplied. Sources: docs/fusion/V19-hub-frame-callbacks.md, docs/fusion/V19-hub-render-budget.md, docs/fusion/V19-hub-cursor.md.
2. Start ghost not fixed. Brief: docs/fusion/V19-start-ghost.md.
3. Cursor offset undiagnosed.
4. 30 fps root cause unconfirmed.
5. Compile, test and capture verification deferred until the user authorizes.
6. Tray-button hover damage uses static position; needs a fix.
7. Idle-notify smithay re-arm needs an upstream `is_idle` accessor.
8. Ribbons 30 fps is a user decision, not yet made.
9. `render/mod.rs` per-frame clones at about lines 2747, 2777, 2786, 2842, 2866 remain.

## Notes

- The earlier 10-run OpenCode worker ledger was removed from this file. Which runs landed in which commit was not re-verified here; treat every commit above as unverified.
- V18 slices added test code before the no-tests rule. No new tests are authored from this checkpoint.
- Ready briefs for the next queue: docs/fusion/V19-hub-present.md, docs/fusion/V19-hub-scanout.md, docs/fusion/V19-start-ghost.md, plus the 20+ ready briefs listed in the V19 queue.
