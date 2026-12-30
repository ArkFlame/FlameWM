use super::menu_popup::{MenuPopup, popup_backdrop, with_popup_document};
use super::*;
use flamewm_desktop_core::device_space::{logical_point, logical_rect};

pub(crate) fn hide_menus(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    hide_menu_parts(document, &mut state.menu_rects, &mut state.menu_popup)
}

/// `hide_menus` over its parts. The blank menu lives in its own popup window, so hiding it is a
/// window operation; the rest are nodes of the desktop document.
pub(crate) fn hide_menu_parts(
    document: &mut impl UiDocumentAccess,
    menu_rects: &mut Vec<Rect>,
    popup: &mut Option<MenuPopup>,
) -> Result<(), String> {
    menu_rects.clear();
    if let Some(popup) = popup.as_mut() {
        popup.hide()?;
    }
    widgets::hide_panels(document)
}

/// The menu popup window is shared by the blank, entry and sticky menus, so each one shows its own
/// root and hides the other roots. Stale rows never survive a switch between menu kinds.
pub(crate) fn hide_other_popup_roots(
    popup_document: &mut impl UiDocumentAccess,
    keep: &str,
) -> Result<(), String> {
    // Native shaping must follow the visible panel, whose radius can differ from the
    // transparent document body. This also switches away from the circular wheel.
    popup_document.surface_root(keep)?;
    for root in POPUP_MENU_ROOTS {
        if root != keep {
            popup_document.visible(root, false)?;
        }
    }
    Ok(())
}

/// Roots of the menus hosted by the menu popup window (`ui/desktop/menu-popup.html`).
const POPUP_MENU_ROOTS: [&str; 5] = [
    "desktop-menu",
    "desktop-entry-menu",
    "sticky-menu",
    "desktop-convert-wheel",
    "widget-menu",
];

/// Whether any menu or the delete confirm is shown. Gates the root press observer.
pub(crate) fn menus_open(menu_rects: &[Rect]) -> bool {
    !menu_rects.is_empty()
}

/// Whether a root press at logical `(x, y)` lands outside every rect.
pub(crate) fn press_outside_menus(rects: &[Rect], x: f32, y: f32) -> bool {
    let (x, y) = (x.round() as i32, y.round() as i32);
    !rects
        .iter()
        .any(|rect| x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom())
}

/// Closes the open menus and delete confirm when a root press lands outside them.
/// Presses inside a menu belong to its own action path; nothing open means no-op.
pub(crate) fn close_menus_on_outside_press(
    press: &RawPress,
    document: &mut impl UiDocumentAccess,
    menu_rects: &mut Vec<Rect>,
    menu: &mut Option<MenuState>,
    pending_delete: &mut Option<Vec<PathBuf>>,
    popup: &mut Option<MenuPopup>,
) -> Result<(), String> {
    if !menus_open(menu_rects) || !press_outside_menus(menu_rects, press.x, press.y) {
        return Ok(());
    }
    // Drop the semantic owner before hiding the nodes. A subsequent document
    // rebuild must not resurrect a menu dismissed on the previous frame.
    *menu = None;
    *pending_delete = None;
    hide_menu_parts(document, menu_rects, popup)?;
    hide_confirm(document, menu_rects)
}

pub(crate) fn hide_confirm(
    document: &mut impl UiDocumentAccess,
    menu_rects: &mut Vec<Rect>,
) -> Result<(), String> {
    menu_rects.clear();
    document.visible("desktop-confirm", false)?;
    projection::clear_menu_backdrop(document, "desktop-confirm")
}

/// One-time notice after the first organized download. The latch is persisted before this runs.
pub(crate) fn show_downloads_notice(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let bounds = grid_for_output(state, &live_output(state, &state.pointer_output)).work_area;
    let (width, height) = (420, 150);
    let x = bounds.x + (bounds.width - width) / 2;
    let y = bounds.y + (bounds.height - height) / 2;
    document.text(
        "downloads-notice-text",
        flamewm_downloads_core::NOTICE_TEXT.to_owned(),
    )?;
    document.position("downloads-notice", x as f32, y as f32)?;
    document.size("downloads-notice", width as f32, height as f32)?;
    projection::project_menu_surface(document, "downloads-notice", &state.settings)?;
    document.visible("downloads-notice", true)
}

