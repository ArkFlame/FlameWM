# G26 / G27 hunks for files outside the switcher owner

Owner of the switcher render path: G26/G27 worker. The files below are not owned by this worker; apply
these hunks in their owner's file after re-reading it.

## 1. `crates/flamewm-wm-wayland/src/control/switcher.rs`: first open is immediate (G26, required)

Current code (`switcher_step`, `None` arm) returns `immediate = false`, so the first Alt+Tab open waits the
shell's 150 ms `HOLD_DELAY`. Required: the first open emits `immediate = true`, so the first presented frame
shows the title, icon and selected highlight at once. Previews still arrive later, asynchronously.

```rust
// switcher_step, None arm: change the final value of the match from `false` to `true`
            None => {
                ...
                state.request_redraw();
                true            // was: false  (first open: show card now, no hold delay)
            }
```

Keep the `Some` arm (`true`) as is. The doc comment on `emit_switcher` should say: "`immediate` asks the
shell to show the card now; the WM sets it on every open and every repeated Tab press."

Trade-off, accepted: a quick Alt+Tab tap paints the card for at most one frame before the close snapshot
hides it. The switch itself is unaffected (it commits on Alt release, not on the card).

## 2. `crates/flamewm-wm-wayland/src/control/switcher.rs`: refresh recheck constant (G27, coupling)

`render/switcher_thumbs.rs` now arms a one-shot 200 ms timer while `promote_switcher_refreshes` reports a
waiting refresh, instead of requesting a redraw every frame. Its constant is `REFRESH_RECHECK` (200 ms) and
must not exceed `MIN_REFRESH` (200 ms, this file). If `MIN_REFRESH` changes, change `REFRESH_RECHECK` to
match (it is kept at or below `MIN_REFRESH`, and the test `refresh_recheck_is_a_bounded_one_shot_wait`
pins it to 50 to 200 ms). Preferred: export `MIN_REFRESH` as `pub(crate)` and reference it from
`switcher_thumbs.rs` in a later cleanup.

## 3. Single-window behaviour (defined, no code change)

With fewer than two listed windows, `switcher_step` returns before opening: no snapshot, no card, Alt+Tab
does nothing extra. A single window stays focused. The shell test `close_without_an_open_card_is_a_no_op`
pins the shell side.

## 4. Shell-side output placement (already applied, FYI for the shell owner)

`crates/flamewm-shell/src/app/timers.rs` `tick_switcher` now calls
`crate::switcher::fullscreen_focus_target(snapshot)` first and falls back to `active_output_target`. It uses
the existing `WindowSnapshot.focused`/`state`/`output` and `DisplaySnapshot.outputs`. No wire change.

## Verification status

No cargo run (lead owns Cargo). Behaviour verified by reading only. Needs: one switcher open on a real
session with the first frame captured and read, plus a fullscreen window to confirm the card lands on its
output.
