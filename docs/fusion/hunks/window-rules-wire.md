# Hunk: wire KWin-style window rules into the manage paths

Depends on: `docs/fusion/hunks/window-rules.md` (pure resolver) and the settings shape now in
`crates/flamewm-api/src/rules.rs` (`[[window_rule]]`). Not compiled or run (no cargo under this job).

Already done in this change (owned files):
- `crates/flamewm-window-core/src/lib.rs`: `pub mod rules;` added.
- `crates/flamewm-window-core/src/rules.rs`: `from_config` / `from_config_list` map the TOML
  entries to `WindowRule`; `RuleError` for half a size or a non-numeric workspace; `class` matcher.

## Loading (owner: settings wiring, not in this hunk)

```rust
// Once, when settings are read. Keep the Vec on the WM state; a broken entry is logged, not fatal.
let window_rules: Vec<flamewm_window_core::rules::WindowRule> =
    match flamewm_window_core::rules::from_config_list(&settings.rules.window_rules) {
        Ok(rules) => rules,
        Err(error) => { tracing::warn!(%error, "window rules ignored"); Vec::new() }
    };
```

`settings.rules` is the `flamewm_api::rules::RulesConfig` deserialized from the settings TOML.
Use `RulesConfig` only. Do not add a second parser.

## Call shape (both backends)

```rust
let facts = flamewm_window_core::rules::WindowFacts {
    app_id: <app id>,
    class: <WM_CLASS class, or "" on Wayland>,
    title: <current title>,
    role: <WM_WINDOW_ROLE, or "" on Wayland>,
    window_type: flamewm_window_core::rules::WindowType::Normal, // see per-backend notes
    transient: <has transient parent>,
};
let resolved = flamewm_window_core::rules::resolve(&self.window_rules, &facts, true);
// resolved.floating: Option<bool>, resolved.workspace: Option<u32>, resolved.size: Option<Size>
// `None` means no rule decided it: keep the window's own value.
```

`init = true` at creation: `Apply` values take effect only here. Call once per window, before the
first map is shown, so the window opens with the decided value and does not jump.

## X11: `crates/flamewm-wm-x11/src/wm/manage.rs`, `fn manage` (line ~276)

Insert after `let transient_for = self.read_transient_for(window)?;` (line ~305). The variables
`title`, `wm_instance`, `wm_class`, `transient_for` already exist there.

```rust
let rule_facts = flamewm_window_core::rules::WindowFacts {
    app_id: &wm_instance,
    class: &wm_class,
    title: &title,
    role: "", // TODO: read WM_WINDOW_ROLE (no reader exists yet)
    window_type: flamewm_window_core::rules::WindowType::Normal, // TODO: read _NET_WM_WINDOW_TYPE
    transient: transient_for.is_some(),
};
let rule = flamewm_window_core::rules::resolve(&self.window_rules, &rule_facts, true);
```

Then apply `rule` where the window's floating flag, size and workspace are first decided in
`manage` (before `self.clients.insert` and the first `map_window`): `rule.floating` overrides the
floating decision, `rule.size` overrides the geometry width/height, `rule.workspace` selects the
workspace. Field names for those three sites are in the owner's file; this hunk does not guess them.

Requires a `window_rules: Vec<WindowRule>` field on the X11 WM state, filled from the loading block.

## Wayland native toplevels: `crates/flamewm-wm-wayland/src/handlers.rs`

`fn new_toplevel` (line ~863) runs before the client has sent `set_title` / `set_app_id`, so the
facts are empty there. Resolving in `new_toplevel` would match the empty title and miss every
title rule. Do not call `resolve` there.

Call it from the first commit that maps the toplevel (`fn commit`, line ~321), once per window,
with a `rules_applied: bool` flag on the managed entry. Read title and app id from the surface's
`XdgToplevelSurfaceData` (`smithay::wayland::shell::xdg`, `with_states`). Check that API against the
pinned smithay version before writing it. Pass `class: ""`, `role: ""`, `transient` from the
toplevel's parent (`xdg_toplevel.set_parent`), and `window_type: WindowType::Normal`.

`app_id_changed` (line ~941) must not re-resolve: `Apply` is creation-only and `Force` rules
already applied would flicker. Re-resolving on title change is a separate decision for the owner.

## XWayland windows: `crates/flamewm-wm-wayland/src/xwayland.rs`

`fn manage_x11` (line ~1149) already has the X11 title and class through `window` (`X11Surface`) and
`properties` (`map_properties`). Resolve after `wants_fullscreen` is computed, with the same
`WindowFacts` shape as the X11 WM, and apply the same three fields. Verify the `X11Surface` accessor
names for title, class and transient parent against the pinned smithay before writing the call.

## Known gaps in this hunk

- `WindowType` is always `Normal` until the X11 `_NET_WM_WINDOW_TYPE` read is added.
- `open_maximized` is parsed but has no resolver action yet.
- Wayland role is always empty, so `role` rules never match native toplevels.

REEMIT NEEDED: none (no TS mirror).
