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
