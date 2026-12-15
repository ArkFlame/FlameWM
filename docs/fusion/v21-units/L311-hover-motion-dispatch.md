V21-DONE
# L311 hover motion dispatch

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before UI edits. No builds/tests/git. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed. Do not move or reorder existing routing stages; make additive, locally verifiable changes.

## Mission
crates/flamewm-render-x11/src/app/events/event_loop.rs sets HOVER_OWNERS_TRACK_POSITION globally true, so unchanged hover targets still dispatch pointer-motion Hover actions. Make the hover dispatch skip when the (surface,node,action) target is unchanged since the last dispatch, and keep it for owners that need position (find which by rg). Trace, fix with caller wiring.

## Status: UNVERIFIED — source change landed; no verification authorized

- Changed paths: `crates/flamewm-render-x11/src/app/events/event_loop.rs`.
- Source trace: native `MOTION_NOTIFY` computes whether the hovered node changed, then calls `fire_node`; hover action name comes from that node. Desktop Convert Wheel handles `desktop.convert.surface` hover by computing the polar sector from event coordinates. This is the source-confirmed per-position owner; the "terminal pointer" comment had no matching position-dependent hover handler.
- Fix: unchanged hover skips dispatch except for the Convert Wheel surface action; new or changed targets continue dispatching, and enter/leave paths are unchanged.
- Reference provenance: none used; active repository source was sufficient.
- Blockers: workspace version is **not established** because `scripts/version` invokes prohibited Python. No tests, builds, runs, git, or scripts were run.
- Next worst: establish other surface/action owners that require position-sensitive motion and generalize the narrow action predicate only from concrete source evidence.
- Future acceptance: exercise regular taskbar hover and stationary pointer across layout changes; verify wheel sector changes still follow pointer position; X11 and Wayland behavior/runtime evidence remains outstanding.
