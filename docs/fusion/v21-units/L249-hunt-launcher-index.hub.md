# L249 hub requests (unowned call sites)

These changes live outside L249's ownership (`crates/flamewm-shell/src/launcher.rs`).
Apply each patch together with its call site so no helper is left without a caller.

## 1. Checked slot -> result index

`crates/flamewm-shell/src/app/launcher_session.rs:202` and
`crates/flamewm-shell/src/event_router/route.rs:804` both compute
`let index = self.launcher.window().start + slot;`. `slot` comes from parsing the
action id (`slot_of`), so a malformed `launcher.app.<usize::MAX>` overflows the addition:
a debug-build panic, a wrapped index in release.

Add to `LauncherState` in `crates/flamewm-shell/src/launcher.rs`:

```rust
/// Absolute result index for visible row `slot`, or `None` when the slot shows no result.
#[must_use]
pub fn slot_index(&self, slot: usize) -> Option<usize> {
    let index = self.first.checked_add(slot)?;
    (slot < LAUNCHER_ROWS && self.window().contains(&index)).then_some(index)
}
```

Replace both call sites with:

```rust
let Some(index) = self.launcher.slot_index(slot) else {
    return Ok(());
};
```

`launcher_session.rs::click_launcher_row` then calls `launch_launcher_slot(runtime, index)`;
`route.rs` keeps its existing `app_at` lookup.

## 2. Sync an open launcher after the Start model is replaced

`crates/flamewm-shell/src/app/ipc.rs:149` (`apply_bus_bootstrap`) replaces
`self.start_model` with a new generation while the launcher may be open.
`LauncherState.count`/`order` then describe the previous application set, so
`window()` clamps navigation and activation to the stale count until the query
changes.

Add to `LauncherState`:

```rust
/// Re-filters when `model` was replaced under an open launcher (late bus bootstrap, catalog
/// refresh). Keeps the query, clamps the window and selection into the new result list, and
/// drops the transient hover target.
pub fn sync(&mut self, model: &StartModel) {
    let Some(cache) = &self.order else {
        return;
    };
    if cache.generation == model.generation() {
        return;
    }
    self.refresh(model);
    if self.count == 0 {
        self.selection.reset();
    } else if let Some(index) = self.selection.highlighted() {
        self.selection.jump(index.min(self.count - 1), self.count);
    }
    self.hovered_slot = None;
    self.follow_selection();
}
```

In `apply_bus_bootstrap`, call it after the model is fully rebuilt (the
`set_favorites` call bumps the generation again):

```rust
self.start_model.set_favorites(flamewm_shell::settings_projection::start_favorites(
    settings.as_ref(),
));
self.launcher.sync(&self.start_model);
```

The bootstrap path has no `SurfaceRuntime`, so the launcher document is
re-projected by the next launcher event; `sync` is what makes that next event
index correctly.
