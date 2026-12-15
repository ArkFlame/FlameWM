# L210 breadcrumb overflow shared-hub request

`crates/flamewm-explorer/src/app/projection.rs` now folds the leading crumbs that do not fit the
address bar into a `…` crumb (`crumb_fold`/`project_crumbs`). The chevron keeps the folded slot's
existing `explorer.breadcrumb.<slot>` action, so activating it navigates to the deepest folded
ancestor and repeated activations walk up the path. A true menu that lists every folded ancestor
needs the shared pieces below; they are outside this unit's sole owned source path.

## Template (`ui/explorer/explorer.html`, `ui/explorer/explorer.css`)

- Inside `#address`, after the `address-edit` button and before `crumb-sep-0`, add:
  `<button id="crumb-overflow" class="breadcrumb crumb-overflow" data-action="explorer.breadcrumb.overflow" aria-label="Show parent folders" hidden>…</button>`
- After `#context-popup`, add one popup with one row per breadcrumb slot:
  `<div id="crumb-popup" class="context crumb-popup" hidden>` containing, for `i` in `0..6`,
  `<button id="crumb-menu-{i}" class="menu-row" data-action="explorer.breadcrumb.menu.{i}" hidden><span id="crumb-menu-label-{i}"></span></button>`.
- Style `.crumb-overflow { padding:0 4px; }` and `.crumb-popup { position:absolute; }` (reuse the
  existing `.context` row metrics; no new visual system).

## Model (`crates/flamewm-explorer/src/main.rs`)

- Keep `breadcrumbs(path)` as the bounded visible suffix (it is the slot/action contract).
- Add `fn breadcrumb_hidden(path:&Path)->Vec<(String,PathBuf)>` returning the ancestors above that
  suffix (the same component walk, keeping labels and exact ancestor paths; empty for remote
  paths). This is the list the menu shows, in root-to-parent order.
- Add `crumb_menu:Option<(f32,f32)>` to `ExplorerApp` (anchor point of the open popup) and
  initialize it to `None` in `app/lifecycle.rs`.

## Dispatch (`crates/flamewm-explorer/src/app/input.rs`)

- On `explorer.breadcrumb.overflow` release with button 1: toggle `crumb_menu` at the event point.
- On `explorer.breadcrumb.menu.{i}` release with button 1: navigate to `breadcrumb_hidden(path)[i]`
  and close the menu.
- Close `crumb_menu` on the existing outside-press and Escape paths, next to `context`, and do not
  let a stale `i` survive a path change (recompute the hidden list when dispatching).

## Projection follow-up (L210, after the hub lands)

`projection.rs` will show `crumb-overflow` when `breadcrumb_hidden` is non-empty, label and show
`crumb-menu-{i}` from the open-menu state, and position `crumb-popup` at the anchor. It will keep
the current width fold for the inline bar. This split keeps the template/action contract shared
while the projection stays with L210.