/// The output a pending confirm names: that of its first item, while the item is still listed.
/// Covers the delete confirm and the multi-select open confirm.
fn confirm_item_output(state: &DesktopState) -> Option<OutputId> {
    let path = state
        .pending_delete
        .as_ref()
        .and_then(|paths| paths.first())
        .or_else(|| {
            state
                .pending_open_batch
                .as_ref()
                .and_then(|items| items.first().map(|(_, path)| path))
        })?;
    state
        .model
        .items()
        .find(|item| &item.path == path)
        .map(|item| item.output.clone())
}

pub(crate) fn show_confirm(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let parts = confirm_menu_parts();
    let measured = context_menu_size(&parts, flamewm_ui_core::context_menu::MIN_ROW_WIDTH);
    let size = (measured.width, measured.height);
    // The Empty Trash confirm names no item, so it opens on the pointer's output.
    let output = confirm_item_output(state).unwrap_or_else(|| state.pointer_output.clone());
    let bounds = grid_for_output(state, &live_output(state, &output)).work_area;
    let center = Point::new(
        bounds.x + (bounds.width - size.0) / 2,
        bounds.y + (bounds.height - size.1) / 2,
    );
    let placed = clamp_menu_anchor(bounds, Rect::new(center.x, center.y, size.0, size.1), size);
    let (text, action_label) = if let Some(items) = state.pending_open_batch.as_ref() {
        (format!("Open {} items?", items.len()), "Open All")
    } else if state.pending_delete.as_ref().is_some_and(Vec::is_empty) {
        (
            "Empty the Trash? Its items cannot be restored.".to_owned(),
            "Empty Trash",
        )
    } else if state
        .pending_delete
        .as_ref()
        .is_some_and(|paths| paths.len() > 1)
    {
        (
            format!(
                "Move {} items to Trash?",
                state.pending_delete.as_ref().map_or(0, Vec::len)
            ),
            "Move to Trash",
        )
    } else {
        ("Move to Trash?".to_owned(), "Move to Trash")
    };
    document.text("confirm-text", text)?;
    document.text("confirm-delete", action_label.to_owned())?;
    document.position("desktop-confirm", placed.x as f32, placed.y as f32)?;
    document.size("desktop-confirm", placed.width as f32, placed.height as f32)?;
    projection::project_menu_surface(document, "desktop-confirm", &state.settings)?;
    state.menu_rects.push(placed);
    document.visible("desktop-confirm", true)
}

