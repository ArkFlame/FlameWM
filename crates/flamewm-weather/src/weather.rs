//! Taskbar weather data layer (A09 part 1). View-independent: no UI here.
//!
//! Providers implement [`WeatherProvider`]. The Open-Meteo provider lives in
//! flamewm-shell (`weather_provider.rs`). LICENSING: Open-Meteo's free API is for noncommercial use
//! only and its data requires attribution ([`OPEN_METEO_ATTRIBUTION`]). Check
//! the current terms before shipping commercially. `FlameWM` shows attribution in Settings.
//!
//! Network access is isolated behind [`HttpGet`]; no network code lives here.
//!
//! No timers or polling live here. The caller decides when to refresh, and
//! must not refresh while [`WeatherSettings::enabled`] is false.

use flamewm_api::settings::{SettingValue, SettingsChange, SettingsSnapshot};
use std::fmt::Write as _;

const NAME_MAX_CHARS: usize = 80;

/// Attribution shown beside the Weather toggle in Settings.
pub const OPEN_METEO_ATTRIBUTION: &str = "Weather data by Open-Meteo.com (CC BY 4.0)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeatherError {
    InvalidLocation(&'static str),
    InvalidQuery,
    Transport,
    TooLarge,
    Parse(&'static str),
}

#[derive(Debug, Clone, PartialEq)]
pub struct WeatherLocation {
    pub name: String,
    pub latitude: f64,
    pub longitude: f64,
    pub country: Option<String>,
}

impl WeatherLocation {
    pub fn new(
        name: &str,
        latitude: f64,
        longitude: f64,
        country: Option<&str>,
    ) -> Result<Self, WeatherError> {
        if !(-90.0..=90.0).contains(&latitude) {
            return Err(WeatherError::InvalidLocation("latitude"));
        }
        if !(-180.0..=180.0).contains(&longitude) {
            return Err(WeatherError::InvalidLocation("longitude"));
        }
        let country = country.map(|c| clean_label(c, "country")).transpose()?;
        Ok(Self {
            name: clean_label(name, "name")?,
            latitude,
            longitude,
            country,
        })
    }
}

fn clean_label(raw: &str, what: &'static str) -> Result<String, WeatherError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > NAME_MAX_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return Err(WeatherError::InvalidLocation(what));
    }
    Ok(trimmed.to_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeatherCondition {
    Clear,
    FewClouds,
    Overcast,
    Fog,
    Drizzle,
    Rain,
    Snow,
    Storm,
    Unknown,
}

impl WeatherCondition {
    /// Every condition, in declaration order: the one list icon nodes, tags and tints iterate.
    pub const ALL: [Self; 9] = [
        Self::Clear,
        Self::FewClouds,
        Self::Overcast,
        Self::Fog,
        Self::Drizzle,
        Self::Rain,
        Self::Snow,
        Self::Storm,
        Self::Unknown,
    ];

    /// WMO weather interpretation codes, as used by Open-Meteo.
    #[must_use]
    pub fn from_wmo_code(code: u8) -> Self {
        match code {
            0 => Self::Clear,
            1 | 2 => Self::FewClouds,
            3 => Self::Overcast,
            45 | 48 => Self::Fog,
            51 | 53 | 55 | 56 | 57 => Self::Drizzle,
            61 | 63 | 65 | 66 | 67 | 80 | 81 | 82 => Self::Rain,
            71 | 73 | 75 | 77 | 85 | 86 => Self::Snow,
            95 | 96 | 99 => Self::Storm,
            _ => Self::Unknown,
        }
    }

    #[must_use]
    pub fn icon_name(self) -> &'static str {
        match self {
            Self::Clear => "weather-clear",
            Self::FewClouds => "weather-few-clouds",
            Self::Overcast => "weather-overcast",
            Self::Fog => "weather-fog",
            Self::Drizzle => "weather-showers-scattered",
            Self::Rain => "weather-showers",
            Self::Snow => "weather-snow",
            Self::Storm => "weather-storm",
            Self::Unknown => "weather-none-available",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DayForecast {
    /// ISO date, YYYY-MM-DD, in the location's local time zone.
    pub date: String,
    pub condition: WeatherCondition,
    pub min_c: i32,
    pub max_c: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WeatherSnapshot {
    pub location: WeatherLocation,
    /// Whole degrees Celsius; convert with [`TemperatureUnit::convert_c`].
    pub temperature_c: i32,
    pub condition: WeatherCondition,
    pub days: Vec<DayForecast>,
    /// Whether the location is in daylight now (Open-Meteo `current.is_day`). Only the clear
    /// sky tint reads it. The published feed carries it as an optional sixth field; a payload
    /// without it decodes as day.
    pub is_day: bool,
    /// Unix seconds when the data was fetched.
    pub fetched_at: u64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum WeatherState {
    #[default]
    Disabled,
    Unconfigured,
    Loading,
    Ready(WeatherSnapshot),
    Offline(Option<WeatherSnapshot>),
    Error(WeatherError),
}

impl WeatherState {
    /// Transition at the start of a caller-driven refresh.
    ///
    /// A cached snapshot survives only while it belongs to the configured location: a
    /// location change is a new generation, so the previous city's forecast is dropped
    /// instead of being shown or kept as the offline fallback under the new settings.
    #[must_use]
    pub fn begin_refresh(self, settings: &WeatherSettings) -> Self {
        if !settings.enabled {
            return Self::Disabled;
        }
        let Some(location) = settings.location.as_ref() else {
            return Self::Unconfigured;
        };
        let cached_location = match &self {
            Self::Ready(snapshot) | Self::Offline(Some(snapshot)) => Some(&snapshot.location),
            _ => None,
        };
        if cached_location == Some(location) {
            self
        } else {
            Self::Loading
        }
    }

    /// Transition when the fetch for `requested` completes. A failure keeps the last good
    /// snapshot of that same city as `Offline`; with none it becomes `Error`. A cached snapshot
    /// of another city is never kept as the fallback.
    #[must_use]
    pub fn finish_refresh(
        self,
        requested: &WeatherLocation,
        result: Result<WeatherSnapshot, WeatherError>,
    ) -> Self {
        let last = match self {
            Self::Ready(s) | Self::Offline(Some(s)) if s.location == *requested => Some(s),
            _ => None,
        };
        match (result, last) {
            (Ok(snapshot), _) => Self::Ready(snapshot),
            (Err(_), Some(last)) => Self::Offline(Some(last)),
            (Err(error), None) => Self::Error(error),
        }
    }

    /// [`Self::finish_refresh`] for a fetch that may have been in flight while the settings
    /// changed. A result for `requested` that lands after the widget was turned off, after the
    /// location was cleared, or after it changed to another city, must not resurrect a forecast
    /// or show an error: the state follows the current settings instead. This covers failures
    /// too, since a late error from the previous city is not the current city's error.
    #[must_use]
    pub fn finish_refresh_for(
        self,
        settings: &WeatherSettings,
        requested: &WeatherLocation,
        result: Result<WeatherSnapshot, WeatherError>,
    ) -> Self {
        if !settings.accepts(requested, &result) {
            return self.begin_refresh(settings);
        }
        self.finish_refresh(requested, result)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TemperatureUnit {
    #[default]
    Celsius,
    Fahrenheit,
}

impl TemperatureUnit {
    #[must_use]
    pub fn convert_c(self, celsius: i32) -> i32 {
        match self {
            Self::Celsius => celsius,
            Self::Fahrenheit => (f64::from(celsius) * 9.0 / 5.0 + 32.0).round() as i32,
        }
    }

    /// Stored and wire tag for this unit.
    #[must_use]
    pub fn tag(self) -> &'static str {
        match self {
            Self::Celsius => "celsius",
            Self::Fahrenheit => "fahrenheit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct WeatherSettings {
    pub enabled: bool,
    pub location: Option<WeatherLocation>,
    pub units: TemperatureUnit,
}

impl WeatherSettings {
    pub const SETTINGS_KEY: &str = "weatherEnabled";
    pub const LOCATION_KEY: &str = "weatherLocation";
    pub const UNITS_KEY: &str = "weatherUnits";

    /// Whether a fetch for `requested` still belongs to these settings: the widget is on, the
    /// location is still `requested`, and the provider answered for that same place. The one rule
    /// behind [`WeatherState::finish_refresh_for`] and the scheduler, so both drop the same results.
    #[must_use]
    pub fn accepts(
        &self,
        requested: &WeatherLocation,
        result: &Result<WeatherSnapshot, WeatherError>,
    ) -> bool {
        self.enabled
            && self.location.as_ref() == Some(requested)
            && !matches!(result, Ok(s) if s.location != *requested)
    }

    #[must_use]
    pub fn from_snapshot(snapshot: &SettingsSnapshot) -> Self {
        Self {
            enabled: matches!(
                snapshot.values.get(Self::SETTINGS_KEY),
                Some(SettingValue::Boolean(true))
            ),
            location: stored_text(snapshot, Self::LOCATION_KEY).and_then(decode_location),
            units: match stored_text(snapshot, Self::UNITS_KEY) {
                Some("fahrenheit") => TemperatureUnit::Fahrenheit,
                _ => TemperatureUnit::Celsius,
            },
        }
    }

    /// Changes to persist through the settings transaction. A `None` location
    /// clears the stored key.
    #[must_use]
    pub fn to_changes(&self) -> Vec<SettingsChange> {
        let location = self
            .location
            .as_ref()
            .map(|l| SettingValue::Text(encode_location(l)));
        [
            (
                Self::SETTINGS_KEY,
                Some(SettingValue::Boolean(self.enabled)),
            ),
            (Self::LOCATION_KEY, location),
            (
                Self::UNITS_KEY,
                Some(SettingValue::Text(self.units.tag().to_owned())),
            ),
        ]
        .into_iter()
        .map(|(key, value)| SettingsChange {
            key: key.to_owned(),
            value,
        })
        .collect()
    }
}

fn stored_text<'a>(snapshot: &'a SettingsSnapshot, key: &str) -> Option<&'a str> {
    match snapshot.values.get(key) {
        Some(SettingValue::Text(text)) => Some(text.as_str()),
        _ => None,
    }
}

/// Encoded as `latitude<TAB>longitude<TAB>country<TAB>name`. Names and
/// countries never contain control characters, so tabs cannot collide.
fn encode_location(l: &WeatherLocation) -> String {
    let country = l.country.as_deref().unwrap_or("");
    format!("{}\t{}\t{country}\t{}", l.latitude, l.longitude, l.name)
}

fn decode_location(text: &str) -> Option<WeatherLocation> {
    let mut parts = text.splitn(4, '\t');
    let latitude = parts.next()?.parse::<f64>().ok()?;
    let longitude = parts.next()?.parse::<f64>().ok()?;
    let country = parts.next().filter(|c| !c.is_empty());
    WeatherLocation::new(parts.next()?, latitude, longitude, country).ok()
}

/// Main shell -> quick-control popup host: the settings and state the popup projects.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WeatherFeed {
    pub settings: WeatherSettings,
    pub state: WeatherState,
}

/// Feed fields are joined by U+001F; snapshot fields by U+001E. Labels reject
/// control characters, so neither separator can appear inside a value.
const FEED_SEP: char = '\u{1f}';
const SNAPSHOT_SEP: char = '\u{1e}';

/// Joins fields without allocating a separator `String` per call (the old
/// `join(&SEP.to_string())` did, on every feed encode).
fn join_fields<'a>(fields: impl IntoIterator<Item = &'a str>, separator: char) -> String {
    let mut text = String::new();
    for (index, field) in fields.into_iter().enumerate() {
        if index > 0 {
            text.push(separator);
        }
        text.push_str(field);
    }
    text
}

impl WeatherFeed {
    /// `enabled`, `units`, `location`, state tag, state payload.
    #[must_use]
    pub fn encode(&self) -> String {
        let (tag, payload) = match &self.state {
            WeatherState::Disabled => ("disabled", String::new()),
            WeatherState::Unconfigured => ("unconfigured", String::new()),
            WeatherState::Loading => ("loading", String::new()),
            WeatherState::Ready(s) => ("ready", encode_snapshot(s)),
            WeatherState::Offline(Some(s)) => ("offline", encode_snapshot(s)),
            WeatherState::Offline(None) => ("offline-none", String::new()),
            WeatherState::Error(error) => ("error", error_tag(*error).to_owned()),
        };
        let location = self
            .settings
            .location
            .as_ref()
            .map(encode_location)
            .unwrap_or_default();
        join_fields(
            [
                if self.settings.enabled { "1" } else { "0" },
                self.settings.units.tag(),
                location.as_str(),
                tag,
                payload.as_str(),
            ],
            FEED_SEP,
        )
    }

    #[must_use]
    pub fn decode(text: &str) -> Option<Self> {
        // Split by iterator instead of collecting a Vec: decode runs on every settings or
        // feed read, and the five fields are matched by position anyway.
        let mut fields = text.split(FEED_SEP);
        let (Some(enabled), Some(units), Some(location), Some(tag), Some(payload)) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            return None;
        };
        if fields.next().is_some() {
            return None;
        }
        let settings = WeatherSettings {
            enabled: match enabled {
                "1" => true,
                "0" => false,
                _ => return None,
            },
            units: match units {
                "celsius" => TemperatureUnit::Celsius,
                "fahrenheit" => TemperatureUnit::Fahrenheit,
                _ => return None,
            },
            location: if location.is_empty() {
                None
            } else {
                Some(decode_location(location)?)
            },
        };
        let state = match tag {
            "disabled" => WeatherState::Disabled,
            "unconfigured" => WeatherState::Unconfigured,
            "loading" => WeatherState::Loading,
            "ready" => WeatherState::Ready(decode_snapshot(payload)?),
            "offline" => WeatherState::Offline(Some(decode_snapshot(payload)?)),
            "offline-none" => WeatherState::Offline(None),
            "error" => WeatherState::Error(decode_error_tag(payload)?),
            _ => return None,
        };
        Some(Self { settings, state })
    }
}

fn encode_snapshot(s: &WeatherSnapshot) -> String {
    // One buffer for the day list instead of a Vec of Strings plus join.
    let mut days = String::new();
    for (index, day) in s.days.iter().enumerate() {
        if index > 0 {
            days.push(';');
        }
        let _ = write!(
            days,
            "{}|{}|{}|{}",
            day.date,
            condition_tag(day.condition),
            day.min_c,
            day.max_c
        );
    }
    let temperature_c = s.temperature_c.to_string();
    let fetched_at = s.fetched_at.to_string();
    let location = encode_location(&s.location);
    // Sixth field: the daylight flag. Payloads without it decode as daylight.
    let is_day = if s.is_day { "1" } else { "0" };
    join_fields(
        [
            temperature_c.as_str(),
            condition_tag(s.condition),
            fetched_at.as_str(),
            days.as_str(),
            location.as_str(),
            is_day,
        ],
        SNAPSHOT_SEP,
    )
}

fn decode_snapshot(text: &str) -> Option<WeatherSnapshot> {
    let mut parts = text.splitn(6, SNAPSHOT_SEP);
    let temperature_c = parts.next()?.parse().ok()?;
    let condition = condition_from_tag(parts.next()?)?;
    let fetched_at = parts.next()?.parse().ok()?;
    let days_text = parts.next()?;
    let location = decode_location(parts.next()?)?;
    let is_day = match parts.next() {
        None | Some("1") => true,
        Some("0") => false,
        Some(_) => return None,
    };
    let days = if days_text.is_empty() {
        Vec::new()
    } else {
        days_text
            .split(';')
            .map(decode_day)
            .collect::<Option<Vec<_>>>()?
    };
    Some(WeatherSnapshot {
        location,
        temperature_c,
        condition,
        days,
        is_day,
        fetched_at,
    })
}

fn decode_day(text: &str) -> Option<DayForecast> {
    let mut parts = text.split('|');
    let date = parts.next()?;
    let condition = condition_from_tag(parts.next()?)?;
    let min_c = parts.next()?.parse().ok()?;
    let max_c = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(DayForecast {
        date: date.to_owned(),
        condition,
        min_c,
        max_c,
    })
}

fn condition_tag(condition: WeatherCondition) -> &'static str {
    match condition {
        WeatherCondition::Clear => "clear",
        WeatherCondition::FewClouds => "few-clouds",
        WeatherCondition::Overcast => "overcast",
        WeatherCondition::Fog => "fog",
        WeatherCondition::Drizzle => "drizzle",
        WeatherCondition::Rain => "rain",
        WeatherCondition::Snow => "snow",
        WeatherCondition::Storm => "storm",
        WeatherCondition::Unknown => "unknown",
    }
}

fn condition_from_tag(tag: &str) -> Option<WeatherCondition> {
    WeatherCondition::ALL
        .into_iter()
        .find(|c| condition_tag(*c) == tag)
}

fn error_tag(error: WeatherError) -> &'static str {
    match error {
        WeatherError::InvalidLocation(_) => "invalid-location",
        WeatherError::InvalidQuery => "invalid-query",
        WeatherError::Transport => "transport",
        WeatherError::TooLarge => "too-large",
        WeatherError::Parse(_) => "parse",
    }
}

/// Static detail is not carried on the wire; the popup shows only the generic line.
fn decode_error_tag(tag: &str) -> Option<WeatherError> {
    Some(match tag {
        "invalid-location" => WeatherError::InvalidLocation("feed"),
        "invalid-query" => WeatherError::InvalidQuery,
        "transport" => WeatherError::Transport,
        "too-large" => WeatherError::TooLarge,
        "parse" => WeatherError::Parse("feed"),
        _ => return None,
    })
}

mod provider;
pub use provider::{HttpGet, WeatherProvider};

#[cfg(test)]
mod feed_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Exhaustive on purpose: adding a variant breaks this match until `ALL` lists it too.
    #[test]
    fn all_lists_every_condition_once_in_declaration_order() {
        let index = |c: WeatherCondition| match c {
            WeatherCondition::Clear => 0,
            WeatherCondition::FewClouds => 1,
            WeatherCondition::Overcast => 2,
            WeatherCondition::Fog => 3,
            WeatherCondition::Drizzle => 4,
            WeatherCondition::Rain => 5,
            WeatherCondition::Snow => 6,
            WeatherCondition::Storm => 7,
            WeatherCondition::Unknown => 8,
        };
        for (at, c) in WeatherCondition::ALL.into_iter().enumerate() {
            assert_eq!(index(c), at);
        }
    }

    fn berlin() -> WeatherLocation {
        WeatherLocation::new("Berlin", 52.52, 13.41, Some("Germany")).unwrap()
    }

    fn snapshot() -> WeatherSnapshot {
        WeatherSnapshot {
            location: berlin(),
            temperature_c: 12,
            condition: WeatherCondition::Overcast,
            days: Vec::new(),
            is_day: true,
            fetched_at: 1,
        }
    }

    fn apply(changes: Vec<SettingsChange>) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        for change in changes {
            match change.value {
                Some(value) => {
                    snapshot.values.insert(change.key, value);
                }
                None => {
                    snapshot.values.remove(&change.key);
                }
            }
        }
        snapshot
    }

    #[test]
    fn wmo_table_maps_codes_to_conditions_and_icons() {
        let table: &[(u8, WeatherCondition, &str)] = &[
            (0, WeatherCondition::Clear, "weather-clear"),
            (1, WeatherCondition::FewClouds, "weather-few-clouds"),
            (2, WeatherCondition::FewClouds, "weather-few-clouds"),
            (3, WeatherCondition::Overcast, "weather-overcast"),
            (45, WeatherCondition::Fog, "weather-fog"),
            (48, WeatherCondition::Fog, "weather-fog"),
            (53, WeatherCondition::Drizzle, "weather-showers-scattered"),
            (61, WeatherCondition::Rain, "weather-showers"),
            (82, WeatherCondition::Rain, "weather-showers"),
            (73, WeatherCondition::Snow, "weather-snow"),
            (86, WeatherCondition::Snow, "weather-snow"),
            (95, WeatherCondition::Storm, "weather-storm"),
            (99, WeatherCondition::Storm, "weather-storm"),
            (4, WeatherCondition::Unknown, "weather-none-available"),
            (98, WeatherCondition::Unknown, "weather-none-available"),
        ];
        for (code, condition, icon) in table {
            assert_eq!(
                WeatherCondition::from_wmo_code(*code),
                *condition,
                "code {code}"
            );
            assert_eq!(condition.icon_name(), *icon, "code {code}");
        }
    }

    #[test]
    fn location_validation_bounds() {
        assert!(WeatherLocation::new("Berlin", 90.0, -180.0, None).is_ok());
        assert!(WeatherLocation::new("  Berlin  ", -90.0, 180.0, Some("DE")).is_ok());
        assert_eq!(
            WeatherLocation::new("Berlin", 90.5, 0.0, None),
            Err(WeatherError::InvalidLocation("latitude"))
        );
        assert_eq!(
            WeatherLocation::new("Berlin", f64::NAN, 0.0, None),
            Err(WeatherError::InvalidLocation("latitude"))
        );
        assert_eq!(
            WeatherLocation::new("Berlin", 0.0, 180.5, None),
            Err(WeatherError::InvalidLocation("longitude"))
        );
        assert_eq!(
            WeatherLocation::new("Berlin", 0.0, f64::INFINITY, None),
            Err(WeatherError::InvalidLocation("longitude"))
        );
        assert_eq!(
            WeatherLocation::new("   ", 0.0, 0.0, None),
            Err(WeatherError::InvalidLocation("name"))
        );
        let long = "x".repeat(NAME_MAX_CHARS + 1);
        assert_eq!(
            WeatherLocation::new(&long, 0.0, 0.0, None),
            Err(WeatherError::InvalidLocation("name"))
        );
        assert_eq!(
            WeatherLocation::new("Ber\tlin", 0.0, 0.0, None),
            Err(WeatherError::InvalidLocation("name"))
        );
        assert_eq!(
            WeatherLocation::new("Berlin", 0.0, 0.0, Some("")),
            Err(WeatherError::InvalidLocation("country"))
        );
    }

    #[test]
    fn temperature_unit_conversion() {
        assert_eq!(TemperatureUnit::Celsius.convert_c(-7), -7);
        assert_eq!(TemperatureUnit::Fahrenheit.convert_c(0), 32);
        assert_eq!(TemperatureUnit::Fahrenheit.convert_c(100), 212);
        assert_eq!(TemperatureUnit::Fahrenheit.convert_c(-40), -40);
        assert_eq!(TemperatureUnit::Fahrenheit.convert_c(37), 99);
        assert_eq!(TemperatureUnit::Fahrenheit.convert_c(-17), 1);
    }

    #[test]
    fn settings_round_trip_through_snapshot() {
        let settings = WeatherSettings {
            enabled: true,
            location: Some(WeatherLocation::new("Sao\u{e3}o", -23.55, -46.63, None).unwrap()),
            units: TemperatureUnit::Fahrenheit,
        };
        let stored = apply(settings.to_changes());
        assert_eq!(WeatherSettings::from_snapshot(&stored), settings);

        let cleared = WeatherSettings {
            location: None,
            ..settings.clone()
        };
        let stored = apply(cleared.to_changes());
        assert_eq!(WeatherSettings::from_snapshot(&stored), cleared);
    }

    #[test]
    fn settings_defaults_and_invalid_stored_values() {
        let empty = WeatherSettings::from_snapshot(&SettingsSnapshot::new(0));
        assert_eq!(empty, WeatherSettings::default());
        assert!(!empty.enabled);
        assert_eq!(empty.units, TemperatureUnit::Celsius);

        let mut snapshot = SettingsSnapshot::new(0);
        snapshot.values.insert(
            WeatherSettings::SETTINGS_KEY.to_owned(),
            SettingValue::Text("yes".to_owned()),
        );
        snapshot.values.insert(
            WeatherSettings::LOCATION_KEY.to_owned(),
            SettingValue::Text("999\t0\t\tBad".to_owned()),
        );
        snapshot.values.insert(
            WeatherSettings::UNITS_KEY.to_owned(),
            SettingValue::Text("kelvin".to_owned()),
        );
        assert_eq!(
            WeatherSettings::from_snapshot(&snapshot),
            WeatherSettings::default()
        );
    }

    #[test]
    fn state_transitions() {
        let disabled = WeatherSettings::default();
        let unconfigured = WeatherSettings {
            enabled: true,
            ..Default::default()
        };
        let configured = WeatherSettings {
            enabled: true,
            location: Some(berlin()),
            units: TemperatureUnit::Celsius,
        };
        assert_eq!(
            WeatherState::Loading.begin_refresh(&disabled),
            WeatherState::Disabled
        );
        assert_eq!(
            WeatherState::Ready(snapshot()).begin_refresh(&disabled),
            WeatherState::Disabled
        );
        assert_eq!(
            WeatherState::Loading.begin_refresh(&unconfigured),
            WeatherState::Unconfigured
        );

        let loading = WeatherState::Disabled.begin_refresh(&configured);
        assert_eq!(loading, WeatherState::Loading);

        let snapshot = snapshot();
        let ready = loading
            .clone()
            .finish_refresh(&berlin(), Ok(snapshot.clone()));
        assert_eq!(ready, WeatherState::Ready(snapshot.clone()));
        assert_eq!(
            ready.clone().begin_refresh(&configured),
            WeatherState::Ready(snapshot.clone())
        );

        let offline = ready.finish_refresh(&berlin(), Err(WeatherError::Transport));
        assert_eq!(offline, WeatherState::Offline(Some(snapshot.clone())));
        assert_eq!(
            offline.clone().begin_refresh(&configured),
            WeatherState::Offline(Some(snapshot.clone()))
        );
        assert_eq!(
            offline.finish_refresh(&berlin(), Ok(snapshot.clone())),
            WeatherState::Ready(snapshot)
        );

        assert_eq!(
            WeatherState::Loading.finish_refresh(&berlin(), Err(WeatherError::TooLarge)),
            WeatherState::Error(WeatherError::TooLarge)
        );
        assert_eq!(
            WeatherState::Error(WeatherError::Transport).begin_refresh(&configured),
            WeatherState::Loading
        );
    }

    #[test]
    fn late_result_follows_current_settings() {
        let configured = WeatherSettings {
            enabled: true,
            location: Some(berlin()),
            units: TemperatureUnit::Celsius,
        };
        let turned_off = WeatherSettings {
            enabled: false,
            ..configured.clone()
        };
        let cleared = WeatherSettings {
            location: None,
            ..configured.clone()
        };
        let fetched = Ok(snapshot());
        let requested = berlin();
        assert_eq!(
            WeatherState::Loading.finish_refresh_for(&turned_off, &requested, fetched.clone()),
            WeatherState::Disabled
        );
        assert_eq!(
            WeatherState::Loading.finish_refresh_for(&cleared, &requested, fetched.clone()),
            WeatherState::Unconfigured
        );
        assert_eq!(
            WeatherState::Loading.finish_refresh_for(&configured, &requested, fetched.clone()),
            WeatherState::Ready(snapshot())
        );
        assert_eq!(
            WeatherState::Loading.finish_refresh_for(
                &configured,
                &requested,
                Err(WeatherError::Transport)
            ),
            WeatherState::Error(WeatherError::Transport)
        );
    }

    #[test]
    fn late_result_for_another_city_is_not_shown() {
        let berlin_settings = WeatherSettings {
            enabled: true,
            location: Some(berlin()),
            units: TemperatureUnit::Celsius,
        };
        let tokyo = WeatherLocation::new("Tokyo", 35.68, 139.69, Some("Japan")).unwrap();
        let tokyo_snapshot = WeatherSnapshot {
            location: tokyo.clone(),
            ..snapshot()
        };
        assert_eq!(
            WeatherState::Loading.finish_refresh_for(
                &berlin_settings,
                &tokyo,
                Ok(tokyo_snapshot.clone())
            ),
            WeatherState::Loading
        );
        // A late failure from Tokyo must not mark the Berlin refresh as failed.
        assert_eq!(
            WeatherState::Loading.finish_refresh_for(
                &berlin_settings,
                &tokyo,
                Err(WeatherError::Transport)
            ),
            WeatherState::Loading
        );
        // Tokyo's cached forecast is not kept as Berlin's offline fallback.
        assert_eq!(
            WeatherState::Ready(tokyo_snapshot)
                .finish_refresh(&berlin(), Err(WeatherError::Transport)),
            WeatherState::Error(WeatherError::Transport)
        );
    }
}
