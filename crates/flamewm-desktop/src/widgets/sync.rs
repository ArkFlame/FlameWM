use super::*;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

const PARSED_MARKUP_CACHE_CAPACITY: usize = MAX_WIDGETS;

struct ParsedMarkupEntry {
    widget_id: String,
    template: String,
    width: i32,
    height: i32,
    text_size: i64,
    base: SpanStyle,
    lines: Arc<Vec<Vec<Span>>>,
}

fn parsed_markup(id: &str, widget: &Widget, base: SpanStyle) -> Arc<Vec<Vec<Span>>> {
    static CACHE: OnceLock<Mutex<VecDeque<ParsedMarkupEntry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(VecDeque::new()));
    let mut entries = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(index) = entries.iter().position(|entry| {
        entry.widget_id == id
            && entry.template == widget.template
            && entry.width == widget.rect.width
            && entry.height == widget.rect.height
            && entry.text_size == widget.value("textSize")
            && entry.base == base
    }) && let Some(entry) = entries.remove(index)
    {
        let lines = Arc::clone(&entry.lines);
        entries.push_front(entry);
        return lines;
    }

    // Replacing the widget's entry invalidates template edits and geometry changes.
    entries.retain(|entry| entry.widget_id != id);
    let lines = Arc::new(fit_lines(parse_markup(&widget.template, base)));
    entries.push_front(ParsedMarkupEntry {
        widget_id: id.to_owned(),
        template: widget.template.clone(),
        width: widget.rect.width,
        height: widget.rect.height,
        text_size: widget.value("textSize"),
        base,
        lines: Arc::clone(&lines),
    });
    entries.truncate(PARSED_MARKUP_CACHE_CAPACITY);
    lines
}

/// A node id formatted into a fixed stack buffer. The clock and analog syncs run every second,
/// and each `format!` id used to allocate a fresh `String`. Widget ids are `widget-N` with
/// N <= `MAX_WIDGETS`, so 64 bytes always fits.
pub(crate) struct NodeId {
    buf: [u8; 64],
    len: usize,
}

impl NodeId {
    pub(crate) fn new(args: std::fmt::Arguments<'_>) -> Self {
        let mut id = Self {
            buf: [0; 64],
            len: 0,
        };
        std::fmt::Write::write_fmt(&mut id, args)
            .expect("widget node id fits its 64-byte stack buffer");
        id
    }

    pub(crate) fn as_str(&self) -> &str {
        // Only `write_str` fills the buffer, and it copies whole `&str`s, so it stays valid UTF-8.
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or_default()
    }
}

