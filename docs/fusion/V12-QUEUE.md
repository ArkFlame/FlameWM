# V12 queue (status: DISCOVERED/READY/ASSIGNED/PATCH/REVIEW/INTEGRATED/CODE-PASS/RUNTIME-PASS/HARDWARE-PENDING/BLOCKED)
Capacity: 5 native scouts launched concurrently, no refusal so far.
- R-A lost wake/ping/timers: ASSIGNED (scout)
- R-B pacing deadline units/clock: ASSIGNED (scout)
- R-C callback-only commit, fences, backdrop capture: ASSIGNED (scout)
- M marquee per-motion cost trace: ASSIGNED (scout)
- U hover/panel/cursor trace: ASSIGNED (scout)
- R02 .41 package: running
- Remaining V12-R01..R50 and V11 M/U/G/B/T/E seeds: DISCOVERED, to expand after scout reports

## Scout results (static reading, not hardware-confirmed)
- FIXED (CODE-PASS, HARDWARE-PENDING) R-C1: per-output cursor_snapshot advanced while a flip was queued, then idle compare cleared dirty -> stale cursor until next motion (drm/mod.rs cursor-only block; found independently by two scouts).
- FIXED (CODE-PASS, HARDWARE-PENDING) R-C2: TTY frame-only commits requested no paint, so their frame callbacks waited for unrelated input (handlers.rs commit_needs_invalidation). Predates V11.
- Pacing arithmetic/units/clock: cleared by scout (max wait ~2 vblanks); minor: phase origin reset to 0, integer Hz truncation (59.94), retry timer not re-armed for earlier target.
- READY: Deferred output with callback loses the callback (drm/mod.rs ~1981); hung-fence guard 2s (HUNG_FENCE_GUARD); pageflip stall window 1s + coarse reset, no generation bump; retry escalation livelock; EBUSY spends retry budget; backdrop recapture charged to 250ms build budget.
- READY marquee: desktop tile border writes at input rate (desktop main.rs 555-559) -> each commit = full scene rebuild (handlers.rs request_paint, SceneDamage::Full); X11 present full XCopyArea; skip tile writes when compositor draws band.
- READY hover: Hover dispatched per motion, dock rebuild when autoHide on (shell dock.rs 169-177), region paint needs scale==1 (damage_plan.rs 292).

## Cohort 1 integrated (CODE-PASS: wm-wayland 1715 tests drm feature; desktop/shell/render-x11 earlier 3490 total; HARDWARE-PENDING)
- drm: deferred callback keeps dirty (keep_callback_for_vblank); escalation resets attempts on repeat exhaustion; stall recovery bumps generation + clears flip_generation.
- desktop: rubber hit-diff/tile writes gated to 16ms with trailing flush (RubberGate); shell dock autohide idle when model unchanged.
- REJECTED after independent review: EBUSY->WaitForVblank (BUSY_RUN is process-global; healthy output masks stuck one) reverted to DropFrame; HUNG_FENCE_GUARD 200ms reverted to 2s (would cancel slow Bay Trail fences, double GPU work, block loop).
- KNOWN TRADEOFF: keep_callback_for_vblank makes an owed callback a full draw at vblank; better = callback_owed field on OutputFrames (needs outputs.rs/state tests literals) -> READY.
- NEXT READY: per-output busy_run + vblank-wait EBUSY; callback_owed; PAGEFLIP_STALL_WINDOW 300-500ms (src/startup.rs); scoped XWayland commit damage (design in scout notes: handlers.rs/redraw.rs/frame_pacing.rs/drm mod.rs split); backdrop recapture out of build budget; GPU blur wiring; Alt+Tab icons + wire icon field; measure BACKDROP_PHASE.
