# V14 checkpoint: 2026-12-10 snapshot (no-build phase)

Counts verified from docs/fusion/V14-QUEUE.md on 2026-12-10 (grep -c):
- Lines in queue: 397
- `##` headings: 128
- `##` headings tagged UNBUILT: 96 (the other 32 are scout, review, decision, delivery or note headings)
- Queue is append-only; not edited by this snapshot.

State:
- HEAD local docs commits atop e7312b16d. ALL source edits from V14 are UNCOMMITTED, UNBUILT, working tree only.
- Ban in force: no cargo, no builds, no git writes. Session of 2026-12-10 was docs-only (HANDOFF and CHECKPOINT rewritten; no source touched).
- Wave 1 (static) covered: input capture transition + resync stamp; fence same-frame submit (opt-in); marquee latch/probe thread + render-x11 repaint gating; static launch badge; fullscreen Meta-drag detach + fullscreen_exact; Alt+Return toggle; switcher cheap wins; early-callback and legacy wait cap (opt-in).
- Later static passes covered: pointer/lock/resume audits, lock launcher and relaunch, GPU select and GS-3 wiring, screencopy per-output routing, screencast hardening, audio publish and backoff, desktop widgets samples-only and O(1) key, dock revision, X11 backdrop damage filter and crop reuse, switcher card output.
- Not yet built: all of the above. Gates A1-A9 deferred until the ban lifts.

Next on ban lift: see docs/fusion/V14-HANDOFF.md section 3 (first-build checklist), in order.