impl std::fmt::Write for NodeId {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let end = self.len + text.len();
        let dst = self.buf.get_mut(self.len..end).ok_or(std::fmt::Error)?;
        dst.copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Writes the analog clock. `analog_label` and `face` are the slot's own cache entries, borrowed
/// from the card caches, so the widget itself can be read from a borrow.
pub(super) fn sync_analog(
    document: &mut impl UiDocumentAccess,
    slot: usize,
    widget: &Widget,
    time: WallTime,
    accent: Rgb,
    analog_label: &mut Option<AnalogLabelKey>,
    face: &mut Option<FaceKey>,
) -> Result<(), String> {
    let id = widget_id(slot);
    let side = (widget.rect.width.min(widget.rect.height) as f32 - WIDGET_PADDING * 2.0)
        .max(48.0)
        .floor();
    let size = side as u32;
    // Absolute children are placed from the widget's content box, so the padding is subtracted.
    let left = ((widget.rect.width as f32 - side) / 2.0 - WIDGET_PADDING).floor();
    let top = ((widget.rect.height as f32 - side) / 2.0 - WIDGET_PADDING).floor();
    // The document's `position` and `size` setters return early on an unchanged value, so these
    // per-tick writes mark no damage; the id is stack-formatted to keep the tick allocation-free.
    let analog = NodeId::new(format_args!("{id}-analog"));
    document.position(analog.as_str(), left, top)?;
    document.size(analog.as_str(), side, side)?;
    let hands = widget.color("textColor");
    let accent = widget.color_or_accent("accentColor", accent);
    let key = FaceKey {
        size,
        second: u32::from(time.hour) * 3600 + u32::from(time.minute) * 60 + u32::from(time.second),
        hands,
        accent,
    };
    // The twelve numeral nodes do not read the clock: write them only when their size or hand
    // colour changes, instead of reformatting twelve ids on every one-second face refresh.
    let label_key = AnalogLabelKey { size, hands };
    if *analog_label != Some(label_key) {
        for number in 1..=12 {
            let numeral = format!("{id}-analog-n{number}");
            document.foreground(&numeral, color(hands, 255))?;
            document.font_size(&numeral, (side * 0.11).clamp(9.0, 22.0))?;
        }
        *analog_label = Some(label_key);
    }
    if *face != Some(key) {
        document.image_rgba8(
            NodeId::new(format_args!("{id}-analog-image")).as_str(),
            RuntimeImage {
                source: format!("{id}-analog-face"),
                width: size,
                height: size,
                pixels: analog_face_pixels(size, time, hands, accent),
            },
        )?;
        *face = Some(key);
    }
    Ok(())
}

pub(super) fn sync_clock(
    document: &mut impl UiDocumentAccess,
    id: &str,
    widget: &Widget,
    time: WallTime,
    accent: Rgb,
    previous_time: Option<WallTime>,
) -> Result<(), String> {
    // One-cell cards keep only the time, fitted to the card width.
    let compact = widget.rect.width < COMPACT_CARD_WIDTH;
    let show_time = widget.flag("showTime");
    let show_date = widget.flag("showDate") && !compact;
    let side_by_side = widget.flag("sideBySide") && !compact;
    let time_text = format_time(time, widget.flag("use24Hour"), widget.flag("showSeconds"));
    let time_size = fitted_font_size(
        widget.value("timeSize") as f32,
        time_text.chars().count(),
        widget.rect.width as f32,
    );
    // The date nodes stay hidden when `showDate` is off; formatting their text on every
    // seconds tick would allocate a string for content nobody can see.
    let date_changed = previous_time.is_none_or(|before| {
        (before.year, before.month, before.day) != (time.year, time.month, time.day)
    });
    let date_text = (show_date && date_changed)
        .then(|| format_date(time, widget.flag("showWeekday"), widget.flag("showYear")));
    let time_color = color(widget.color("textColor"), 255);
    let date_color = color(widget.color_or_accent("accentColor", accent), 255);
    let weight = if widget.flag("bold") { 700 } else { 400 };
    let align = widget.align();
    // Node ids are stack-formatted (`NodeId`), so a seconds tick allocates no id strings.
    let stack_id = NodeId::new(format_args!("{id}-clock-stack"));
    let row_id = NodeId::new(format_args!("{id}-clock-row"));
    let time_line_id = NodeId::new(format_args!("{id}-clock-time-line"));
    let date_line_id = NodeId::new(format_args!("{id}-clock-date-line"));
    document.visible(stack_id.as_str(), !side_by_side)?;
    document.visible(row_id.as_str(), side_by_side)?;
    for (time_node, date_node) in [
        (
            NodeId::new(format_args!("{id}-clock-time")),
            NodeId::new(format_args!("{id}-clock-date")),
        ),
        (
            NodeId::new(format_args!("{id}-clock-row-time")),
            NodeId::new(format_args!("{id}-clock-row-date")),
        ),
    ] {
        let (time_id, date_id) = (time_node.as_str(), date_node.as_str());
        document.text_ref(time_id, &time_text)?;
        if let Some(date_text) = date_text.as_deref() {
            document.text_ref(date_id, date_text)?;
        }
        document.font_size(time_id, time_size)?;
        document.font_size(date_id, WIDGET_DATE_SIZE)?;
        document.font_weight(time_id, weight)?;
        document.foreground(time_id, time_color)?;
        document.foreground(date_id, date_color)?;
        document.visible(time_id, show_time)?;
        document.visible(date_id, show_date)?;
    }
    document.visible(time_line_id.as_str(), show_time)?;
    document.visible(date_line_id.as_str(), show_date)?;
    for line in [
        time_line_id.as_str(),
        date_line_id.as_str(),
        row_id.as_str(),
    ] {
        set_alignment(document, line, align)?;
    }
    Ok(())
}

/// Text beside the ring needs a wide card and at least one text option; with all of them off
/// the column would be empty, so the ring takes the whole card.
fn gauge_side_by_side(widget: &Widget) -> bool {
    widget.flag("sideBySide")
        && widget.rect.width >= COMPACT_CARD_WIDTH
        && ["showTitle", "showPercent", "showDetails"]
            .into_iter()
            .any(|key| widget.flag(key))
}

/// Writes a ring or CPU/RAM gauge. `samples` is read-only; `ring` is the slot's cache entry.
pub(super) fn sync_gauge(
    document: &mut impl UiDocumentAccess,
    samples: &Samples,
    ring: &mut Option<RingKey>,
    slot: usize,
    widget: &Widget,
    accent: Rgb,
) -> Result<(), String> {
    let id = widget_id(slot);
    // A ring picks its metric from the widget option; the CPU and RAM gauges fix theirs.
    let metric = match widget.kind {
        WidgetKind::Ring if widget.value("metric") == 0 => WidgetKind::Cpu,
        WidgetKind::Ring => WidgetKind::Memory,
        kind => kind,
    };
    let show_details = widget.flag("showDetails");
    let (title, percent, detail) = match metric {
        WidgetKind::Cpu => (
            "CPU",
            samples.cpu_percent,
            if show_details {
                match samples.cpu_count {
                    0 => String::new(),
                    1 => "1 core".to_owned(),
                    count => format!("{count} cores"),
                }
            } else {
                String::new()
            },
        ),
        _ => (
            "Memory",
            samples.memory.and_then(MemoryUsage::percent),
            // The detail node is hidden when `showDetails` is off, so formatting the used and
            // total GiB strings on every sample would allocate for text nobody can see.
            if show_details {
                samples.memory.map_or_else(String::new, |memory| {
                    format!(
                        "{} / {} GiB",
                        format_gib(memory.used_kib()),
                        format_gib(memory.total_kib)
                    )
                })
            } else {
                String::new()
            },
        ),
    };
    let percent_text = percent.map_or_else(|| "--%".to_owned(), |value| format!("{value}%"));
    let show_title = widget.flag("showTitle");
    let show_percent = widget.flag("showPercent");
    let side_by_side = gauge_side_by_side(widget);
    let text_color = color(widget.color("textColor"), 255);
    let caption_height = if !side_by_side && show_title {
        22.0
    } else {
        0.0
    };
    let inner_width = widget.rect.width as f32 - WIDGET_PADDING * 2.0;
    let inner_height = widget.rect.height as f32 - WIDGET_PADDING * 2.0 - caption_height;
    let ring_size = if side_by_side {
        inner_height.min(inner_width * 0.45)
    } else {
        inner_height.min(inner_width)
    }
    .max(24.0)
    .floor();
    let copy_id = NodeId::new(format_args!("{id}-gauge-copy"));
    let caption_id = NodeId::new(format_args!("{id}-gauge-caption"));
    let center_id = NodeId::new(format_args!("{id}-gauge-center"));
    let title_id = NodeId::new(format_args!("{id}-gauge-title"));
    let value_id = NodeId::new(format_args!("{id}-gauge-value"));
    let detail_id = NodeId::new(format_args!("{id}-gauge-detail"));
    let percent_id = NodeId::new(format_args!("{id}-gauge-percent"));
    document.visible(copy_id.as_str(), side_by_side)?;
    document.visible(caption_id.as_str(), !side_by_side && show_title)?;
    document.visible(center_id.as_str(), !side_by_side && show_percent)?;
    document.visible(title_id.as_str(), show_title)?;
    document.visible(value_id.as_str(), show_percent)?;
    document.visible(detail_id.as_str(), show_details && !detail.is_empty())?;
    document.text_ref(title_id.as_str(), title)?;
    document.text_ref(caption_id.as_str(), title)?;
    document.text_ref(value_id.as_str(), &percent_text)?;
    document.text_ref(percent_id.as_str(), &percent_text)?;
    document.text(detail_id.as_str(), detail)?;
    document.font_size(percent_id.as_str(), (ring_size * 0.22).clamp(10.0, 40.0))?;
    document.foreground(title_id.as_str(), text_color)?;
    document.foreground(caption_id.as_str(), text_color)?;
    document.foreground(value_id.as_str(), text_color)?;
    document.foreground(detail_id.as_str(), text_color)?;
    document.foreground(percent_id.as_str(), text_color)?;
    let key = RingKey {
        size: ring_size as u32,
        thickness: widget.value("thickness") as u32,
        percent: percent.unwrap_or(0),
        ring: widget.color_or_accent("ringColor", accent),
        track: widget.color("trackColor"),
    };
    if *ring != Some(key) {
        // The ring node's size is part of the key, so an unchanged ring would only rewrite
        // the same width/height on every sample.
        let ring_id = NodeId::new(format_args!("{id}-gauge-ring"));
        let image_id = NodeId::new(format_args!("{id}-gauge-image"));
        document.size(ring_id.as_str(), ring_size, ring_size)?;
        document.image_rgba8(
            image_id.as_str(),
            RuntimeImage {
                source: format!("{id}-ring-{}-{}", key.size, key.percent),
                width: key.size,
                height: key.size,
                pixels: ring_pixels(
                    key.size,
                    key.thickness as f32,
                    key.percent,
                    key.ring,
                    key.track,
                ),
            },
        )?;
        *ring = Some(key);
    }
    Ok(())
}

/// Draws one line per series into a straight RGBA8 buffer. Values are percentages
/// (0..=100) spread across the full width, one per tick.
pub(super) fn history_pixels(width: u32, height: u32, series: &[(&VecDeque<u8>, Rgb)]) -> Vec<u8> {
    let (width, height) = (width.max(2), height.max(2));
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let max_x = (width - 1) as f32;
    let max_y = (height - 1) as f32;
    for (values, color) in series {
        let count = values.len();
        if count == 0 {
            continue;
        }
        let point = |index: usize, value: u8| {
            let x = if count == 1 {
                max_x
            } else {
                index as f32 * max_x / (HISTORY_LEN - 1) as f32
            };
            let y = max_y - f32::from(value.min(100)) / 100.0 * max_y;
            (x, y)
        };
        // Walk consecutive pairs directly instead of collecting a `Vec<(f32, f32)>` of points:
        // the drawn pixels are identical and one allocation per series disappears.
        let mut previous: Option<(f32, f32)> = None;
        for (index, value) in values.iter().enumerate() {
            let (x1, y1) = point(index + HISTORY_LEN - count, *value);
            let Some((x0, y0)) = previous else {
                previous = Some((x1, y1));
                continue;
            };
            let steps = (x1 - x0).abs().max((y1 - y0).abs()).ceil().max(1.0) as u32;
            for step in 0..=steps {
                let t = step as f32 / steps as f32;
                let x = (x0 + (x1 - x0) * t).round() as u32;
                let y = (y0 + (y1 - y0) * t).round() as u32;
                let pixel = ((y.min(height - 1) * width + x.min(width - 1)) * 4) as usize;
                pixels[pixel] = color.red;
                pixels[pixel + 1] = color.green;
                pixels[pixel + 2] = color.blue;
                pixels[pixel + 3] = 255;
            }
            previous = Some((x1, y1));
        }
    }
    pixels
}

pub(super) fn sync_history(
    document: &mut impl UiDocumentAccess,
    graph: &mut Option<GraphKey>,
    samples: &Samples,
    accent: Rgb,
    slot: usize,
    widget: &Widget,
) -> Result<(), String> {
    let mut series: Vec<(&VecDeque<u8>, Rgb)> = Vec::with_capacity(2);
    if widget.flag("showMemory") {
        series.push((&samples.memory_history, widget.color("memoryColor")));
    }
    if widget.flag("showCpu") {
        series.push((
            &samples.cpu_history,
            widget.color_or_accent("cpuColor", accent),
        ));
    }
    sync_graph(document, graph, slot, widget, "history", &series)
}

pub(super) fn sync_network(
    document: &mut impl UiDocumentAccess,
    graph: &mut Option<GraphKey>,
    samples: &Samples,
    accent: Rgb,
    slot: usize,
    widget: &Widget,
) -> Result<(), String> {
    let rx = scale_rates(&samples.net_rx_history);
    let tx = scale_rates(&samples.net_tx_history);
    let mut series: Vec<(&VecDeque<u8>, Rgb)> = Vec::with_capacity(2);
    if widget.flag("showTx") {
        series.push((&tx, widget.color("txColor")));
    }
    if widget.flag("showRx") {
        series.push((&rx, widget.color_or_accent("rxColor", accent)));
    }
    sync_graph(document, graph, slot, widget, "network", &series)
}

/// Borrowed equivalent of `GraphKey` equality: an unchanged graph compares without cloning
/// each series into an owned `Vec` just to discard it on the early return.
fn graph_matches(
    graph: Option<&GraphKey>,
    prefix: &'static str,
    width: u32,
    height: u32,
    series: &[(&VecDeque<u8>, Rgb)],
) -> bool {
    let Some(graph) = graph else {
        return false;
    };
    graph.prefix == prefix
        && graph.width == width
        && graph.height == height
        && graph.series.len() == series.len()
        && graph
            .series
            .iter()
            .zip(series)
            .all(|((stored, color), (live, live_color))| {
                *color == *live_color
                    && stored.len() == live.len()
                    && stored.iter().zip(live.iter()).all(|(a, b)| a == b)
            })
}

/// Shared sparkline path: sizes `widget-N-<prefix>-image` to the card and draws `series`.
/// The image is rebuilt only when its size, colours or samples differ from `graph`.
fn sync_graph(
    document: &mut impl UiDocumentAccess,
    graph: &mut Option<GraphKey>,
    slot: usize,
    widget: &Widget,
    prefix: &'static str,
    series: &[(&VecDeque<u8>, Rgb)],
) -> Result<(), String> {
    let width = (widget.rect.width as f32 - WIDGET_PADDING * 2.0)
        .max(2.0)
        .floor() as u32;
    let height = (widget.rect.height as f32 - WIDGET_PADDING * 2.0)
        .max(2.0)
        .floor() as u32;
    // The key stores the size the image was written at, so a matching graph implies the node
    // already has this size; only a rebuilt image needs the id and the size write.
    if graph_matches(graph.as_ref(), prefix, width, height, series) {
        return Ok(());
    }
    let id = NodeId::new(format_args!("{}-{prefix}-image", widget_id(slot)));
    document.size(id.as_str(), width as f32, height as f32)?;
    let key = GraphKey {
        prefix,
        width,
        height,
        series: series
            .iter()
            .map(|(values, color)| (values.iter().copied().collect(), *color))
            .collect(),
    };
    document.image_rgba8(
        id.as_str(),
        RuntimeImage {
            source: format!("{}-{width}x{height}", id.as_str()),
            width,
            height,
            pixels: history_pixels(width, height, series),
        },
    )?;
    *graph = Some(key);
    Ok(())
}

pub(super) const WEEKDAY_INITIALS: [&str; 7] = ["S", "M", "T", "W", "T", "F", "S"];
/// Shown in place of data that is not available; keeps single-text-node targets valid.
pub(super) const EMPTY_TEXT: &str = "\u{200b}";

/// Forecast from the shell's shared feed, the same payload and options the tray reads. Without
/// a published feed the widget shows its "No data" state; unset or off states use the tray's text.
pub(super) fn sync_weather(
    document: &mut impl UiDocumentAccess,
    id: &str,
    widget: &Widget,
    weather: &flamewm_api::weather::WeatherFeedSnapshot,
    accent: Rgb,
) -> Result<(), String> {
    let text = color(widget.color("textColor"), 255);
    let accent = color(widget.color_or_accent("accentColor", accent), 255);
    let view = flamewm_weather::weather_feed::weather_widget_view(weather);
    // City name is one line at 15px semibold: ellipsise it to the card's inner width.
    // The width estimate reads semibold ~8% narrow, so keep a 10% margin.
    let city_width = (widget.rect.width as f32 - WIDGET_PADDING * 2.0) * 0.9;
    let city_id = NodeId::new(format_args!("{id}-weather-city"));
    let temp_id = NodeId::new(format_args!("{id}-weather-temp"));
    let condition_id = NodeId::new(format_args!("{id}-weather-condition"));
    let range_id = NodeId::new(format_args!("{id}-weather-range"));
    document.text(
        city_id.as_str(),
        ellipsize(&view.location, 15.0, true, city_width),
    )?;
    document.text_ref(temp_id.as_str(), &view.temperature)?;
    document.text_ref(condition_id.as_str(), &view.condition_text)?;
    document.text_ref(range_id.as_str(), &view.range)?;
    document.foreground(city_id.as_str(), text)?;
    document.foreground(temp_id.as_str(), text)?;
    document.foreground(condition_id.as_str(), text)?;
    document.foreground(range_id.as_str(), text)?;
    // Cards under 300 px wide (one 2x2 cell) have no room beside the city name.
    document.visible(
        NodeId::new(format_args!("{id}-weather-right")).as_str(),
        widget.rect.width >= 300,
    )?;
    document.visible(
        NodeId::new(format_args!("{id}-weather-hours")).as_str(),
        widget.flag("showHourly"),
    )?;
    for slot in 0..flamewm_weather::weather_feed::WEATHER_STRIP_DAYS {
        let hour = slot + 1;
        let (day, high) = match view.days.get(slot) {
            Some(day) => (day.weekday, day.high.as_str()),
            None => (EMPTY_TEXT, EMPTY_TEXT),
        };
        let time_id = NodeId::new(format_args!("{id}-weather-hour-{hour}-time"));
        let temp_id = NodeId::new(format_args!("{id}-weather-hour-{hour}-temp"));
        document.text_ref(time_id.as_str(), day)?;
        document.text_ref(temp_id.as_str(), high)?;
        document.foreground(time_id.as_str(), accent)?;
        document.foreground(temp_id.as_str(), text)?;
    }
    Ok(())
}

pub(super) fn sync_calendar(
    document: &mut impl UiDocumentAccess,
    id: &str,
    widget: &Widget,
    time: WallTime,
    accent: Rgb,
) -> Result<(), String> {
    let text = color(widget.color("textColor"), 255);
    let clear = color(widget.color("background"), 0);
    let marker = color(widget.color_or_accent("accentColor", accent), 255);
    let ink = color(flamewm_desktop_core::sticky::Rgb::new(16, 16, 16), 255);
    let month = usize::from(time.month.clamp(1, 12)) - 1;
    let month_id = NodeId::new(format_args!("{id}-cal-month"));
    document.visible(month_id.as_str(), widget.flag("showMonth"))?;
    document.text_ref(month_id.as_str(), month_name_upper(month))?;
    document.foreground(month_id.as_str(), text)?;
    for (column, initial) in WEEKDAY_INITIALS.iter().enumerate() {
        let cell = NodeId::new(format_args!("{id}-cal-wd-{column}"));
        document.text_ref(cell.as_str(), initial)?;
        document.foreground(cell.as_str(), text)?;
    }
    let weeks = flamewm_widgets_core::widgets::calendar_weeks(time.year, u32::from(time.month));
    for (row, days) in weeks.iter().enumerate() {
        for (column, day) in days.iter().enumerate() {
            let cell = NodeId::new(format_args!("{id}-cal-{row}-{column}"));
            let today = *day != 0 && *day == u32::from(time.day);
            if *day == 0 {
                document.text_ref(cell.as_str(), EMPTY_TEXT)?;
            } else {
                let label = NodeId::new(format_args!("{day}"));
                document.text_ref(cell.as_str(), label.as_str())?;
            }
            document.foreground(cell.as_str(), if today { ink } else { text })?;
            document.background(cell.as_str(), if today { marker } else { clear })?;
        }
    }
    Ok(())
}

/// Uppercase month name, built once: the calendar sync runs on every widget tick and used to
/// allocate a fresh uppercase string each time.
fn month_name_upper(month: usize) -> &'static str {
    static NAMES: std::sync::OnceLock<[String; 12]> = std::sync::OnceLock::new();
    let names = NAMES.get_or_init(|| flamewm_api::format::MONTH_NAMES.map(str::to_uppercase));
    &names[month.min(11)]
}

