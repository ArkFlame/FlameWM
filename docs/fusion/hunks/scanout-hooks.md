# Hunks for drm/mod.rs (owner: other integrator). Q24 ScanoutHysteresis, V9-11/12/15

Status: NOT applied. No cargo/git run. Owner applies and runs the gates.

## Q24 finding (read-only audit of drm/mod.rs)

`ScanoutHysteresis::update` (drm/mod.rs ~570) keeps `held == true` for `SCANOUT_HOLD` (500 ms) after
an ineligible frame. The held value is passed to `frame_flags(path, scanout)` (drm/mod.rs ~855), which
keeps `ALLOW_PRIMARY_PLANE_SCANOUT` set, and to `vrr_decision`. So for up to 500 ms after
`scanout_eligible` returns Err, the compositor is still granted primary-plane scanout.

Smithay only scans out when the element list is a single covering buffer. That guards overlays that
appear as elements (switcher, layer surfaces, popups in the scene walk). It does NOT guard
reasons that never appear as elements: `colour_postprocess` (colour filter, zoom), `screencopy_pending`
(capture), `transform_or_mirror`, `scaling`, and `session_locked` if the lock cover is not an element.
Verdict: YES, the Q24 hold can keep stale scanout for those reasons. Code-level evidence only; not
runtime-captured.

Required behaviour: any ineligibility composites on the same frame. Only re-entry (SCANOUT_ENTER_FRAMES)
is debounced. Feedback-tranche preference (dmabuf.rs) keeps its own hold, which is feedback-only.

## Hunk H-Q24-1: drm/mod.rs replace `ScanoutHysteresis` drop path

Remove `SCANOUT_HOLD` and the `ineligible_since` field. Replace `update` with:

```rust
/// Any ineligibility composites on this frame: overlay, lock, capture, colour/zoom, transform or
/// output change. Only re-entry is debounced by `SCANOUT_ENTER_FRAMES`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct ScanoutHysteresis {
    held: bool,
    eligible_frames: u32,
}

impl ScanoutHysteresis {
    pub(super) fn held(&self) -> bool {
        self.held
    }

    /// Feeds one frame's raw eligibility and returns the decision for that frame.
    pub(super) fn update(&mut self, eligible: bool, _now: Instant) -> bool {
        if !eligible {
            self.held = false;
            self.eligible_frames = 0;
            return false;
        }
        if self.held {
            return true;
        }
        self.eligible_frames += 1;
        if self.eligible_frames >= SCANOUT_ENTER_FRAMES {
            self.held = true;
            self.eligible_frames = 0;
        }
        self.held
    }
}
```

Keep the `now` parameter so the call site at drm/mod.rs ~2030 is unchanged.

Delete the `SCANOUT_HOLD` const (~548). Rewrite the test
`overlay_persisting_past_the_hold_leaves_scanout` and `short_overlay_keeps_the_held_decision`
(~625-649). New expectation: after `enter`, `update(false, _)` returns false at once, and
`update(true, _)` needs `SCANOUT_ENTER_FRAMES` eligible frames again. Replace the
`SCANOUT_HOLD` reference at ~645.

## Hunk H-Q24-2: reason counters (already bounded)

No change. `note_rejection` writes into the 14-slot `rejections` array. `scanout_eligible` emits
11 reason strings, so the bound holds. The `scanout_candidate` rejection path must still call
`note_rejection` on every ineligible frame, which it does at ~2024.

## Hunk H3 (from scanout_overlay_veto.rs, still unwired)

In `scanout_candidate` (drm/mod.rs ~654), gather `Overlays` from shell, layer map and popups, and
return `Err(reason)` from `scanout_eligible` before `no_switcher_overlay`, using
`scanout_overlay_veto::veto_reason`. Overlay reasons are hard: with H-Q24-1 they drop scanout at once.
The module's `allow(dead_code)` stays until this is wired.

## Feedback side (dmabuf.rs, owned by this worker, already applied)

`FeedbackState::note_composited` now clears a hint at once when the hinted output id has a changed
identity (transform or geometry). Test: `composited_frame_on_changed_identity_drops_stale_hint_immediately`.
This is feedback-only. Plane state is unaffected.
