# j05-dead-code-sweep
STATUS: PARTIAL

Find pub(crate)/pub fns with zero callers (rg each name across crates) in flamewm-wm-x11/src and flamewm-wm-wayland/src; delete up to 15 dead items with their tests; the build showed warnings like unused move_effects in wm-x11 frame/controller/planning.rs, start there.

Cite a concrete .vendor/ precedent (path + choice) in the Result. Each production fix gets a unit test. No visual change.

## Result
PARTIAL

- `crates/flamewm-wm-x11/src/frame/controller/planning.rs:116` — `move_effects` had no callers outside its own test; removed the dead allocating wrapper and updated the helper's unit test to verify two ordered effects and retained capacity. Risk: none expected; behavior of `move_effects_into` is unchanged. UNBUILT.
- Scope remaining: no complete sweep of all public/pub(crate) functions in `flamewm-wm-x11/src` and `flamewm-wm-wayland/src`; no edits outside the X11 planning module.
- Precedent: `.vendor/flamewm-c-reference/src/movesize.cc` — IceWM keeps move/resize behavior in the active move handler (`YFrameWindow::snapTo`); choice here was to retain the active caller-owned move plan and remove the unused allocating wrapper.
- Governance blocker: workspace version source `scripts/version` invokes Python; execution was prohibited, so workspace version was not established. No tests/builds were run per handoff.

PARTIAL: removed the identified dead wrapper and adjusted its regression test; remaining sweep was not completed or verified.
