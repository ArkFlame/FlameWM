## Overlay popup migration (open units)

Context: menus are shown as popup windows through `crates/flamewm-desktop/src/menu_popup.rs`
(blank menu, `ui/desktop/menu-popup.html`). The overlays below are still nodes of the desktop
document, so they paint below application windows. Each unit: a popup template with its rows,
a `show` closure as in `menus.rs` (`MenuKind::Blank`), action routing via `take_actions`,
`menu_rects` for outside-press dismissal, and tests for open, clamp to output, action routing and
dismissal. Frame check: `xtest_input :501 click X Y 3` (right click) with an xterm in front.

- U-ENTRY: desktop entry (icon) menu, `desktop-entry-menu` (`ENTRY_ROW_IDS`, `entry_context_menu`).
- U-WHEEL: convert wheel, `desktop-convert-wheel` (`convert_wheel.rs`).
- U-STICKY: sticky note menu, `sticky-menu` (`sticky.rs`).
- U-WIDGETS: `widget-menu`, `widget-gallery`, `widget-config` (`widgets/panels.rs`, `widgets/render.rs`).

Startup state (done): every overlay above is in `TRANSIENT_HIDDEN_IDS`
(`projection/transient.rs`). The test `transient_ids_exist_in_compiled_document_and_every_authored_overlay_is_covered`
checks that each id exists in the compiled document and that each authored overlay is covered.
Startup frame on :501 (`start-shots/root.png`) is clean.
