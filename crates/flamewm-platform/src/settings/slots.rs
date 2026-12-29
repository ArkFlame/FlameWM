//! Typed bridges between `ProductSettings` fields and settings text and API values.

use super::*;

/// Typed bridge between one `ProductSettings` field and its file text, API value, and apply input.
pub(super) trait Slot: Sized + Clone {
    fn to_value(&self) -> SettingValue;
    fn from_text(text: &str, key: &str) -> FlameResult<Self>;
    fn from_value(value: &SettingValue, key: &str) -> FlameResult<Self>;
}

/// Text-valued slots read `SettingValue::Text` through their own `from_text`.
pub(super) fn from_text_value<T: Slot>(value: &SettingValue, key: &str) -> FlameResult<T> {
    match value {
        SettingValue::Text(text) => T::from_text(text, key),
        _ => invalid("setting requires text"),
    }
}

fn scheduler_bounds(key: &str) -> Option<(i64, i64)> {
    match key {
        "fullscreenWeight" | "foregroundWeight" => Some((100, 10_000)),
        "visibleWeight" => Some((10, 10_000)),
        "backgroundWeight" => Some((1, 1_000)),
        "backgroundQuotaPercent" => Some((5, 100)),
        _ => None,
    }
}

impl Slot for String {
    fn to_value(&self) -> SettingValue {
        SettingValue::Text(self.clone())
    }

    fn from_text(text: &str, key: &str) -> FlameResult<Self> {
        // The file is one `key=value` row per line: a line break inside a value would be written
        // raw and read back as an extra injected row. A lone `\r` stays accepted so an older saved
        // value never makes the whole file fail to load.
        if text.contains(['\n', '\0']) {
            return invalid_owned(format!("{key} must be a single line of text"));
        }
        Ok(text.to_owned())
    }

    fn from_value(value: &SettingValue, key: &str) -> FlameResult<Self> {
        from_text_value(value, key)
    }
}

impl Slot for f64 {
    fn to_value(&self) -> SettingValue {
        SettingValue::Text(self.to_string())
    }

    fn from_text(text: &str, key: &str) -> FlameResult<Self> {
        match flamewm_api::settings::parse_zoom_level(text) {
            Some(level) if key == "zoomLevel" => Ok(level),
            _ => invalid("zoomLevel must be a number"),
        }
    }

    fn from_value(value: &SettingValue, key: &str) -> FlameResult<Self> {
        from_text_value(value, key)
    }
}

impl Slot for bool {
    fn to_value(&self) -> SettingValue {
        SettingValue::Boolean(*self)
    }

    fn from_text(text: &str, key: &str) -> FlameResult<Self> {
        parse_bool(text, key)
    }

    fn from_value(value: &SettingValue, _key: &str) -> FlameResult<Self> {
        match value {
            SettingValue::Boolean(on) => Ok(*on),
            _ => invalid("setting requires boolean"),
        }
    }
}

impl Slot for u8 {
    fn to_value(&self) -> SettingValue {
        SettingValue::Percent(*self)
    }

    fn from_text(text: &str, key: &str) -> FlameResult<Self> {
        if let Some((min, max)) = scheduler_bounds(key) {
            let value: i64 = parse(text, key)?;
            return u8::try_from(value.clamp(min, max))
                .map_err(|_| FlameError::invalid("setting is out of range"));
        }
        parse(text, key)
    }

    fn from_value(value: &SettingValue, key: &str) -> FlameResult<Self> {
        match value {
            SettingValue::Percent(percent) if key == "backgroundQuotaPercent" => {
                Ok((*percent).clamp(5, 100))
            }
            SettingValue::Percent(percent) => Ok(*percent),
            _ => invalid("setting requires percent"),
        }
    }
}

macro_rules! integer_slot {
    ($($ty:ty),*) => {$(
        impl Slot for $ty {
            fn to_value(&self) -> SettingValue {
                SettingValue::Integer(i64::from(*self))
            }

            fn from_text(text: &str, key: &str) -> FlameResult<Self> {
                if let Some((min, max)) = scheduler_bounds(key) {
                    let value: i64 = parse(text, key)?;
                    return value.clamp(min, max).try_into().map_err(|_| {
                        FlameError::new(ErrorCode::InvalidArgument, format!("{key} is out of range"))
                    });
                }
                parse(text, key)
            }

            fn from_value(value: &SettingValue, key: &str) -> FlameResult<Self> {
                match value {
                    SettingValue::Integer(number) => scheduler_bounds(key)
                        .map_or(*number, |(min, max)| (*number).clamp(min, max))
                        .try_into()
                        .map_err(|_| {
                            FlameError::new(ErrorCode::InvalidArgument, format!("{key} is out of range"))
                        }),
                    _ => invalid("setting requires integer"),
                }
            }
        }
    )*};
}