pub(crate) fn sync_menu(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let _total = context_open_total_point().start();
    if state.menu.is_none() {
        // Nothing to show. Every show path pushes into `menu_rects`, so an empty vector means
        // the menu nodes are already hidden: a hide pass here would issue a dozen no-op writes
        // (and backdrop clears) on every projection sync of an ordinary desktop. An open delete
        // confirm owns those rects while the menus are already hidden, so leaving them in place
        // keeps its outside-press close path armed.
        if state.pending_delete.is_some()
            || state.pending_open_batch.is_some()
            || state.menu_rects.is_empty()
        {
            return Ok(());
        }
        return hide_menus(document, state);
    }
    {
        let _close = context_open_close_point().start();
        // An open blank or entry menu is re-projected and re-shown in place below; hiding its popup
        // first would unmap and remap the window on every sync (visible flicker).
        if matches!(
            state.menu.as_ref().map(|menu| menu.kind),
            Some(
                MenuKind::Blank
                    | MenuKind::Entry
                    | MenuKind::Sticky
                    | MenuKind::ConvertWheel
                    | MenuKind::Widget
            )
        ) {
            hide_menu_parts(document, &mut state.menu_rects, &mut None)?;
        } else {
            hide_menus(document, state)?;
        }
    }
    let Some(menu) = state.menu.as_ref() else {
        return Ok(());
    };
    let menu_kind = menu.kind;
    let menu_anchor = menu.anchor;
    let selected_id = menu.selected_id.clone();
    // One grid resolution per open: every branch below reads the same output's work area and
    // scale, and the old code walked the output map again for each read.
    let menu_grid = grid_for_output(state, &menu.output);
    let menu_bounds = menu_grid.work_area;
    match menu_kind {
        MenuKind::Blank => {
            let rows = {
                let _project = context_open_project_point().start();
                blank_context_menu(state.sticky.store.enabled())
            };

            // The blank menu is a DropdownMenu popup window: it stacks above normal windows, which
            // the desktop window (kept below them) cannot do. The logical window rect is also the
            // `menu_rects` entry, so outside-press dismissal tracks the window's real extent.
            let parts = blank_menu_parts(rows.len());
            let (logical, placed) = scaled_menu_geometry(
                menu_bounds,
                menu_anchor,
                &parts,
                menu_grid.entry_scale_percent,
            );
            let settings = &state.settings;
            let scale = menu_document_scale(
                flamewm_ui_x11::device_scale(),
                menu_grid.entry_scale_percent,
            );
            let backdrop = popup_backdrop(settings);
            let state_show_icons = setting_bool(settings, SHOW_DESKTOP_ICONS, true);
            let popup = state
                .menu_popup
                .as_mut()
                .ok_or_else(|| "desktop menu popup unavailable".to_owned())?;
            popup.show(
                (
                    placed.x,
                    placed.y,
                    placed.width as u32,
                    placed.height as u32,
                ),
                scale,
                backdrop,
                |popup_document| {
                    hide_other_popup_roots(popup_document, "desktop-menu")?;
                    for id in BLANK_ROW_IDS {
                        // Seven rows: a linear scan beats building a set on every open.
                        let shown = rows.iter().any(|action| blank_row_id(*action) == id);
                        popup_document.visible(id, shown)?;
                    }
                    let check = if state_show_icons { "✓" } else { "\u{200b}" };
                    popup_document.text("menu-row-icons-check", check.to_owned())?;
                    popup_document.position("desktop-menu", 0.0, 0.0)?;
                    popup_document.size(
                        "desktop-menu",
                        logical.width as f32,
                        logical.height as f32,
                    )?;
                    projection::project_menu_surface(popup_document, "desktop-menu", settings)?;
                    popup_document.visible("desktop-menu", true)
                },
            )?;
            state.menu_rects.push(placed);
            context_open_counter().increment();
        }
        MenuKind::Entry => {
            // One model scan feeds both rows: the kind test and the convert probe read the
            // same selected item and used to walk the item list twice.
            let selected_item = selected_id
                .as_ref()
                .and_then(|id| state.model.items().find(|item| &item.id == id));
            let is_trash =
                selected_item.is_some_and(|item| item.kind == DesktopItemKind::TrashPseudo);
            let convertible = selected_item.is_some_and(|item| {
                item.kind == DesktopItemKind::File && !offered_formats(&item.path).is_empty()
            });
            // The entry menu is a DropdownMenu popup like the blank menu, so it stacks above
            // applications; the desktop window cannot do that. Same rect rules as before.
            let plan = {
                let _project = context_open_project_point().start();
                plan_entry_menu(
                    menu_bounds,
                    menu_anchor,
                    is_trash,
                    convertible,
                    menu_grid.entry_scale_percent,
                )
            };
            let rows = &plan.rows;
            let placed = plan.rect;
            let scale = menu_document_scale(
                flamewm_ui_x11::device_scale(),
                menu_grid.entry_scale_percent,
            );
            let settings = &state.settings;
            let backdrop = popup_backdrop(settings);
            let popup = state
                .menu_popup
                .as_mut()
                .ok_or_else(|| "desktop menu popup unavailable".to_owned())?;
            popup.show(
                (
                    placed.x,
                    placed.y,
                    placed.width as u32,
                    placed.height as u32,
                ),
                scale,
                backdrop,
                |popup_document| {
                    hide_other_popup_roots(popup_document, "desktop-entry-menu")?;
                    for id in ENTRY_ROW_IDS {
                        // Six rows: a linear scan beats building a set on every open.
                        let shown = rows.iter().any(|action| entry_row_id(*action) == id);
                        popup_document.visible(id, shown)?;
                    }
                    popup_document.position("desktop-entry-menu", 0.0, 0.0)?;
                    popup_document.size(
                        "desktop-entry-menu",
                        plan.logical.width as f32,
                        plan.logical.height as f32,
                    )?;
                    projection::project_menu_surface(
                        popup_document,
                        "desktop-entry-menu",
                        settings,
                    )?;
                    popup_document.visible("desktop-entry-menu", true)
                },
            )?;
            state.menu_rects.push(placed);
            context_open_counter().increment();
        }
        MenuKind::ConvertWheel => {
            // The wheel is a DropdownMenu popup like the other desktop menus, so it stacks above
            // applications. Its nodes, labels and hover highlight live in the popup document.
            // Recreate hover state on the next movement; never carry a sector from an earlier
            // file or workspace into this wheel.
            state.wheel_hover = None;
            let path = selected_id
                .as_ref()
                .and_then(|id| state.model.items().find(|item| &item.id == id))
                .map(|item| item.path.clone());
            let mode = state.wheel_mode;
            // Same contract as the context menus: the wheel is authored in css px, its window is
            // css x entry logical px, and its document is drawn at device x entry. The output scale
            // is applied once, by the compositor to the whole window, so it must not size it here.
            let logical = convert_wheel::WHEEL_SIZE as i32;
            let window = scale_menu_px(logical, menu_grid.entry_scale_percent);
            let placed = menu_placement_logical(
                flamewm_ui_x11::device_scale(),
                menu_bounds,
                menu_anchor,
                (window, window),
            );
            let scale = menu_document_scale(
                flamewm_ui_x11::device_scale(),
                menu_grid.entry_scale_percent,
            );
            let settings = &state.settings;
            let accent = accent_color(settings);
            let backdrop = popup_backdrop(settings);
            let popup = state
                .menu_popup
                .as_mut()
                .ok_or_else(|| "desktop menu popup unavailable".to_owned())?;
            popup.show(
                (
                    placed.x,
                    placed.y,
                    placed.width as u32,
                    placed.height as u32,
                ),
                scale,
                backdrop,
                |popup_document| {
                    hide_other_popup_roots(popup_document, "desktop-convert-wheel")?;
                    popup_document.visible("convert-wheel-highlight", false)?;
                    set_wheel_slot_labels(popup_document, mode, path.as_deref())?;
                    popup_document.text_ref("convert-wheel-hub-text", mode.label())?;
                    popup_document.position("desktop-convert-wheel", 0.0, 0.0)?;
                    popup_document.size("desktop-convert-wheel", logical as f32, logical as f32)?;
                    // Same Surfaces palette/transparency/blur as Start and other menus;
                    // force a round mask because this control is a radial wheel.
                    projection::project_menu_surface(
                        popup_document,
                        "desktop-convert-wheel",
                        settings,
                    )?;
                    popup_document.corner_radius("desktop-convert-wheel", 164.0)?;
                    popup_document.background("convert-wheel-hub", UiColor { a: 64, ..accent })?;
                    for id in convert_wheel::SLOT_IDS {
                        popup_document.foreground(
                            id,
                            UiColor {
                                r: 244,
                                g: 246,
                                b: 251,
                                a: 255,
                            },
                        )?;
                    }
                    popup_document.visible("desktop-convert-wheel", true)
                },
            )?;
            state.menu_rects.push(placed);
        }
        MenuKind::Widget => {
            // The widget menu is a DropdownMenu popup like the sticky menu. Its rows are written to the
            // popup document, so the window stacks above applications.
            let rows = with_popup_document(state, |popup_document, state| {
                widgets::widget_menu_rows(popup_document, state)
            })?;
            if rows == 0 {
                state.menu = None;
                return Ok(());
            }
            let parts = blank_menu_parts(rows);
            let (logical, placed) = scaled_menu_geometry(
                menu_bounds,
                menu_anchor,
                &parts,
                menu_grid.entry_scale_percent,
            );
            let scale = menu_document_scale(
                flamewm_ui_x11::device_scale(),
                menu_grid.entry_scale_percent,
            );
            let settings = &state.settings;
            let backdrop = popup_backdrop(settings);
            let popup = state
                .menu_popup
                .as_mut()
                .ok_or_else(|| "desktop menu popup unavailable".to_owned())?;
            popup.show(
                (
                    placed.x,
                    placed.y,
                    placed.width as u32,
                    placed.height as u32,
                ),
                scale,
                backdrop,
                |popup_document| {
                    hide_other_popup_roots(popup_document, "widget-menu")?;
                    popup_document.position("widget-menu", 0.0, 0.0)?;
                    popup_document.size(
                        "widget-menu",
                        logical.width as f32,
                        logical.height as f32,
                    )?;
                    projection::project_menu_surface(popup_document, "widget-menu", settings)?;
                    popup_document.visible("widget-menu", true)
                },
            )?;
            state.menu_rects.push(placed);
        }
        MenuKind::WidgetGallery => {
            widgets::place_gallery(document, state, menu_bounds)?;
        }
        MenuKind::WidgetConfig => {
            widgets::place_config(document, state, menu_bounds)?;
        }
        MenuKind::Sticky => {
            // The sticky menu is a DropdownMenu popup like the blank and entry menus, so it stacks
            // above applications. Same desktop-px rect rules as the menu it replaces.
            let parts = {
                let _project = context_open_project_point().start();
                sticky_menu_parts()
            };
            let (logical, placed) = scaled_menu_geometry(
                menu_bounds,
                menu_anchor,
                &parts,
                menu_grid.entry_scale_percent,
            );
            let scale = menu_document_scale(
                flamewm_ui_x11::device_scale(),
                menu_grid.entry_scale_percent,
            );
            let settings = &state.settings;
            let backdrop = popup_backdrop(settings);
            let popup = state
                .menu_popup
                .as_mut()
                .ok_or_else(|| "desktop menu popup unavailable".to_owned())?;
            popup.show(
                (
                    placed.x,
                    placed.y,
                    placed.width as u32,
                    placed.height as u32,
                ),
                scale,
                backdrop,
                |popup_document| {
                    hide_other_popup_roots(popup_document, "sticky-menu")?;
                    popup_document.position("sticky-menu", 0.0, 0.0)?;
                    popup_document.size(
                        "sticky-menu",
                        logical.width as f32,
                        logical.height as f32,
                    )?;
                    projection::project_menu_surface(popup_document, "sticky-menu", settings)?;
                    popup_document.visible("sticky-menu", true)
                },
            )?;
            state.menu_rects.push(placed);
            context_open_counter().increment();
        }
    }
    Ok(())
}

