//! Taskbar clock projection: display settings, time text and date helpers.

use chrono::{DateTime, Datelike, Local};
use flamewm_platform::settings::ClockFormat;
use flamewm_ui_x11::UiDocumentAccess;

/// Taskbar clock presentation from `taskbarClockFormat`, `taskbarShowSeconds`
/// and `taskbarShowDate`. Defaults match `ProductSettings::default()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockDisplay {
    pub format: ClockFormat,
    pub show_seconds: bool,
    pub show_date: bool,
}

impl Default for ClockDisplay {
    fn default() -> Self {
        Self {
            format: ClockFormat::TwentyFour,
            show_seconds: false,
            show_date: true,
        }
    }
}

/// Formatted clock strings for one displayed instant and presentation.
struct ClockTexts {
    time: String,
    title: String,
    /// `None` while the date node is hidden: it is never read then.
    date: Option<String>,
}

/// Everything the clock strings depend on, truncated to what is displayed.
///
/// The local UTC offset is part of the key: a time-zone change (an
/// `/etc/localtime` swap included) moves the offset and the civil fields
/// together, so a cached string can never survive it. No pattern formats `%Z`,
/// so an abbreviation-only change cannot alter the text. Seconds are keyed only
/// when shown.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ClockTextKey {
    date: chrono::NaiveDate,
    hour: u32,
    minute: u32,
    second: u32,
    offset_seconds: i32,
    display: ClockDisplay,
}

thread_local! {
    /// Last formatted clock strings. One entry is enough: every caller within a
    /// tick asks for the same instant and presentation.
    static CLOCK_TEXT_CACHE: std::cell::RefCell<Option<(ClockTextKey, std::rc::Rc<ClockTexts>)>> =
        const { std::cell::RefCell::new(None) };
    /// Display of the last configured clock projection. Panel and dock status rebuilds
    /// carry no settings, so they reuse it rather than the product default.
    static CONFIGURED_CLOCK: std::cell::Cell<ClockDisplay> =
        std::cell::Cell::new(ClockDisplay::default());
}

fn clock_text_key(now: DateTime<Local>, display: ClockDisplay) -> ClockTextKey {
    use chrono::Timelike as _;
    ClockTextKey {
        date: now.date_naive(),
        hour: now.hour(),
        minute: now.minute(),
        second: if display.show_seconds {
            now.second()
        } else {
            0
        },
        offset_seconds: now.offset().local_minus_utc(),
        display,
    }
}

fn time_pattern(display: ClockDisplay) -> &'static str {
    match (display.format, display.show_seconds) {
        (ClockFormat::TwentyFour, false) => "%H:%M",
        (ClockFormat::TwentyFour, true) => "%H:%M:%S",
        (ClockFormat::Twelve, false) => "%-I:%M %p",
        (ClockFormat::Twelve, true) => "%-I:%M:%S %p",
    }
}

impl ClockTexts {
    fn format(now: DateTime<Local>, display: ClockDisplay) -> Self {
        Self {
            time: now.format(time_pattern(display)).to_string(),
            title: now.format("%A, %-d %B %Y").to_string(),
            date: display
                .show_date
                .then(|| now.format("%-d/%-m/%y").to_string()),
        }
    }
}

/// Runs `f` with the formatted strings for `now`/`display`, formatting them only
/// when the displayed minute (or second, when shown), the offset, or a setting
/// changed since the last call.
fn with_clock_texts<R>(
    now: DateTime<Local>,
    display: ClockDisplay,
    f: impl FnOnce(&ClockTexts) -> R,
) -> R {
    let key = clock_text_key(now, display);
    // Clone the handle inside the borrow and format outside it: the callback may
    // touch the document, which must never re-enter this cache's borrow.
    let texts = CLOCK_TEXT_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let texts = match cache.take() {
            Some((cached, texts)) if cached == key => texts,
            _ => std::rc::Rc::new(ClockTexts::format(now, display)),
        };
        *cache = Some((key, std::rc::Rc::clone(&texts)));
        texts
    });
    f(&texts)
}

/// Time text for the taskbar clock: `HH:MM` or `HH:MM:SS` in 24h, `H:MM AM/PM`
/// or `H:MM:SS AM/PM` in 12h.
#[must_use]
pub fn clock_time_text(display: ClockDisplay, now: DateTime<Local>) -> String {
    // The per-second tick needs only the time: formatting the title and date too (through
    // `with_clock_texts`) rebuilds two unused strings each second with seconds shown.
    now.format(time_pattern(display)).to_string()
}

