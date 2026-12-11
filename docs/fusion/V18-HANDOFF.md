# V18 handoff: daily-use and gaming efficiency fusion (condensed from the user's one-time prompt)

Baseline: user-confirmed 0.2.47 (source 9c2c37b81, checkpoint da3ff17cc, deb SHA256 87e781c991df9492264201211d96bac58b067c997d7508589287fb182c5534c5). Branch wip/overnight-v15. Baseline is immutable: no version bump, tag, release, deb overwrite, main merge.

## Hard rules (newest user instruction)
- SOURCE ONLY: no build, cargo check/test/clippy, tests (also via hooks), benchmarks, runtime launches, packaging. Static review and targeted rustfmt only. Label new code UNBUILT/UNVERIFIED.
- No force push, reset of user work, blanket clean/stash. Push source-only checkpoints through the normal hook; if a hook needs a compile/test, keep a local commit and record the push blocker.
- Agents: SubQ Savant 1.4 is not configured here (checked once); native Claude agents are the fallback. No OpenCode MCP. Up to 100 workers within real capacity, refill on every completion, one writer per path, shared hubs (drm/mod.rs, state, render scene, shell app loop, shared X11 renderer, feature schemas) via one integrator each.
- Never enable risky fence/pacing/async flags by default; keep conservative 0.2.47 defaults; no fake idle, no dropped final updates, no refresh-rate cuts.

## User acceptance observations
1. TF2 stutters; CS counter 60 but looks ~30; compositor ~18-25% CPU (uncontrolled figures).
2. Side-by-side game + widgets + taskbar is not exclusive fullscreen.
3. Taskbar bottom-right hover slow (~1 s) on fast pointer moves; XWayland and compositor CPU rise.
4. Start menu: ghost category fill and app outline; want one hover visual, keep keyboard focus and category meaning.
5. Desktop marquee is excellent; port its mechanism to Explorer.
6. Optimize daily surfaces without removing features.

## Areas and seed IDs
Gaming G01-G28, taskbar hover H01-H15, Start menu S01-S09, widgets W01-W10, Explorer E01-E10, terminal T01-T05, other apps A01-A05 (full seed table is in the user's prompt; confirm each against live code, replace done ones with adjacent issues).

## Future acceptance (needs explicit user authorization)
Centralized compile across features, focused and full tests, isolated visual sequences, matched hardware measurements (CPU seconds per wall second, p50/p95/p99 cadence, missed vblanks, distinct presented frames).