pub(super) fn sync_media(
    document: &mut impl UiDocumentAccess,
    id: &str,
    widget: &Widget,
    media: &MediaSnapshot,
    accent: Rgb,
) -> Result<(), String> {
    let available =
        media.availability == ServiceAvailability::Available && !media.active_bus_name.is_empty();
    let title = if available && !media.title.is_empty() {
        media.title.as_str()
    } else if available {
        "Unknown track"
    } else {
        "Nothing playing"
    };
    let player = if available && !media.identity.is_empty() {
        media.identity.to_uppercase()
    } else {
        "MEDIA".to_owned()
    };
    let player_id = NodeId::new(format_args!("{id}-media-player"));
    let title_id = NodeId::new(format_args!("{id}-media-title"));
    let artist_id = NodeId::new(format_args!("{id}-media-artist"));
    let controls_id = NodeId::new(format_args!("{id}-media-controls"));
    let play_id = NodeId::new(format_args!("{id}-media-play-icon"));
    let pause_id = NodeId::new(format_args!("{id}-media-pause-icon"));
    let prev_id = NodeId::new(format_args!("{id}-media-prev"));
    let next_id = NodeId::new(format_args!("{id}-media-next"));
    document.text_ref(player_id.as_str(), &player)?;
    document.text_ref(title_id.as_str(), title)?;
    document.text_ref(artist_id.as_str(), &media.artist)?;
    document.visible(player_id.as_str(), widget.flag("showPlayer"))?;
    document.visible(
        artist_id.as_str(),
        widget.flag("showArtist") && available && !media.artist.is_empty(),
    )?;
    document.visible(
        controls_id.as_str(),
        widget.flag("showControls") && available,
    )?;
    let playing = media.playback == PlaybackState::Playing;
    document.visible(play_id.as_str(), !playing)?;
    document.visible(pause_id.as_str(), playing)?;
    document.visible(prev_id.as_str(), media.can_previous)?;
    document.visible(next_id.as_str(), media.can_next)?;
    let text = color(widget.color("textColor"), 255);
    document.foreground(title_id.as_str(), text)?;
    document.foreground(artist_id.as_str(), text)?;
    document.foreground(
        player_id.as_str(),
        color(widget.color_or_accent("accentColor", accent), 255),
    )
}