/// Device-px extent of a logical desktop-px extent at `percent` (half up). A menu window is placed
/// at this size while its document is scaled by the same percent, so both must agree.
pub(crate) fn scale_menu_px(value: i32, percent: u16) -> i32 {
    ((i64::from(value) * i64::from(percent) + 50) / 100).clamp(0, i64::from(i32::MAX)) as i32
}

/// Scale a menu document is drawn at: `XWayland` device px per css px, times the entry (icon)
/// preference. `flamewm_ui_x11::SurfaceRuntime::apply_output_scale` then reports `scale / device`,
/// which is the entry factor, so the window's logical size is css × entry and its X size is
/// css × entry × device. The output scale is left to the compositor, which scales the whole window
/// (like its blur tile) by the output. Scaling by the output here as well drew the window 1.25×
/// too large at 125% in sharp mode, and the blur followed the window.
pub(crate) fn menu_document_scale(device: f64, entry_percent: u16) -> f32 {
    (device * f64::from(entry_percent) / 100.0) as f32
}

/// Logical window size and clamped placement for a context menu. `percent` is the entry (icon)
/// preference, not the output's visual scale; see [`menu_document_scale`].
fn scaled_menu_geometry(
    work_area: Rect,
    anchor: Point,
    parts: &[flamewm_ui_core::context_menu::MenuPart],
    percent: u16,
) -> (flamewm_api::Size, Rect) {
    scaled_menu_geometry_at(
        flamewm_ui_x11::device_scale(),
        work_area,
        anchor,
        parts,
        percent,
    )
}

