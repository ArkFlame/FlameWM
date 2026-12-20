#[cfg(test)]
use super::sampling::custom_needs;
use super::sampling::{CustomNeeds, clock_tick};
use super::sync::NodeId;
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
        document.layer(
            NodeId::new(format_args!("widget-{slot}")).as_str(),
            UiLayer::Content,
        )?;
    }
    // Drag ghost sits above every widget slot while a gesture is live.
    document.layer("widget-ghost", UiLayer::Overlay)?;
    for index in 0..WIDGET_OVERLAY_CELLS {
        document.layer(
            NodeId::new(format_args!("widget-slot-{index}")).as_str(),
            UiLayer::Overlay,
        )?;
    }
    document.layer("widget-gallery", UiLayer::Popover)?;
    document.layer("widget-config", UiLayer::Popover)
}

/// Appends `suffix` to `line` in a fixed stack buffer. The clock sync calls `set_alignment` every
/// second, so a line id that fits 64 bytes allocates nothing; a longer one is `None` and the
/// caller falls back to `format!`.
fn line_id<'a>(line: &str, suffix: &str, buf: &'a mut [u8; 64]) -> Option<&'a str> {
    let end = line.len() + suffix.len();
    let dst = buf.get_mut(..end)?;
    dst[..line.len()].copy_from_slice(line.as_bytes());
    dst[line.len()..].copy_from_slice(suffix.as_bytes());
    // Both halves are `&str`, so their concatenation is valid UTF-8.
    std::str::from_utf8(dst).ok()
}

fn set_line_visible(
    document: &mut impl UiDocumentAccess,
    line: &str,
    suffix: &str,
    visible: bool,
) -> Result<(), String> {
    let mut buf = [0u8; 64];
    match line_id(line, suffix, &mut buf) {
        Some(id) => document.visible(id, visible),
        None => document.visible(&format!("{line}{suffix}"), visible),
    }
}