/// Panel and dock rebuild paths carry no settings. They reuse the display of the last configured
/// projection, so a rebuild keeps the 12-hour, seconds and date-visibility settings instead of
/// resetting the clock to the product default until the next midnight or settings change.
pub fn project_clock(document: &mut impl UiDocumentAccess) -> Result<(), String> {
    project_clock_at(
        document,
        Local::now(),
        CONFIGURED_CLOCK.with(std::cell::Cell::get),
    )
}

pub fn project_clock_at(
    document: &mut impl UiDocumentAccess,
    now: DateTime<Local>,
    display: ClockDisplay,
) -> Result<(), String> {
    project_clock_time_at(document, now, display)?;
    with_clock_texts(now, display, |texts| {
        document.attribute("clock-button", "title", &texts.title)?;
        // A hidden date node is never read: skip its text mutation and only
        // re-apply visibility. The next visible projection rewrites the text.
        if let Some(date) = &texts.date {
            document.text_ref("clock-date", date)?;
        }
        document.visible("clock-date", display.show_date)
    })
}

/// Time text only, for a tick that did not cross midnight and did not change the
/// clock settings. The date string then stays in the document, so a seconds-mode
/// clock does not format and rewrite the unchanged date once per second. Also the
/// time half of [`project_clock_at`].
pub fn project_clock_time_at(
    document: &mut impl UiDocumentAccess,
    now: DateTime<Local>,
    display: ClockDisplay,
) -> Result<(), String> {
    CONFIGURED_CLOCK.with(|configured| configured.set(display));
    with_clock_texts(now, display, |texts| {
        document.text_ref("clock-time", &texts.time)
    })
}

#[must_use]
pub fn local_date() -> (i32, u8, u8) {
    let now = Local::now();
    (now.year(), now.month() as u8, now.day() as u8)
}

pub(super) fn month_name(month: u8) -> &'static str {
    flamewm_api::format::month_name(month)
}

#[cfg(test)]
mod clock_display_tests {
    use super::{clock_time_text, ClockDisplay, ClockFormat};
    use chrono::{Local, TimeZone};

    fn at(hour: u32, minute: u32, second: u32) -> chrono::DateTime<Local> {
        Local
            .with_ymd_and_hms(2026, 10, 12, hour, minute, second)
            .single()
            .expect("unambiguous local time")
    }

    fn display(format: ClockFormat, show_seconds: bool) -> ClockDisplay {
        ClockDisplay {
            format,
            show_seconds,
            show_date: true,
        }
    }

    #[test]
    fn twenty_four_hour_clock_omits_seconds_by_default() {
        let text = clock_time_text(display(ClockFormat::TwentyFour, false), at(14, 5, 9));
        assert_eq!(text, "14:05");
    }

    #[test]
    fn twenty_four_hour_clock_shows_seconds_when_enabled() {
        let text = clock_time_text(display(ClockFormat::TwentyFour, true), at(14, 5, 9));
        assert_eq!(text, "14:05:09");
    }

    #[test]
    fn twelve_hour_clock_uses_unpadded_hour_and_meridiem() {
        let text = clock_time_text(display(ClockFormat::Twelve, false), at(14, 5, 9));
        assert_eq!(text, "2:05 PM");
    }

    #[test]
    fn twelve_hour_midnight_and_noon_map_to_twelve() {
        assert_eq!(
            clock_time_text(display(ClockFormat::Twelve, false), at(0, 30, 0)),
            "12:30 AM"
        );
        assert_eq!(
            clock_time_text(display(ClockFormat::Twelve, false), at(12, 0, 0)),
            "12:00 PM"
        );
    }

    #[test]
    fn twelve_hour_clock_shows_seconds_when_enabled() {
        let text = clock_time_text(display(ClockFormat::Twelve, true), at(9, 7, 3));
        assert_eq!(text, "9:07:03 AM");
    }

    #[test]
    fn default_display_matches_product_defaults() {
        let defaults = ClockDisplay::default();
        assert_eq!(defaults.format, ClockFormat::TwentyFour);
        assert!(!defaults.show_seconds);
        assert!(defaults.show_date);
    }

    #[test]
    fn rebuild_projection_keeps_last_configured_clock() {
        use flamewm_ui_x11::test_support::RecordingUiDoc;
        let mut configured_doc = RecordingUiDoc::default();
        let configured = ClockDisplay {
            show_date: false,
            ..display(ClockFormat::Twelve, false)
        };
        super::project_clock_time_at(&mut configured_doc, at(14, 5, 9), configured)
            .expect("configured projection succeeds");
        let mut rebuilt = RecordingUiDoc::default();
        super::project_clock(&mut rebuilt).expect("rebuild projection succeeds");
        let time = rebuilt.texts.get("clock-time").expect("time written");
        assert!(time.ends_with("AM") || time.ends_with("PM"), "{time}");
    }
}

#[cfg(test)]
mod bench_clock;
