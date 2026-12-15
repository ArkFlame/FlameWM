V21-OPEN
# L542 terminal ctrl-shift-n new window

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings that can steal typing). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: if Ctrl+Shift+N (new window) is unbound and there is an existing way the app spawns another terminal (rg spawn, current_exe, launcher facade), bind to it; if no existing facade, record and stop.

## Evidence
- Loaded routes: `flamewm-source-first` (all FlameWM work), `flamewm-rust-systems` (Rust events/ownership), `flamewm-semantic-modularization` (feature boundary), `flamewm-reference-mining` (reference-first requirement), and `lean-code`.
- `crates/flamewm-terminal/src/keys.rs:81-99`: Ctrl+Shift+N has no shortcut entry.
- `crates/flamewm-terminal/src/app/keyboard.rs:16-55,257-275`: `App::key` dispatches `keys::shortcut`; existing `Shortcut` behaviors act inside the terminal app. No window-launch callback/result exists.
- `crates/flamewm-terminal/src/main.rs:171-188,265-274`: `current_exe` is used only to wrap the shell child for FlameFetch; UI events call `app.key` and have no new-window launch path.
- Source search in `crates/flamewm-terminal/src` found process spawning for PTYs, workers, `xdg-open`, and `fc-list`, but no terminal-window launcher facade. The present source therefore has no existing mechanism this unit can bind to. No `.vendor` precedent was needed because no new mechanism was designed.
- Route/contract files read: `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3-12, `docs/ARCHITECTURE.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `scripts/version`, `.opencode/HARNESS.md`, and `.opencode/ROUTES.md`.

## Status: partial
- Files changed:
  - `docs/fusion/v21-units/L542-terminal-new-window.md` — recorded source evidence and the missing-launcher blocker.
- Blocker: no existing terminal-window spawn facade in `crates/flamewm-terminal/src`; mission explicitly requires stopping rather than introducing one.
- Next worst problems found: none evaluated; the required launcher prerequisite is absent, so no adjacent feature was started.
- Future acceptance observations (not tests): Ctrl+Shift+N must open a distinct terminal window with a fresh shell, preserve modal/key handling, and leave Ctrl+Shift+T tab behavior unchanged once an authorized launcher facade exists.
- Verification: source inspection only. No formatting, compilation, tests, application launch, or runtime checks were performed.
