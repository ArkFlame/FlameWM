V21-DONE
# L696 quick-controls brightness slider keys

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders/fields; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-quick-controls: verify Left/Right adjust the focused slider in steps of 5 and Home/End jump to 0/100 for brightness and volume sliders; add missing keys through the existing slider set function with clamp.

## Status
- Implemented in `crates/flamewm-shell/src/quick_controls/host/audio_input.rs`: volume Left/Right now step 5; Home/End already use the clamped shared slider value, and brightness keyboard actions create the generation-aware `SetBrightness` request.
- Wired brightness focused stops 1/2 in `crates/flamewm-shell/src/quick_controls/host/helper_events.rs`; audio focused volume row already dispatches through `system_action_for_row`.
- Source evidence before edit: `audio_input.rs:31-45,82-137` had 1-step Left/Right for volume and no brightness focused-key route; `helper_events.rs:223-237` handled only power-card Tab; `projection/panel.rs:1567-1585` owns the existing brightness setter action.
- Changed paths: `crates/flamewm-shell/src/quick_controls/host/audio_input.rs`, `crates/flamewm-shell/src/quick_controls/host/helper_events.rs`, this unit file.
- Blockers/risks: no focused brightness base is retained across unconfirmed updates; repeated brightness keys can step from a stale projected value. Audio brightness is represented by six focus stops, not a dedicated continuous-range widget.
- Next worst problem: add retained pending brightness target if the backend does not publish each action before the next key.
- Future acceptance observations: verify focused brightness Left/Right ±5 and Home/End 0/100, focus navigation, unavailable-device behavior, and volume slider endpoint clamping with authorized tests/runtime checks.
- Verification: source-only; nothing compiled or tested, as required.