integer_slot!(i8, u16);

pub(super) fn gated_animation(enabled: bool, style: AnimationStyle) -> AnimationStyle {
    if enabled { style } else { AnimationStyle::None }
}

pub(super) fn backdrop(opacity_percent: u8, blur_percent: u8) -> Backdrop {
    let radius_px = if opacity_percent >= 100 {
        0.0
    } else {
        f32::from(blur_percent) / 100.0 * 40.0
    };
    Backdrop {
        opacity_percent,
        blur_percent,
        radius_px,
    }
}

impl Slot for AnimationStyle {
    fn to_value(&self) -> SettingValue {
        SettingValue::Text(self.as_str().to_owned())
    }

    fn from_text(text: &str, key: &str) -> FlameResult<Self> {
        Self::parse_for(key, text).map_or_else(|| invalid_owned(format!("bad {key}")), Ok)
    }

    fn from_value(value: &SettingValue, key: &str) -> FlameResult<Self> {
        from_text_value(value, key)
    }
}

macro_rules! text_enum_slot {
    ($($ty:ty),*) => {$(
        impl Slot for $ty {
            fn to_value(&self) -> SettingValue {
                SettingValue::Text(self.as_str().to_owned())
            }

            fn from_text(text: &str, key: &str) -> FlameResult<Self> {
                Self::parse(text).map_or_else(|| invalid_owned(format!("bad {key}")), Ok)
            }

            fn from_value(value: &SettingValue, key: &str) -> FlameResult<Self> {
                from_text_value(value, key)
            }
        }
    )*};
}

text_enum_slot!(
    LockClockFormat,
    TaskbarStyle,
    MiddleClickAction,
    TaskbarFill,
    TaskbarGradientEdge,
    DockPosition,
    DockCornerStyle,
    LaunchFeedbackAnimation,
    BackgroundMode,
    WallpaperFit,
    ScreensaverMode,
    HotCornerAction,
    NightShiftMode,
    FullscreenScaling,
    GameModeProfile
);

impl Slot for GameModeExclusions {
    fn to_value(&self) -> SettingValue {
        SettingValue::Text(self.0.join(","))
    }

    fn from_text(text: &str, key: &str) -> FlameResult<Self> {
        if text.is_empty() {
            return Ok(Self::default());
        }
        let mut ids = Vec::new();
        for id in text.split(',') {
            if ids.len() >= 64
                || id.len() > 128
                || !is_valid_dock_app_id(id)
                || ids.iter().any(|existing| existing == id)
            {
                return invalid_owned(format!("bad {key} app id"));
            }
            ids.push(id.to_owned());
        }
        Ok(Self(ids))
    }

    fn from_value(value: &SettingValue, key: &str) -> FlameResult<Self> {
        from_text_value(value, key)
    }
}

/// Comma-separated app ids. Each id is validated; duplicates are dropped; capped at `DOCK_PINNED_MAX`.
impl Slot for Vec<String> {
    fn to_value(&self) -> SettingValue {
        SettingValue::Text(self.join(","))
    }

    fn from_text(text: &str, key: &str) -> FlameResult<Self> {
        let mut ids: Vec<String> = Vec::new();
        for raw in text.split(',').map(str::trim).filter(|id| !id.is_empty()) {
            if !is_valid_dock_app_id(raw) {
                return invalid_owned(format!("bad {key} app id"));
            }
            if !ids.iter().any(|id| id == raw) && ids.len() < DOCK_PINNED_MAX {
                ids.push(raw.to_owned());
            }
        }
        Ok(ids)
    }

    fn from_value(value: &SettingValue, key: &str) -> FlameResult<Self> {
        match value {
            SettingValue::Text(text) => Self::from_text(text, key),
            _ => invalid("setting requires text"),
        }
    }
}

/// Desktop-entry ids: ASCII letters, digits, `.`, `-`, `_`; 1..=128 bytes.
#[must_use]
pub fn is_valid_dock_app_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

impl Slot for AppearanceMode {
    fn to_value(&self) -> SettingValue {
        SettingValue::Text(self.as_str().to_owned())
    }

    fn from_text(text: &str, _key: &str) -> FlameResult<Self> {
        AppearanceMode::parse(text).ok_or_else(|| FlameError::invalid("bad appearance"))
    }

    fn from_value(value: &SettingValue, key: &str) -> FlameResult<Self> {
        from_text_value(value, key)
    }
}
