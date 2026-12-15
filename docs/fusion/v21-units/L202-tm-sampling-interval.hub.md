# L202 task-manager sampling: shared focus hub

STATUS: APPLIED IN THE SAME SESSION BY THE PARENT ROLE. Do not re-apply.

The sampling interval needs a real focus-gained notification: before this change the sampler
resumed the 1 s cadence only on the first `Action`/`Key` after `FocusLost`, so regaining focus
without input kept the slow 3 s cadence. `UiControllerEvent` had `FocusLost` but no counterpart.

The exact change, now in the tree:

1. `crates/flamewm-render-x11/src/config.rs`: add
   `pub const WINDOW_FOCUS_GAINED_ACTION: &str = "__flamewm.window.focus_gained";` next to
   `WINDOW_FOCUS_LOST_ACTION`.
2. `crates/flamewm-render-x11/src/app/mod.rs`: replace `pending_focus_lost: bool` with
   `pending_focus: Option<bool>` (`Some(true)` gained, `Some(false)` lost) so one batch keeps the
   newest focus event and the delivered action matches the final state.
3. `crates/flamewm-render-x11/src/app/events/event_loop.rs`: handle `FOCUS_IN` with the mirror of
   the existing loss filter (`focus_in_is_focus_gain`, grab/child-window focus excluded), latch it,
   and emit `WINDOW_FOCUS_GAINED_ACTION` or `WINDOW_FOCUS_LOST_ACTION` once at batch end.
4. `crates/flamewm-ui-x11/src/lib.rs`: add `UiControllerEvent::FocusGained` and map the new action
   to it in `controller_event`.
5. Every exhaustive `match` over `UiControllerEvent` gets one arm: `flamewm-assistant`,
   `flamewm-finder`, `flamewm-imageviewer`, `flamewm-desktop`, `flamewm-archiver-app`,
   `flamewm-settings`, `flamewm-explorer` (event span + dispatch), `flamewm-terminal` (returns
   `false`: nothing changes visually on gain), and `flamewm-task-manager` (clears the unfocused
   flag and nudges an immediate sample).

The task-manager owner keeps the pre-existing input-driven fallback: a grab can filter the focus
notification out, so the first `Action`/`Key` after a loss still re-arms the cadence.
