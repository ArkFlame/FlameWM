# V14 checkpoint (no-build phase)
- HEAD local docs commits atop e7312b16d; ALL source edits below are UNCOMMITTED, UNBUILT, working tree only (git diff --stat ~20 files).
- Wave 1 done: input capture transition+resync stamp; fence same-frame submit (opt-in) + watch cancel on all resets; marquee latch/backoff + render-x11 repaint gating + 3 tests; static launch badge; fullscreen Meta-drag detach (on motion) + fullscreen_exact fast path; Alt+Return toggle; switcher cheap wins + Desktop row; early-callback/G2 budget cap (FLAMEWM_EARLY_CALLBACK=1, off).
- Next: cross-review diffs for compile errors (read-only reviewers), then queue: card-rect publish, X11 thumb XRender, hover position flag, marquee fallback send(), historical gaps scouts.
- When user lifts ban: cargo fmt, test -p wm-wayland --features drm, shell, desktop, render-x11, wm-x11, platform; A/B capture cadence flag; then commit+version.
