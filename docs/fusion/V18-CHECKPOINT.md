# V18 checkpoint

- Start: HEAD 401f48172 on wip/overnight-v15 (fast-forwarded into main at 52139d76f; V18 continues on main) (docs da3ff17cc, clippy slice on terminal). Baseline 0.2.47 untouched.
- Last full workspace test on the 0.2.47 source: 9954 passed, 0 failed (finished; no validation job is running).
- SubQ Savant 1.4: not configured; native fallback in use.
- Three read-only scouts launched (gaming, hover/Start, widgets/Explorer/terminal). No source changed yet. All V18 work is UNBUILT.

## Landed UNBUILT slices (all on main, none compiled/tested/run)
- 62ac4ce10 scene-skip keeps dirty while a deferred/watched frame is pending (drm/mod.rs)
- fb2574ac7 flush queued hover enter before LEAVE_NOTIFY; e06abf4ea hover fold + Start cancel_hover + drag-hover arming
- e47e72b05 Explorer live rubber-band selection
- widgets: custom clock placeholders tick per minute (commit before 0ef79ce11)
- 0ef79ce11 dock hover takes region paint path
- d48498860 terminal flood pacing, background-tab and same-size-resize skips
Owed: drm dirty-guard unit test and mod.rs:31-41 doc fix; W-OCC compositor hook; Start ghost runtime A/B (FLAMEWM_RENDER_REGION=0, FLAMEWM_DEBUG_PLAN=1); dock region-vs-full equivalence test; all compile/test/capture verification.
