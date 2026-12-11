# V18 scout: gaming compositor CPU (static, UNVERIFIED; saved by the integrator from the scout's reply)

- F1 (best value, low risk): any mapped Top/Overlay layer vetoes scanout (`crates/flamewm-wm-wayland/src/drm/mod.rs:1004-1015`, `scanout_overlay_veto.rs:183-189`) although the scene walk already hides Top layers under a fullscreen cover (`scene.rs:320-330`). Only exemption is opt-in `FLAMEWM_SCANOUT_IGNORE_PANEL` keyed on namespace `flamewm-panel`, which no client sets. Fix: when the candidate is a requested fullscreen covering the output, skip Top-tier layers; keep Overlay vetoing. Matters only if a Top-layer client is mapped.
- F2: composited frames take a synchronous GL fence wait on the loop thread, 250 ms budget (`drm/sync.rs:279-321`, `state/frame_pacing.rs:156`); async fence exists but is opt-in (`drm/sync.rs:366-369`). Risky; keep opt-in until proven.
- F3: borderless/implied covers are not scanout candidates by default (`scanout_overlay_veto.rs:12-25, 88-98`; env `FLAMEWM_SCANOUT_BORDERLESS_COVER=1`). Default change needs separate review.
- F4: scene re-walked per paint (`drm/mod.rs:970`, `scene.rs:284-306`); under 1% saving.
- F5: software cursor forces composition (`drm/mod.rs:1349-1351`); diagnostic only.
- F6: frame callbacks stamped at paint time, not vblank (`drm/events.rs:819-823`, throttle 0.9 vblank at 582-585); possible "60 counter, 30 feel" cause; instrument, do not change.
- Clean: blur skipped under flat glass default, covered-client callbacks 1 s, screencopy vetoes only its output, colour filters default off, watchdog 1 s.
- Not verified: XWayland buffer copies/alpha (`buffer_has_alpha` None vetoes opaque), whether a Top-layer client exists on the test machine, the 30 FPS cause.
