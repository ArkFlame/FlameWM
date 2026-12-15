V21-DONE
# L302 mixer input devices tab

You MAY and MUST edit the real production files in the named crate, even if shared; re-read before each edit; grep every fn you call. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before UI edits. No builds/tests/git. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/quick_controls/** and ui/shell/audio*.html: Mixer tabs Devices|Applications must include input devices (mic) with volume slider and mute, using existing audio snapshot input fields; slider final value acked. Verify existing state, complete missing projection and action routing.

## Status: partial
- Production source: no change. The requested input-device behavior is already present.
- Evidence read: `crates/flamewm-shell/src/projection/audio.rs` (`project_audio_full`); `crates/flamewm-shell/src/taskbar/status/audio.rs` (`tab_row_count`, `tab_rows`, `visible_rows`, `system_action_for_row`); `crates/flamewm-shell/src/quick_controls/host/audio_input.rs` (`audio_pointer_request`); `crates/flamewm-shell/src/quick_controls/host/helper_events.rs` (`audio_drag_write`, `audio_drag_flush`, and audio action routing); `ui/shell/audio.html`.
- Findings: Devices rows enumerate endpoints including input sources after outputs; `project_audio_full` displays input icon, label, volume, mute state and slider attributes. Stable source endpoint IDs route through the common action path. Drag writes coalesce and release flushes the newest pending value. Existing projection tests also cover input rows, but were not run.
- Blockers: No source-confirmed defect found in the requested path; no production edit justified. Accordingly this unit remains open.
- Next worst problems found: None established within this unit's source scope.
- Future acceptance observations (not tests): Confirm multiple input endpoints are shown, the selected default source is marked, source mute and volume target the exact source, and release sends the latest drag value and reconciles the backend acknowledgement.