pub(super) fn set_alignment(
    document: &mut impl UiDocumentAccess,
    line: &str,
    align: TextAlign,
) -> Result<(), String> {
    set_line_visible(document, line, "-lead", align != TextAlign::Left)?;
    set_line_visible(document, line, "-trail", align != TextAlign::Right)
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
fn uses_wall_time(widget: &Widget, needs: CustomNeeds) -> bool {
    match widget.kind {
        WidgetKind::Clock | WidgetKind::Calendar => true,
        WidgetKind::Custom => needs.clock,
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
    state.widgets.refresh_custom_needs();
    // Wall time only reaches the document through time-showing widgets; without one, a
    // second-by-second clock must not force a sync and the local time need not be read at all.
    let needs_time = state
        .widgets
        .store
        .widgets()
        .iter()
        .any(|widget| uses_wall_time(widget, state.widgets.custom_needs_for(widget.id)));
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
            sync_wall_time_slots(
                document,
                state,
                previous_time,
                time,
                accent,
                placeholders.as_ref(),
            )?;
            if let Some(key) = state.widgets.sync_key.as_mut() {
                key.time = time_key;
            }
            return Ok(());
        }
        // Only sampled metrics changed (a sample tick or a graph's history). Chrome and every
        // other card already match the document, so redraw the sample-reading slots and, when the
        // clock moved too (a sample sync can coincide with a second tick), the wall-time slots.
        if sync_key_inputs_match_except_samples(key, state, state.widgets.store.widgets()) {
            let previous_time = key.time;
            let accent = projection_accent(state);
            let placeholders = widget_placeholders_if_used(state, time);
            if needs_time && previous_time != time_key {
                sync_wall_time_slots(
                    document,
                    state,
                    previous_time,
                    time,
                    accent,
                    placeholders.as_ref(),
                )?;
            }
            let (widgets, mut caches) = split_cards(state);
            for slot in sample_slots_with_needs(widgets, caches.custom_needs) {
                let id = widget_id(slot);
                let widget = &widgets[slot];
                let editing = editing_text(caches.editing, widget);
                sync_card_content(
                    document,
                    &mut caches,
                    slot,
                    id,
                    widget,
                    time,
                    accent,
                    placeholders.as_ref(),
                    editing,
                )?;
            }
            let samples = state.widgets.sample_key();
            if let Some(key) = state.widgets.sync_key.as_mut() {
                key.samples = samples;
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
    // Only the caches are needed here: the widgets come from `key`, which owns its snapshot.
    let (_, mut caches) = split_cards(state);
    for slot in 0..MAX_WIDGETS {
        let id = widget_id(slot);
        let Some(widget) = key.widgets.get(slot) else {
            document.visible(id, false)?;
            caches.rings[slot] = None;
            caches.graphs[slot] = None;
            caches.faces[slot] = None;
            caches.analog_labels[slot] = None;
            continue;
        };
        let editing = editing_text(caches.editing, widget);
        sync_card_chrome(document, id, widget, surface, editing)?;
        sync_card_content(
            document,
            &mut caches,
            slot,
            id,
            widget,
            time,
            accent,
            placeholders.as_ref(),
            editing,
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

/// Live template buffer of `widget`, when it is being edited. Borrowed from the edit state, so
/// the caller holds no copy of the text.
fn editing_text<'a>(editing: Option<&'a TemplateEdit>, widget: &Widget) -> Option<&'a str> {
    editing
        .filter(|edit| edit.widget == widget.id)
        .map(|edit| edit.buffer.as_str())
}

/// Everything a card draws from besides its own `Widget`: the per-slot caches it writes and the
/// read-only sample, media, weather and edit inputs it reads. Each field is a disjoint field of
/// `DesktopState`, so the widget list (`WidgetStore`) can be borrowed alongside them, and a card
/// is drawn from a borrow rather than a clone.
struct CardCaches<'a> {
    editing: Option<&'a TemplateEdit>,
    samples: &'a Samples,
    media: &'a MediaSnapshot,
    weather: &'a WeatherFeedSnapshot,
    rings: &'a mut [Option<RingKey>; MAX_WIDGETS],
    graphs: &'a mut [Option<GraphKey>; MAX_WIDGETS],
    faces: &'a mut [Option<FaceKey>; MAX_WIDGETS],
    analog_labels: &'a mut [Option<AnalogLabelKey>; MAX_WIDGETS],
    custom_needs: &'a [CustomNeedsEntry],
}

/// Splits `state` into the read-only widget list and the card caches. The borrows are of
/// disjoint fields, so both are live at once.
fn split_cards(state: &mut DesktopState) -> (&[Widget], CardCaches<'_>) {
    let DesktopState {
        widgets, weather, ..
    } = state;
    let WidgetState {
        store,
        samples,
        media,
        editing,
        rings,
        graphs,
        faces,
        analog_labels,
        custom_needs,
        ..
    } = widgets;
    (
        store.widgets(),
        CardCaches {
            editing: editing.as_ref(),
            samples,
            media,
            weather,
            rings,
            graphs,
            faces,
            analog_labels,
            custom_needs,
        },
    )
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
        document.visible(
            NodeId::new(format_args!("{id}-edge-{edge}")).as_str(),
            !widget.locked,
        )?;
    }
    let analog = is_analog(widget);
    document.visible(
        NodeId::new(format_args!("{id}-clock")).as_str(),
        widget.kind == WidgetKind::Clock && !analog,
    )?;
    document.visible(NodeId::new(format_args!("{id}-analog")).as_str(), analog)?;
    document.visible(
        NodeId::new(format_args!("{id}-gauge")).as_str(),
        matches!(
            widget.kind,
            WidgetKind::Cpu | WidgetKind::Memory | WidgetKind::Ring
        ),
    )?;
    document.visible(
        NodeId::new(format_args!("{id}-history")).as_str(),
        widget.kind == WidgetKind::History,
    )?;
    document.visible(
        NodeId::new(format_args!("{id}-network")).as_str(),
        widget.kind == WidgetKind::Network,
    )?;
    document.visible(
        NodeId::new(format_args!("{id}-media")).as_str(),
        widget.kind == WidgetKind::Media,
    )?;
    document.visible(
        NodeId::new(format_args!("{id}-weather")).as_str(),
        widget.kind == WidgetKind::Weather,
    )?;
    document.visible(
        NodeId::new(format_args!("{id}-calendar")).as_str(),
        widget.kind == WidgetKind::Calendar,
    )?;
    document.visible(
        NodeId::new(format_args!("{id}-custom")).as_str(),
        widget.kind == WidgetKind::Custom && editing.is_none(),
    )?;
    document.visible(
        NodeId::new(format_args!("{id}-editor")).as_str(),
        editing.is_some(),
    )?;
    Ok(())
}

/// Writes the kind-specific content of `widget`. `accent` is resolved once per sync so the
/// per-slot loop does not re-parse the settings accent colour for every card.
#[allow(clippy::too_many_arguments)]
fn sync_card_content(
    document: &mut impl UiDocumentAccess,
    caches: &mut CardCaches<'_>,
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
            sync_analog(
                document,
                slot,
                widget,
                time,
                accent,
                &mut caches.analog_labels[slot],
                &mut caches.faces[slot],
            )?;
        }
        WidgetKind::Clock => sync_clock(document, id, widget, time, accent, None)?,
        WidgetKind::Cpu | WidgetKind::Memory | WidgetKind::Ring => {
            sync_gauge(
                document,
                caches.samples,
                &mut caches.rings[slot],
                slot,
                widget,
                accent,
            )?;
        }
        WidgetKind::Media => sync_media(document, id, widget, caches.media, accent)?,
        WidgetKind::Weather => sync_weather(document, id, widget, caches.weather, accent)?,
        WidgetKind::Calendar => sync_calendar(document, id, widget, time, accent)?,
        WidgetKind::History => sync_history(
            document,
            &mut caches.graphs[slot],
            caches.samples,
            accent,
            slot,
            widget,
        )?,
        WidgetKind::Network => sync_network(
            document,
            &mut caches.graphs[slot],
            caches.samples,
            accent,
            slot,
            widget,
        )?,
        WidgetKind::Custom => sync_custom_card(document, id, widget, editing, placeholders)?,
    }
    Ok(())
}