/// [`scaled_menu_geometry`] at an explicit device scale. `work_area` and `anchor` are device px
/// (the desktop surface's pointer and grid space); the returned size and placement are logical,
/// the units `move_resize` and `menu_rects` use.
fn scaled_menu_geometry_at(
    device: f64,
    work_area: Rect,
    anchor: Point,
    parts: &[flamewm_ui_core::context_menu::MenuPart],
    percent: u16,
) -> (flamewm_api::Size, Rect) {
    let logical = context_menu_size(parts, flamewm_ui_core::context_menu::MIN_ROW_WIDTH);
    let size = (
        scale_menu_px(logical.width, percent),
        scale_menu_px(logical.height, percent),
    );
    let placed = menu_placement_logical(device, work_area, anchor, size);
    (logical, placed)
}

/// Logical rect for a `size` logical-px window anchored at a device-px `anchor` and kept inside the
/// device-px `work_area`. Converting both inputs once here keeps the placement in the logical space
/// the menus are shown in; mixing device-px anchors with logical sizes offset the menu at scale.
pub(crate) fn menu_placement_logical(
    device: f64,
    work_area: Rect,
    anchor: Point,
    size: (i32, i32),
) -> Rect {
    let anchor = logical_point(anchor, device);
    clamp_menu_anchor(
        logical_rect(work_area, device),
        Rect::new(anchor.x, anchor.y, size.0, size.1),
        size,
    )
}

/// What one entry-menu open shows, computed without a window: the rows (`entry_context_menu`)
/// and the desktop-px rect, clamped into the output's work area by the shared menu rule.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EntryMenuPlan {
    pub(crate) rows: Vec<EntryMenuAction>,
    pub(crate) rect: Rect,
    pub(crate) logical: flamewm_api::Size,
}

