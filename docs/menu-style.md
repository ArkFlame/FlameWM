# Menu style: one selected row everywhere

Every menu row in the workspace (taskbar, task, workspace, tray and desktop context menus,
explorer's context popup, the dock menu, the task manager's menus, the assistant's model
picker) uses one style. The
style is the Start menu category hover: a brighter wash plus a 1px outline in the live accent.

## Where it is defined

| What | Owner |
| --- | --- |
| Panel, row, header, separator, selected row (CSS) | `ui/shared/menu.css` |
| Selected wash and outline tokens (CSS) | `--accent-select` (alpha `0x66`), `--accent-select-edge` (alpha `0x99`) |
| Token alphas (Rust) | `flamewm_ui_core::context_menu::MENU_SELECT_WASH_ALPHA` / `MENU_SELECT_EDGE_ALPHA` |
| Native Start projection | `crates/flamewm-shell/src/projection/start.rs` reads the same constants |
| Skin recipe | `crates/flamewm-skin/src/recipes/menu.rs` (`CONTEXT_MENU.hover` / `.edge`) |

The tokens are render-compiler built-ins (`crates/flamewm-render-compiler/src/compile/vars.rs`).
Every runtime accent palette that already projects `--accent-soft` also projects both tokens:
the shell (`settings_projection/palette.rs`), the desktop (`settings_values.rs`), the explorer
(`theme.rs`) and the task manager (`app.rs`). A new surface that restyles menus must do the same.

## Class convention

```html
<section class="context-menu" role="menu">
  <div class="menu-header">Heading</div>
  <button class="menu-row" role="menuitem"><img src="..." alt="">Open</button>
  <button class="menu-row is-selected" role="menuitem">Keyboard selected</button>
  <div class="menu-separator"></div>
  <button class="menu-row" role="menuitem">Delete</button>
</section>
```

- `.context-menu`: the panel (position it with a local rule such as `left`/`top`, nothing else).
- `.menu-row`: an action row. Hover (`:hover`), `.is-selected` and keyboard focus (`:focus-visible`)
  paint the shared selected style. `:active` paints the pressed fill. Labels are left aligned.
- Menu items that are not `.menu-row` (widget cards, steps, add buttons) reuse the same two tokens:
  `background:var(--accent-select); border-color:var(--accent-select-edge)` and a 1px border slot.
- `.menu-header`: a non-interactive heading row.
- `.menu-separator`: a divider.

## Using it in a document

Link the shared sheet before any surface sheet, so surface rules can only add placement or a
local geometry override:

```html
<link rel="stylesheet" href="../base/base.css">
<link rel="stylesheet" href="../shared/menu.css">
<link rel="stylesheet" href="explorer.css">
```

Shell pages do not need the link: `crates/flamewm-shell/build.rs` compiles `menu.css` into every
shell page. Desktop `menu.css` is concatenated by `crates/flamewm-desktop/build.rs`.

## Rules

- Do not define `.context-menu`, `.menu-row` (or its states), `.menu-header` or `.menu-separator`
  outside `ui/shared/menu.css`. The drift test `menu_selectors_are_owned_by_shared_sheet_in_every_menu_surface`
  (in `crates/flamewm-ui-core/src/context_menu.rs`) fails when you do.
- Do not write a menu hover colour by hand. Use `var(--accent-select)`.
- Local overrides are allowed for placement and geometry, for example `.dock-menu .menu-row`
  (28px rows) or `.context { left; top; width }` in explorer.
- Native-drawn menus take the same alphas from `flamewm_ui_core::context_menu`, not literals.
- A dropdown trigger (settings `.select-box`) is a control, not a menu. Only the menu it opens uses
  these classes.

## Keyboard

Up and Down in the Start flyout wrap around the whole list, like the category rail. The ring is
the visible app rows, then the visible session rows. Up from the first app row enters the last
session row (or the last app row when there are none). Down from the last session row, or from
the last app row when there are none, returns to the first app row.