/// Cards narrower than this (one grid cell) use their compact layout.
pub(super) const COMPACT_CARD_WIDTH: i32 = 150;

/// Font size for `chars` glyphs (about 0.62 em each) across a card's inner width,
/// never above `configured` and never below 9 px.
pub(super) fn fitted_font_size(configured: f32, chars: usize, card_width: f32) -> f32 {
    let inner = card_width - WIDGET_PADDING * 2.0;
    let fit = inner / (chars.max(1) as f32 * 0.62);
    configured.min(fit).max(9.0).floor()
}

/// Shortens `text` with a trailing ellipsis until it fits `max_width`.
pub(super) fn ellipsize(text: &str, size: f32, bold: bool, max_width: f32) -> String {
    if estimate_text_width(text, size, bold) <= max_width {
        return text.to_owned();
    }
    // Truncate the candidate in place: the old loop re-collected every kept char into a new
    // String for each dropped char, which is quadratic on long labels.
    let mut candidate = text.to_owned();
    while candidate.pop().is_some() {
        candidate.push('…');
        if estimate_text_width(&candidate, size, bold) <= max_width {
            return candidate;
        }
        candidate.pop();
    }
    "…".to_owned()
}

pub(super) fn sync_custom(
    document: &mut impl UiDocumentAccess,
    id: &str,
    widget: &Widget,
    placeholders: &Placeholders,
) -> Result<(), String> {
    let base_color = widget.color("textColor");
    let base = SpanStyle {
        color: Some(base_color),
        background: None,
        bold: widget.flag("bold"),
    };
    let lines = parsed_markup(id, widget, base);
    let inner_width = widget.rect.width as f32 - WIDGET_PADDING * 2.0;
    let configured = widget.value("textSize") as f32;
    // Expand every span once: the width probe below and the draw pass both read the same
    // text, and the old code ran the placeholder expansion twice per span.
    let expanded: Vec<Vec<String>> = lines
        .iter()
        .map(|spans| {
            spans
                .iter()
                .map(|span| expand_placeholders(&span.text, placeholders))
                .collect()
        })
        .collect();
    // Shrink the text when the widest line would overflow the card, down to 9 px.
    let widest = lines
        .iter()
        .zip(&expanded)
        .map(|(spans, texts)| {
            spans
                .iter()
                .zip(texts)
                .map(|(span, text)| estimate_text_width(text, configured, span.style.bold))
                .sum::<f32>()
        })
        .fold(0.0_f32, f32::max);
    let size = if widest > inner_width {
        (configured * inner_width / widest)
            .floor()
            .min(configured)
            .max(9.0_f32.min(configured))
    } else {
        configured
    };
    let align = widget.align();
    for line_index in 0..MAX_TEMPLATE_LINES {
        let line_id = NodeId::new(format_args!("{id}-line-{}", line_index + 1));
        let line = lines.get(line_index);
        document.visible(line_id.as_str(), line.is_some())?;
        set_alignment(document, line_id.as_str(), align)?;
        for span_index in 0..MAX_LINE_SPANS {
            let span_id = NodeId::new(format_args!("{}-span-{}", line_id.as_str(), span_index + 1));
            let Some(span) = line.and_then(|spans| spans.get(span_index)) else {
                document.visible(span_id.as_str(), false)?;
                continue;
            };
            let text = ellipsize(
                expanded
                    .get(line_index)
                    .and_then(|texts| texts.get(span_index))
                    .map_or("", String::as_str),
                size,
                span.style.bold,
                inner_width,
            );
            document.size(
                span_id.as_str(),
                estimate_text_width(&text, size, span.style.bold),
                (size * 1.3).ceil(),
            )?;
            if text.is_empty() {
                document.text_ref(span_id.as_str(), "\u{200b}")?;
            } else {
                let shown = display_text(&text);
                document.text_ref(span_id.as_str(), &shown)?;
            }
            document.font_size(span_id.as_str(), size)?;
            document.font_weight(span_id.as_str(), if span.style.bold { 700 } else { 400 })?;
            document.foreground(
                span_id.as_str(),
                color(span.style.color.unwrap_or(base_color), 255),
            )?;
            match span.style.background {
                Some(background) => {
                    document.background(span_id.as_str(), color(background, 255))?;
                }
                None => document.background_clear(span_id.as_str())?,
            }
            document.visible(span_id.as_str(), true)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gauge_with_every_text_option_off_centres_the_ring() {
        let mut widget = Widget::new(1, WidgetKind::Cpu, Point::new(0, 0));
        assert!(gauge_side_by_side(&widget));
        for key in ["showTitle", "showPercent", "showDetails"] {
            assert!(widget.set_value(key, 0));
        }
        assert!(!gauge_side_by_side(&widget));
    }
}
