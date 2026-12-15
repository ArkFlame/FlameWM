V21-OPEN
# L375 volume popup keyboard step

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never discard error text/diagnostics, never rewrite or change strings asserted by existing tests (rg the tests first), when adding a struct field update every struct literal (rg). A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/quick_controls/**: Up/Down/PageUp/PageDown/Home/End on a focused volume slider adjust by 1/1/10/10/0/100 percent through the same coalesced write path as drag. Find the slider key handling and add the missing keys.

## Evidence
- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`; coding constraints loaded: `lean-code`, `no-adhoc-scripts`. Workspace route sources read: `AGENTS.md`, `scripts/version` (not executed), `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`; handoff and architecture: `docs/fusion/V21-HANDOFF.md` sections 3–12 and `docs/ARCHITECTURE.md`.
- Current source read: `audio_input.rs::slider_key_value` maps Up/Down to ±`spec.step`, Page_Up/Page_Down to ±10 steps, Home/End to min/max, and clamps; `audio_input.rs::audio_key_request` selects the focused visible row, derives a row-capped 1-percent `row_slider_spec`, uses the prior keyed target for repeats, and creates `system_action_for_row`; `audio_input.rs::audio_pointer_request` creates that same action from pointer position. `audio_input.rs::key_base` preserves the pending key target across stale projection.
- Callers read: `helper_events.rs::route_helper_event` handles audio key Press events by calling `audio_key_request` and enqueuing the returned action; drag Press/Motion call `audio_pointer_request` and `audio_drag_write`; Release flushes the last pending drag request. `helper_events.rs::audio_drag_write` rate-limits writes and retains the newest pending value; `audio_drag_flush` enqueues it. `control_actions.rs::enqueue_action` is the common mutation queue entry point. Existing slider tests at `audio_input.rs:368-400` cover arrows, limits, pages, Home/End, unsupported keys, and repeat base.
- Reference-first search: inspected `.vendor/plasma-desktop` and `.vendor/LingmoOS-main` for slider/Page_Up semantics; results only established key-name references, not a relevant volume-slider implementation. No vendor behavior was transplanted.
- Conclusion: no source-confirmed defect in the requested behavior; no production change made. No test/build/run executed, as prohibited.

## Final status
- Status: partial (unit remains V21-OPEN; requested behavior is already present, but no useful production edit was identified).
- Files changed: `docs/fusion/v21-units/L375-volume-slider-keys.md` only.
- Blockers: none to investigation; no source defect to repair within this mission.
- Next worst source-confirmed problems: none established within this bounded audio-slider path.
- Future acceptance observations: parent confirms the existing implementation satisfies the mission, or supplies a concrete missing behavior; if changed later, verify keyboard and drag requests still share `system_action_for_row` and coalesced dispatcher behavior. Checks intentionally not run.