pub(crate) fn plan_entry_menu(
    work_area: Rect,
    anchor: Point,
    is_trash: bool,
    convertible: bool,
    percent: u16,
) -> EntryMenuPlan {
    plan_entry_menu_at(
        flamewm_ui_x11::device_scale(),
        work_area,
        anchor,
        is_trash,
        convertible,
        percent,
    )
}

/// [`plan_entry_menu`] at an explicit device scale; `work_area` and `anchor` are device px.
pub(crate) fn plan_entry_menu_at(
    device: f64,
    work_area: Rect,
    anchor: Point,
    is_trash: bool,
    convertible: bool,
    percent: u16,
) -> EntryMenuPlan {
    let rows = entry_context_menu(is_trash, convertible);
    let (logical, rect) = scaled_menu_geometry_at(
        device,
        work_area,
        anchor,
        &entry_menu_parts(rows.len()),
        percent,
    );
    EntryMenuPlan {
        rows,
        rect,
        logical,
    }
}

/// Prefer the next grid cell horizontally; never obscure a real desktop item.
pub(crate) fn preview_cell_for(source: Cell, grid: GridConfig, occupied: &BTreeSet<Cell>) -> Cell {
    let total = grid.columns.max(1).saturating_mul(grid.rows.max(1));
    let start = source
        .row
        .saturating_mul(grid.columns.max(1))
        .saturating_add(source.column);
    for offset in 1..=total {
        let index = (start + offset).rem_euclid(total);
        let cell = Cell::new(
            index.rem_euclid(grid.columns.max(1)),
            index.div_euclid(grid.columns.max(1)),
        );
        if !occupied.contains(&cell) {
            return cell;
        }
    }
    source
}

pub(crate) fn sync_conversion_preview(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let Some(preview) = state.conversion_preview.as_ref() else {
        return Ok(());
    };
    let outcome = preview
        .result
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let Some(outcome) = outcome else {
        return Ok(());
    };
    let Some(preview) = state.conversion_preview.take() else {
        document.visible("desktop-convert-preview", false)?;
        return Ok(());
    };
    document.visible("desktop-convert-preview", false)?;
    match outcome {
        Ok(path) => {
            state.model.set_position(
                path,
                StoredPosition {
                    output: preview.output,
                    cell: preview.cell,
                },
            );
            rescan_desktop(state)?;
            refresh_launchers(state);
            if let Err(error) = LayoutStore::persist(&state.layout_path, state.model.positions()) {
                report_action_failure("save converted placement", format!("{error:?}"));
            }
            sync_document(document, state)?;
        }
        Err(error) => report_action_failure("conversion", error),
    }
    Ok(())
}

pub(crate) fn show_conversion_preview(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    destination: &Path,
    output: &OutputId,
    cell: Cell,
) -> Result<(), String> {
    let grid = grid_for_output(state, output);
    let scale = grid.visual_scale_percent();
    let factor = f32::from(scale) / 100.0;
    let point = grid.cell_to_pixel(cell);
    document.position("desktop-convert-preview", point.x as f32, point.y as f32)?;
    document.size("desktop-convert-preview", 82.0 * factor, 82.0 * factor)?;
    document.position("desktop-convert-preview-icon", 18.0 * factor, 5.0 * factor)?;
    document.size("desktop-convert-preview-icon", 44.0 * factor, 44.0 * factor)?;
    document.position("desktop-convert-preview-label", 2.0 * factor, 52.0 * factor)?;
    document.size(
        "desktop-convert-preview-label",
        76.0 * factor,
        30.0 * factor,
    )?;
    for id in [
        "desktop-convert-preview-line-1",
        "desktop-convert-preview-line-2",
    ] {
        document.size(id, 76.0 * factor, 15.0 * factor)?;
        document.font_size(id, 13.0 * factor)?;
    }
    document.position("desktop-convert-preview-status", 0.0, 71.0 * factor)?;
    document.size(
        "desktop-convert-preview-status",
        82.0 * factor,
        11.0 * factor,
    )?;
    document.font_size("desktop-convert-preview-status", 9.0 * factor)?;
    let name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Converted file");
    let [first, second] =
        flamewm_desktop_core::presentation::desktop_label_lines(name, 76.0 * factor, 13.0 * factor);
    document.text("desktop-convert-preview-line-1", first)?;
    document.text("desktop-convert-preview-line-2", second)?;
    projection::project_conversion_preview_icon_scaled(
        document,
        &mut state.icons,
        destination,
        scale,
    )?;
    document.visible("desktop-convert-preview", true)
}