/// Custom card text: the live editor buffer while the template is being edited, otherwise the
/// expanded template. Reads no `DesktopState`, so callers can pass a borrowed widget.
fn sync_custom_card(
    document: &mut impl UiDocumentAccess,
    id: &str,
    widget: &Widget,
    editing: Option<&str>,
    placeholders: Option<&Placeholders>,
) -> Result<(), String> {
    if let Some(buffer) = editing {
        document.text(
            &format!("{id}-editor"),
            projection::caret_text(buffer, true),
        )?;
    } else if let Some(placeholders) = placeholders {
        sync_custom(document, id, widget, placeholders)?;
    }
    Ok(())
}

pub(super) fn projection_accent(state: &DesktopState) -> Rgb {
    let accent = crate::entry::accent_color(&state.settings);
    Rgb::new(accent.r, accent.g, accent.b)
}

/// Redraws every wall-time slot after the clock moved from `previous_time`. The calendar is
/// skipped while its date is unchanged, since its cells depend only on the day.
fn sync_wall_time_slots(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    previous_time: Option<WallTime>,
    time: WallTime,
    accent: Rgb,
    placeholders: Option<&Placeholders>,
) -> Result<(), String> {
    let (widgets, mut caches) = split_cards(state);
    for slot in 0..MAX_WIDGETS {
        let Some(widget) = widgets.get(slot) else {
            continue;
        };
        let needs = caches
            .custom_needs
            .iter()
            .find(|entry| entry.widget == widget.id)
            .map_or_else(CustomNeeds::default, |entry| entry.needs);
        if !uses_wall_time(widget, needs) {
            continue;
        }
        if widget.kind == WidgetKind::Calendar
            && previous_time.is_some_and(|before| {
                (before.year, before.month, before.day) == (time.year, time.month, time.day)
            })
        {
            continue;
        }
        let id = widget_id(slot);
        // Every slot draws from the borrowed widget; the caches are split off `state`, so no
        // widget is cloned on the per-second path.
        match widget.kind {
            WidgetKind::Clock if !is_analog(widget) => {
                // A seconds clock wakes this pass every second; a minute or date-only clock on
                // the same desktop must not rewrite identical text each time.
                if previous_time.is_some_and(|before| !clock_content_changed(widget, before, time))
                {
                    continue;
                }
                sync_clock(document, id, widget, time, accent, previous_time)?;
            }
            WidgetKind::Calendar => sync_calendar(document, id, widget, time, accent)?,
            WidgetKind::Custom => {
                // A seconds clock elsewhere must not re-expand a minute-resolution template.
                if previous_time.is_some_and(|before| !custom_clock_changed(needs, before, time)) {
                    continue;
                }
                let editing = editing_text(caches.editing, widget);
                sync_custom_card(document, id, widget, editing, placeholders)?;
            }
            _ => {
                let editing = editing_text(caches.editing, widget);
                sync_card_content(
                    document,
                    &mut caches,
                    slot,
                    id,
                    widget,
                    time,
                    accent,
                    placeholders,
                    editing,
                )?;
            }
        }
    }
    Ok(())
}

/// Whether a clock card's drawn content differs between two wall times. Mirrors [`clock_tick`]:
/// the second hand moves every second, a digital time changes at the minute, and a date-only
/// card changes at local midnight. A mixed desktop (seconds clock plus minute clock) then
/// rewrites only the slots whose own boundary was crossed.
fn clock_content_changed(widget: &Widget, before: WallTime, after: WallTime) -> bool {
    match clock_tick(widget) {
        Some(TickRate::Second) => true,
        // Compare the date too: a resume after a whole-day suspend can land on the same hour and
        // minute while the date (drawn by `showDate`) moved on.
        Some(TickRate::Minute) => {
            (
                before.year,
                before.month,
                before.day,
                before.hour,
                before.minute,
            ) != (after.year, after.month, after.day, after.hour, after.minute)
        }
        Some(TickRate::Day) => {
            (before.year, before.month, before.day) != (after.year, after.month, after.day)
        }
        None => false,
    }
}

