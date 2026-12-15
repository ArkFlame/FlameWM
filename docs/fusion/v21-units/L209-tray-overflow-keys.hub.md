# L209 tray overflow keyboard hub request

Re-verified against current source after the recent tray_host edits. Workspace version
`0.2.48`, Rust 2024, MSRV 1.89.

## Current source evidence

- `crates/flamewm-shell/src/tray_host.rs:30-43` defines the six fixed slots, the
  `tray.sni.` action prefix, the chevron action `tray.sni.overflow`, and the tray menu rows.
  There is no tray icon overflow popup: the chevron pages the fixed slots
  (`tray_host.rs:65-94`), and `handle_event` (`tray_host.rs:508-608`) handles pointer
  presses/releases only. It has no key branch.
- `crates/flamewm-shell/src/startup.rs:740-755` offers every `SurfaceEvent` to
  `TrayHost::handle_event` first and routes the unconsumed ones through
  `ShellLoop::route_event`, so a key handler in the tray host would be reachable once keys
  reach the panel.
- No `ContextMenuKind` variant represents tray icon overflow. The existing variants are
  task, workspace, taskbar, task overflow, Start app, and the tray item dbusmenu
  (`crates/flamewm-shell/src/runtime.rs:205`).
- The open tray item menu already has the keyboard branches the mission asks for at the
  popup level: row ids in `event_router/overflow_keys.rs:53-67`, arrow/Home/End steps at
  `:86-109`, Enter/Space activation at `:113-125`; dispatch in
  `event_router/route.rs:250-272` and `:328-330`; tray row activation at `:742-752`;
  Escape closes transients at `:212-224` through `runtime/lifecycle.rs:165-184`.
- Escape focus restore exists at the X boundary: `hide` releases the popup grab
  (`flamewm-render-x11/src/surface_controller/window_state.rs:22-34`), and the grab release
  calls `popup_restore_focus` (`window_state.rs:226-240`, see also `:258-273`). There is no
  tray icon focus to restore because the panel never takes keyboard focus.
- Panel keyboard focus is not enabled. `UiDocument::with_keyboard_focus`
  (`flamewm-ui-document/src/template.rs:333-340`) is only called by Settings
  (`flamewm-settings/src/view.rs:16`) and the Archiver (`flamewm-archiver-app/src/window.rs:320`).
  The focus owner handles only Tab and Enter/Space
  (`flamewm-ui-document/src/focus.rs:130-146`), never arrow keys.
- `ui/shell/flamewm.css` has no `.tray-button:focus-visible` rule (only
  `.start-app:focus-visible` at line 118 and `.usage-close:focus-visible` at line 376), so
  even a focused tray button would be invisible today.
- No `.vendor` precedent was usable: the local `plasma-workspace` checkout has no
  system tray applet, and `plasma-desktop` ships no systemtray applet. Nothing was copied
  or derived from an unverified reference.

## Exact parent-owned changes required

1. Opt the panel document into keyboard focus with `with_keyboard_focus()` in the shell
   surface creation path (`startup.rs`). Every tray button already carries a
   `data-action`, so Tab then reaches them and Enter/Space dispatch the action
   (`tray.sni.N` or `tray.sni.overflow`) through the existing `TrayHost` release path.
2. Add roving arrow focus inside `#tray-group`: while the focused action starts with
   `tray.sni.`, map Left/Right/Up/Down/Home/End over the visible tray buttons in document
   order and call `set_focus_node`. The focus owner does not do this
   (`focus.rs:130-146`); the event router is the correct owner because the tray host
   cannot read the panel document focus.
3. Add a visible `.tray-button:focus-visible` outline using the existing focus-ring token
   in `ui/shell/flamewm.css`; without it the keyboard path is an invisible control.
4. Decide the Escape contract: with focus inside the tray group, clear or restore focus at
   the document level. If the intended popup is the tray item menu, that branch already
   closes and restores X focus (route/lifecycle/window_state lines above).
5. A real KDE-like overflow popup listing hidden icons needs a new shell surface or a
   dedicated popup owner plus a context-menu/model variant; that is a larger hub than this
   unit and should be one explicit design decision, not a tray-host-local state.

Until 1-3 are authorized/applied, keyboard state added inside `tray_host.rs` alone would
be unreachable, so this unit does not land it.
