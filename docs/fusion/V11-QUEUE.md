# V11 queue (2026-12-10)
ACTIVE scouts (read-only): marquee trace a0632746470350a0d, hover/tray acb17140c69066f19, Alt+Tab ad37531218e34b36a, blur aaabdd5bc2f5e851d, gaming/pacing ac18bb8f337906d61. ACTIVE writer: ping_drm coalescing a20593dd118819a2e (state/redraw.rs, drm/init.rs).
Carry-over: V10-QUEUE.md next units (cursor-plane commit, pacing.rs wiring, tearing/commit-timing, imageviewer viewport decode, portal Start, dead-code candidates, session-handoff.sh timing, test-loosening audit: explorer row bounds, pointer body_of).
Next: convert scout reports into writer units M*/U*/B*/T*/G*; dispatch immediately.

## Pending hunks (2026-12-10)
- H1 (after pacing writer a6bba8688a6526d91 releases drm/mod.rs): add `!state.desktop_marquee.is_visible()` to DRM scene-cache reuse predicate (~:2058-2160) and skip store when visible (marquee z-order writer ad1481ba0b86e5b48 finished render/mod.rs; winit side done).
- H2 follow-up: dedicated ring slot in SceneCache so marquee motion does not force full scene rebuild per move.
- Scout results: Alt+Tab shell loop wake gap (writer adc99652a5d216f5a), X11 switcher (scout a470e41f24741b4d4); blur S1 writer a5152d92883d36642; x11 hover writer af56d36720152f656; desktop rubber writer a16159c498f89148f.