/// Whether a custom card's clock placeholders changed between two wall times. `%time%` renders
/// hours and minutes (and may sit next to a date placeholder), while every other clock
/// placeholder derives from the date alone.
fn custom_clock_changed(needs: CustomNeeds, before: WallTime, after: WallTime) -> bool {
    if needs.minute {
        (
            before.year,
            before.month,
            before.day,
            before.hour,
            before.minute,
        ) != (after.year, after.month, after.day, after.hour, after.minute)
    } else {
        (before.year, before.month, before.day) != (after.year, after.month, after.day)
    }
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
    sync_key_inputs_match_except_samples(key, state, widgets)
        && WidgetState::key_is_current(key.samples, &state.widgets.samples)
}

/// Every sync input except the live samples: widgets, surface, accent, weather, media, editing
/// buffer and host names. Used with `key_is_current` to classify what changed.
fn sync_key_inputs_match_except_samples(
    key: &SyncKey,
    state: &DesktopState,
    widgets: &[Widget],
) -> bool {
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
}

/// True when the card's drawn content reads a live sample: gauges, histories, network and
/// custom templates naming `%cpu%`, `%memory%`/`%ram%` or `%uptime%`.
fn reads_samples_with_needs(widget: &Widget, needs: CustomNeeds) -> bool {
    match widget.kind {
        WidgetKind::Cpu
        | WidgetKind::Memory
        | WidgetKind::Ring
        | WidgetKind::History
        | WidgetKind::Network => true,
        WidgetKind::Custom => needs.any_sample(),
        _ => false,
    }
}

/// Visible slot indices whose content reads a sample, in slot order.
/// Proof obligation (unbuilt, no pure test yet): the samples-only path redraws exactly these
/// slots, so every card that `sync_card_content` derives from `Samples` must satisfy
/// `reads_samples`. Adding a sample-reading kind or placeholder requires updating `reads_samples`.
fn sample_slots_with_needs<'a>(
    widgets: &'a [Widget],
    needs: &'a [CustomNeedsEntry],
) -> impl Iterator<Item = usize> + 'a {
    widgets
        .iter()
        .take(MAX_WIDGETS)
        .enumerate()
        .filter(|(_, widget)| {
            let requirements = needs
                .iter()
                .find(|entry| entry.widget == widget.id)
                .map_or_else(CustomNeeds::default, |entry| entry.needs);
            reads_samples_with_needs(widget, requirements)
        })
        .map(|(slot, _)| slot)
}

#[cfg(test)]
fn reads_samples(widget: &Widget) -> bool {
    reads_samples_with_needs(widget, custom_needs(&widget.template))
}

#[cfg(test)]
fn sample_slots(widgets: &[Widget]) -> impl Iterator<Item = usize> + '_ {
    widgets
        .iter()
        .take(MAX_WIDGETS)
        .enumerate()
        .filter(|(_, widget)| reads_samples(widget))
        .map(|(slot, _)| slot)
}

#[cfg(test)]
mod sample_sync_tests {
    use super::*;

    fn card(id: u32, kind: WidgetKind) -> Widget {
        Widget::new(id, kind, Point::new(0, 0))
    }

    fn custom(id: u32, template: &str) -> Widget {
        let mut widget = card(id, WidgetKind::Custom);
        widget.template = template.to_owned();
        widget
    }

    #[test]
    fn sample_slots_pick_only_sample_readers_in_slot_order() {
        let widgets = vec![
            card(1, WidgetKind::Clock),
            card(2, WidgetKind::Cpu),
            card(3, WidgetKind::Calendar),
            custom(4, "hello %username%"),
            custom(5, "%ram% and %time%"),
            card(6, WidgetKind::Network),
            card(7, WidgetKind::History),
        ];
        assert_eq!(sample_slots(&widgets).collect::<Vec<_>>(), vec![1, 4, 5, 6]);
    }

    #[test]
    fn sample_slots_ignore_widgets_past_the_slot_limit() {
        let widgets: Vec<Widget> = (0..MAX_WIDGETS + 2)
            .map(|index| card(index as u32 + 1, WidgetKind::Cpu))
            .collect();
        assert_eq!(
            sample_slots(&widgets).collect::<Vec<_>>(),
            (0..MAX_WIDGETS).collect::<Vec<_>>()
        );
    }

    #[test]
    fn clock_and_calendar_never_read_samples() {
        assert!(!reads_samples(&card(1, WidgetKind::Clock)));
        assert!(!reads_samples(&card(2, WidgetKind::Calendar)));
        assert!(!reads_samples(&custom(3, "%time% %date%")));
    }
}
