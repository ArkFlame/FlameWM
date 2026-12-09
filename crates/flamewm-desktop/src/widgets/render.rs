use super::sampling::custom_needs;
use super::*;

/// Values one widget card hands the document: fill, backdrop blur and corner radius.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WidgetSurface {
    pub(crate) fill: UiColor,
    pub(crate) blur: Option<u8>,
    pub(crate) radius: f32,
}

/// Cards without `surface` (the default) draw no fill and request no backdrop blur, so their
/// content sits on the wallpaper. Inheriting cards take the global surface fill and blur;
/// others use their own options.
// The live sync resolves the settings once per sync (`surface_key`); this remains the
// one-shot resolver the surface tests compare against.
#[cfg(test)]
pub(crate) fn widget_surface(widget: &Widget, settings: &SettingsSnapshot) -> WidgetSurface {
    widget_surface_from(widget, &surface_key(settings))
}

/// Resolves the settings-derived inputs once per sync. `surface_fill` reads several settings
/// keys and `surface_blur_percent` another, so the per-slot chrome pass reuses this instead of
/// repeating the lookups for every card.
fn surface_key(settings: &SettingsSnapshot) -> SurfaceKey {
    let blur = projection::surface_blur_percent(settings);
    let fill = flamewm_ui_core::surface::surface_fill(settings);
    SurfaceKey {
        blur: (blur > 0).then_some(blur),
        fill: UiColor {
            r: (fill.rgb >> 16) as u8,
            g: (fill.rgb >> 8) as u8,
            b: fill.rgb as u8,
            a: fill.alpha,
        },
        opacity: flamewm_api::settings::widget_opacity_percent(settings),
        padding: flamewm_api::settings::surface_padding_override(settings),
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn widget_surface_from(widget: &Widget, surface: &SurfaceKey) -> WidgetSurface {
    let radius = WIDGET_RADIUS;
    if !widget.has_surface() {
        return WidgetSurface {
            fill: UiColor {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            },
            blur: None,
            radius,
        };
    }
    if widget.inherits_surface() {
        WidgetSurface {
            fill: surface.fill,
            blur: surface.blur,
            radius,
        }
    } else {
        WidgetSurface {
            fill: color(
                widget.color("background"),
                percent_to_alpha(widget.value("backgroundOpacity")),
            ),
            blur: surface.blur,
            radius,
        }
    }
}

pub(crate) fn assign_layers(document: &mut impl UiDocumentAccess) -> Result<(), String> {
    for slot in 1..=MAX_WIDGETS {
        document.layer(&format!("widget-{slot}"), UiLayer::Content)?;
    }
    // Drag ghost sits above every widget slot while a gesture is live.
    document.layer("widget-ghost", UiLayer::Overlay)?;
    for index in 0..WIDGET_OVERLAY_CELLS {
        document.layer(&format!("widget-slot-{index}"), UiLayer::Overlay)?;
    }
    document.layer("widget-gallery", UiLayer::Popover)?;
    document.layer("widget-config", UiLayer::Popover)
}

pub(super) fn set_alignment(
    document: &mut impl UiDocumentAccess,
    line: &str,
    align: TextAlign,
) -> Result<(), String> {
    document.visible(&format!("{line}-lead"), align != TextAlign::Left)?;
    document.visible(&format!("{line}-trail"), align != TextAlign::Right)
}

pub(super) fn widget_placeholders(state: &DesktopState, time: WallTime) -> Placeholders {
    let widgets = &state.widgets;
    Placeholders {
        username: widgets.username.clone(),
        hostname: widgets.hostname.clone(),
        time: format_time(time, true, false),
        date: format_date(time, false, true),
        weekday: time.weekday_name().to_owned(),
        cpu_percent: widgets.samples.cpu_percent,
        memory_percent: widgets.samples.memory.and_then(MemoryUsage::percent),
        uptime: widgets
            .samples
            .uptime_seconds
            .map(format_uptime)
            .unwrap_or_default(),
    }
}

/// True for widget kinds whose drawn output reads the wall clock. A custom card reads it only
/// when its template names a clock placeholder (`%time%`, `%date%`, `%weekday%`).
fn uses_wall_time(widget: &Widget) -> bool {
    match widget.kind {
        WidgetKind::Clock | WidgetKind::Calendar => true,
        WidgetKind::Custom => custom_needs(&widget.template).clock,
        _ => false,
    }
}

/// Placeholder wall time for a desktop whose widgets never render time. Nothing formats it and
/// the sync key stores `None`, so `chrono::Local::now()` (a timezone lookup) is only read when a
/// clock, calendar or custom template actually consumes the wall clock.
const NO_WALL_TIME: WallTime = WallTime {
    year: 1970,
    month: 1,
    day: 1,
    weekday: 0,
    hour: 0,
    minute: 0,
    second: 0,
};

pub(crate) fn sync_widgets(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    // Covered: skip every write and never store the key, so the resume sync recomputes it.
    if state.widgets.obscured {
        return Ok(());
    }
    // Wall time only reaches the document through time-showing widgets; without one, a
    // second-by-second clock must not force a sync and the local time need not be read at all.
    let needs_time = state.widgets.store.widgets().iter().any(uses_wall_time);
    let time = if needs_time {
        local_wall_time()
    } else {
        NO_WALL_TIME
    };
    // Compare the stored key field by field before formatting anything: an unchanged turn then
    // costs no settings/widget snapshot clone, no date/time formatting and no allocation.
    let time_key = needs_time.then_some(time);
    if let Some(key) = state.widgets.sync_key.as_ref() {
        if sync_key_matches(key, state, state.widgets.store.widgets(), time_key) {
            return Ok(());
        }
        // Only the wall clock differs. Every card's chrome and every non-time widget's content
        // already match the document, so redraw just the time-reading slots and refresh the
        // stored time instead of cloning the settings, widgets, weather and media snapshots.
        // This is the steady state of a seconds clock: one second costs one clock slot, not a
        // full-document rewrite of every widget.
        if needs_time && sync_key_inputs_match(key, state, state.widgets.store.widgets()) {
            let accent = projection_accent(state);
            let placeholders = widget_placeholders_if_used(state, time);
            // The key proves every non-time input is unchanged on this path, so a calendar's
            // date-derived cells can only change on a day boundary, not on each seconds tick.
            let previous_time = key.time;
            for slot in 0..MAX_WIDGETS {
                let Some(widget) = state.widgets.store.widgets().get(slot) else {
                    continue;
                };
                if !uses_wall_time(widget) {
                    continue;
                }
                if widget.kind == WidgetKind::Calendar
                    && previous_time.is_some_and(|before| {
                        (before.year, before.month, before.day) == (time.year, time.month, time.day)
                    })
                {
                    continue;
                }
                // Clone only the slot that is actually redrawn; the old loop cloned every
                // widget on each seconds tick just to inspect its kind.
                let widget = widget.clone();
                let id = widget_id(slot);
                let editing = editing_buffer(state, &widget);
                sync_card_content(
                    document,
                    state,
                    slot,
                    id,
                    &widget,
                    time,
                    accent,
                    placeholders.as_ref(),
                    editing.as_deref(),
                )?;
            }
            if let Some(key) = state.widgets.sync_key.as_mut() {
                key.time = time_key;
            }
            return Ok(());
        }
    }
    let placeholders = widget_placeholders_if_used(state, time);
    let accent = projection_accent(state);
    let surface = surface_key(&state.settings);
    let key = SyncKey {
        widgets: state.widgets.store.widgets().to_vec(),
        surface,
        accent,
        weather: state.weather.clone(),
        media: state.widgets.media.clone(),
        editing: state
            .widgets
            .editing
            .as_ref()
            .map(|edit| (edit.widget, edit.buffer.clone())),
        username: state.widgets.username.clone(),
        hostname: state.widgets.hostname.clone(),
        time: time_key,
        samples: state.widgets.sample_key(),
    };
    // The key already owns a snapshot of every widget; borrow it instead of cloning each slot a
    // second time. Full syncs run on every sample tick, so the duplicate allocations were idle
    // cost on a desktop with sampling widgets.
    for slot in 0..MAX_WIDGETS {
        let id = widget_id(slot);
        let Some(widget) = key.widgets.get(slot) else {
            document.visible(id, false)?;
            state.widgets.rings[slot] = None;
            state.widgets.graphs[slot] = None;
            state.widgets.faces[slot] = None;
            state.widgets.analog_labels[slot] = None;
            continue;
        };
        let editing = editing_buffer(state, widget);
        sync_card_chrome(document, id, widget, surface, editing.as_deref())?;
        sync_card_content(
            document,
            state,
            slot,
            id,
            widget,
            time,
            accent,
            placeholders.as_ref(),
            editing.as_deref(),
        )?;
        document.visible(id, true)?;
    }
    state.widgets.sync_key = Some(key);
    Ok(())
}

/// Placeholders are only read by custom widgets; formatting them for a clock tick otherwise
/// allocates five strings per second for nothing.
fn widget_placeholders_if_used(state: &DesktopState, time: WallTime) -> Option<Placeholders> {
    state
        .widgets
        .store
        .widgets()
        .iter()
        .any(|widget| widget.kind == WidgetKind::Custom)
        .then(|| widget_placeholders(state, time))
}

/// Live template buffer of `widget`, when it is being edited.
fn editing_buffer(state: &DesktopState, widget: &Widget) -> Option<String> {
    state
        .widgets
        .editing
        .as_ref()
        .filter(|edit| edit.widget == widget.id)
        .map(|edit| edit.buffer.clone())
}

/// Writes the card's geometry, surface and part visibility. Every input here is part of the
/// sync key, so the time-only fast path may skip this whole block.
fn sync_card_chrome(
    document: &mut impl UiDocumentAccess,
    id: &str,
    widget: &Widget,
    surface: SurfaceKey,
    editing: Option<&str>,
) -> Result<(), String> {
    document.position(id, widget.rect.x as f32, widget.rect.y as f32)?;
    document.size(id, widget.rect.width as f32, widget.rect.height as f32)?;
    // `widgetOpacityPercent` fades the whole card subtree, content included. 100 writes no group
    // opacity, so the default look is unchanged.
    let card_opacity = f32::from(surface.opacity) / 100.0;
    let padding = surface.padding;
    let surface = widget_surface_from(widget, &surface);
    // Cards without a surface leave the background to the shared `glass-card` class
    // (ui/base/components.css). Writing a transparent inline fill here would override it.
    if widget.has_surface() {
        document.background(id, surface.fill)?;
    }
    document.corner_radius(id, surface.radius)?;
    document.surface_padding(id, padding)?;
    document.node_backdrop(id, surface.blur)?;
    document.opacity(id, card_opacity)?;
    for edge in WIDGET_EDGES {
        document.visible(&format!("{id}-edge-{edge}"), !widget.locked)?;
    }
    let analog = is_analog(widget);
    document.visible(
        &format!("{id}-clock"),
        widget.kind == WidgetKind::Clock && !analog,
    )?;
    document.visible(&format!("{id}-analog"), analog)?;
    document.visible(
        &format!("{id}-gauge"),
        matches!(
            widget.kind,
            WidgetKind::Cpu | WidgetKind::Memory | WidgetKind::Ring
        ),
    )?;
    document.visible(&format!("{id}-history"), widget.kind == WidgetKind::History)?;
    document.visible(&format!("{id}-network"), widget.kind == WidgetKind::Network)?;
    document.visible(&format!("{id}-media"), widget.kind == WidgetKind::Media)?;
    document.visible(&format!("{id}-weather"), widget.kind == WidgetKind::Weather)?;
    document.visible(
        &format!("{id}-calendar"),
        widget.kind == WidgetKind::Calendar,
    )?;
    document.visible(
        &format!("{id}-custom"),
        widget.kind == WidgetKind::Custom && editing.is_none(),
    )?;
    document.visible(&format!("{id}-editor"), editing.is_some())?;
    Ok(())
}

/// Writes the kind-specific content of `widget`. `accent` is resolved once per sync so the
/// per-slot loop does not re-parse the settings accent colour for every card.
#[allow(clippy::too_many_arguments)]
fn sync_card_content(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    slot: usize,
    id: &str,
    widget: &Widget,
    time: WallTime,
    accent: Rgb,
    placeholders: Option<&Placeholders>,
    editing: Option<&str>,
) -> Result<(), String> {
    match widget.kind {
        WidgetKind::Clock if is_analog(widget) => {
            sync_analog(document, state, slot, widget, time, accent)?;
        }
        WidgetKind::Clock => sync_clock(document, id, widget, time, accent)?,
        WidgetKind::Cpu | WidgetKind::Memory | WidgetKind::Ring => {
            sync_gauge(document, state, slot, widget, accent)?;
        }
        WidgetKind::Media => sync_media(document, id, widget, &state.widgets.media, accent)?,
        WidgetKind::Weather => sync_weather(document, id, widget, &state.weather, accent)?,
        WidgetKind::Calendar => sync_calendar(document, id, widget, time, accent)?,
        WidgetKind::History => sync_history(
            document,
            &mut state.widgets.graphs[slot],
            &state.widgets.samples,
            accent,
            slot,
            widget,
        )?,
        WidgetKind::Network => sync_network(
            document,
            &mut state.widgets.graphs[slot],
            &state.widgets.samples,
            accent,
            slot,
            widget,
        )?,
        WidgetKind::Custom => {
            if let Some(buffer) = editing {
                document.text(
                    &format!("{id}-editor"),
                    projection::caret_text(buffer, true),
                )?;
            } else if let Some(placeholders) = placeholders {
                sync_custom(document, id, widget, placeholders)?;
            }
        }
    }
    Ok(())
}

pub(super) fn projection_accent(state: &DesktopState) -> Rgb {
    let accent = crate::entry::accent_color(&state.settings);
    Rgb::new(accent.r, accent.g, accent.b)
}

/// Field-wise equality between the last stored sync key and the live inputs. Equivalent to
/// `SyncKey` equality, but compares borrowed state so an unchanged turn clones and formats
/// nothing (the placeholder text is derived from these raw inputs).
fn sync_key_matches(
    key: &SyncKey,
    state: &DesktopState,
    widgets: &[Widget],
    time: Option<WallTime>,
) -> bool {
    key.time == time && sync_key_inputs_match(key, state, widgets)
}

/// `sync_key_matches` without the wall clock: true when the only changed input is time.
fn sync_key_inputs_match(key: &SyncKey, state: &DesktopState, widgets: &[Widget]) -> bool {
    key.widgets.as_slice() == widgets
        && key.surface == surface_key(&state.settings)
        && key.accent == projection_accent(state)
        && key.weather == state.weather
        && key.media == state.widgets.media
        && key
            .editing
            .as_ref()
            .map(|(widget, buffer)| (*widget, buffer.as_str()))
            == state
                .widgets
                .editing
                .as_ref()
                .map(|edit| (edit.widget, edit.buffer.as_str()))
        && key.username == state.widgets.username
        && key.hostname == state.widgets.hostname
        && WidgetState::key_is_current(&key.samples, &state.widgets.samples)
}
