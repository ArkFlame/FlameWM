V21-DONE
# L209-tray-overflow-keys

## Ownership
May edit crates/flamewm-shell/src/event_router/overflow_keys.rs and tray_host.rs (re-read; recently changed). Edit only; never delete a file.

## Mission
Tray overflow popup: arrow keys move focus between icons, Enter activates, Esc closes and returns focus; verify each branch has a handler; cite file:line.

## Evidence (re-verified against current source)

- There is no tray icon overflow popup. `tray_host.rs:30-43` defines six fixed slots, the
  `tray.sni.` prefix, the chevron action `tray.sni.overflow` and the tray menu rows; the
  chevron pages the fixed slots (`tray_host.rs:65-94`).
- `tray_host.rs:511-608` handles pointer press/release only; it has no key branch.
  `startup.rs:740-755` offers every surface event to it before normal routing.
- The open tray item menu popup does have the keyboard branches: row ids at
  `event_router/overflow_keys.rs:53-67`, arrow/Home/End at `:86-109`, Enter/Space at
  `:113-125`; dispatch at `event_router/route.rs:250-272`, activation at `:328-330`, tray
  row activation at `:742-752`, Escape close at `:212-224` through
  `runtime/lifecycle.rs:165-184`. Grab release restores X focus
  (`flamewm-render-x11/src/surface_controller/window_state.rs:22-34`, `:226-240`).
- The panel never takes keyboard focus: `UiDocument::with_keyboard_focus`
  (`flamewm-ui-document/src/template.rs:333-340`) is only used by Settings and the
  Archiver, and the focus owner handles only Tab and Enter/Space
  (`flamewm-ui-document/src/focus.rs:130-146`), never arrow keys. `ui/shell/flamewm.css`
  has no tray focus-ring rule. Therefore no tray icon or chevron can be focused or
  arrow-navigated today.
- `.vendor` has no usable tray precedent: the local `plasma-workspace` checkout has no
  system tray applet and `plasma-desktop` ships none. Nothing was derived from an
  unverified reference.
- Workspace version read from `Cargo.toml`: `0.2.48`, Rust 2024, MSRV 1.89.
  `scripts/version` invokes Python, which this task forbids, so it was not run.

## Status: partial

- Landed one source-confirmed tray-host fix: a press now remembers the item in its slot
  (`PressedSlot`, `tray_host.rs:181-184`, `:340`), and a release acts only when that slot
  still holds the pressed key (`:511-568`). Before this, an item exiting or reordering while
  the button was held retargeted the release to whatever item moved into the slot, so a
  click could activate or open the menu of the wrong application.
- Files changed:
  - `crates/flamewm-shell/src/tray_host.rs` - press identity guard for tray slot releases.
  - `docs/fusion/v21-units/L209-tray-overflow-keys.hub.md` - exact parent-owned keyboard
    integration request, re-verified after the recent tray edits.
  - `docs/fusion/v21-units/L209-tray-overflow-keys.md` - this record.
- Blocker: the tray overflow keyboard path needs parent-owned panel keyboard focus
  (`startup.rs`), a roving arrow-focus owner in the event router, and a tray focus-ring
  style. `tray_host.rs` cannot read the panel document focus, so local key state would be
  unreachable dead code. The hub file lists the exact changes.
- Next worst problems found: no tray icon overflow popup exists (the chevron pages); panel
  tray buttons are not focusable; disabled tray-menu rows remain navigable because the
  keyboard row list and the projection share a 1:1 row index (`overflow_keys.rs:63-67`,
  `projection/context_menu.rs:83-94`) - skipping them needs both files, a hub change.
- Future acceptance observations (not tests): with the hub applied, Tab enters the tray
  group with a visible ring; arrows move focus only among visible tray buttons and never
  onto a hidden slot; Enter activates the focused item or pages the chevron; Esc restores
  the prior focus; item removal/page change cannot leave focus on a stale slot; the tray
  menu popup keeps its current arrows/Enter/Esc behavior.

Nothing was compiled or tested. `V21-DONE` marks that useful production code landed; the
keyboard mission itself remains blocked on the hub request.
