# V18 scout: frame lifecycle and fences (static, UNVERIFIED; saved by the integrator from the scout's reply)

Flags (all off unless exactly `1`): FLAMEWM_ASYNC_FENCE (drm/sync.rs:369), FLAMEWM_PACING (:376), FLAMEWM_EARLY_CALLBACK (:166), FLAMEWM_LEGACY_WAIT_CAP (:180), FLAMEWM_CALLBACK_BEFORE_WAIT and FLAMEWM_PREPAINT_CALLBACK (state/frame_pacing.rs), FLAMEWM_PENDING_FRAMES (drm/pacing.rs:54), FLAMEWM_CADENCE_DIAG.

- Default path blocks the loop: `fence_gate` returns Legacy when async is off (sync.rs:403-404), then `frame_sync_wait` does `client_wait` of about 1-2 vblanks (render_budget sync.rs:248-276, clamp 2x vblank) when `needs_sync()` (no in-fence support or unexportable). 250 ms SYNC_WAIT_BUDGET only with no estimate. Timeout Defer until 750 ms cumulative, then Fail.
- Only the async Watch path resubmits a rendered frame without re-rendering (`submit_held_frame`, mod.rs:1813-1887). Default Defer/Fail drops it and re-renders.
- DEFECT (confirmed by reading drm/mod.rs ~2576): the scene-skip branch cleared `dirty` on an output the scene damage does not reach even when that output waits on a deferred/watched frame, stranding the repaint. FIXED in this slice (guard on needs_retry / sync_waited_ms>0 / render_watch). UNBUILT; a unit test is still owed (needs a harness for the paint loop; not written).
- Borrow/stale-event handling is sound (try_borrow_mut retry, token+generation checks, cancel_fence_watch on reset paths). `classify_readiness` never returns DeviceLost, so the Lost branch is dead (doc mismatch at fence_tracker.rs:105).
- Callbacks: all variants consume owed callbacks once; default answers after the blocking wait (the 30 FPS mechanism described in sync.rs:1-8). Early and prepaint variants are not designed to combine.
- Doc mismatch: drm/mod.rs:31-41 claims the loop never waits on a fence; the default does. Fix the doc, not the default.
- Do not enable ASYNC_FENCE, PACING, EARLY_CALLBACK or LEGACY_WAIT_CAP by default without hardware proof.
