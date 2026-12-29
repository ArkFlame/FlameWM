//! Settings enums and small value types.

use super::*;

/// Generates `as_str` (wire text) and `parse` (wire text to variant) from one variant table.
macro_rules! wire_enum {
    ($ty:ident { $($variant:ident => $wire:literal),+ $(,)? }) => {
        impl $ty {
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)+
                }
            }

            #[must_use]
            pub fn parse(value: &str) -> Option<Self> {
                match value {
                    $($wire => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

/// Clock notation on the lock screen (`lockClockFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockClockFormat {
    TwentyFour,
    Twelve,
}

wire_enum!(LockClockFormat { TwentyFour => "24h", Twelve => "12h" });

/// Fullscreen fit of a client that keeps its own mode size (`fullscreenScaling`). One owner: the
/// API crate, so the compositor, the settings app and this validator read the same enum.
pub use flamewm_api::settings::FullscreenScaling;

/// Resource scheduling profile; Balanced permits weights only by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameModeProfile {
    Off,
    Balanced,
    Aggressive,
    Custom,
}

wire_enum!(GameModeProfile {
    Off => "off",
    Balanced => "balanced",
    Aggressive => "aggressive",
    Custom => "custom",
});

/// Application identifiers excluded from resource scheduling.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GameModeExclusions(pub Vec<String>);

/// The Aggressive profile's per-class CPU weights: fullscreen and foreground work gets the
/// largest share and background work the smallest. These values are a chosen table, not
/// a fixed spec; Balanced stays the built-in table.
const AGGRESSIVE_CLASS_WEIGHTS: flamewm_api::resource_policy::ClassWeights =
    flamewm_api::resource_policy::ClassWeights {
        fullscreen: 10_000,
        foreground: 1_000,
        visible: 200,
        background: 1,
    };

/// Resource scheduler preferences; a quota is effective only after explicit opt-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceSchedulerPrefs {
    pub adaptive_priority: bool,
    pub fullscreen_gamemode: bool,
    pub profile: GameModeProfile,
    pub exclusions: GameModeExclusions,
    pub fullscreen_weight: u16,
    pub foreground_weight: u16,
    pub visible_weight: u16,
    pub background_weight: u16,
    pub background_quota_percent: Option<u8>,
}

impl ResourceSchedulerPrefs {
    /// Runner preferences derived from these settings. The runner is only started when adaptive
    /// priority is on, so `enabled` mirrors that gate; quota control needs an explicit opt-in.
    #[must_use]
    pub fn runner_prefs(&self) -> flamewm_api::resource_worker::Prefs {
        let class_weights = match self.profile {
            GameModeProfile::Off => None,
            GameModeProfile::Balanced => Some(flamewm_api::resource_policy::ClassWeights::BALANCED),
            GameModeProfile::Aggressive => Some(AGGRESSIVE_CLASS_WEIGHTS),
            GameModeProfile::Custom => Some(flamewm_api::resource_policy::ClassWeights {
                fullscreen: self.fullscreen_weight,
                foreground: self.foreground_weight,
                visible: self.visible_weight,
                background: self.background_weight,
            }),
        };
        flamewm_api::resource_worker::Prefs {
            enabled: self.adaptive_priority,
            quota_opt_in: self.background_quota_percent.is_some(),
            class_weights,
            // Read only when quota opt-in is set; the sampler clamps it to 1..=100.
            quota_percent: self.background_quota_percent.unwrap_or(0),
        }
    }
}

/// What the screensaver does while the session is locked (`screensaverMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreensaverMode {
    Ribbons,
    /// Turn the displays off.
    Off,
}

impl ScreensaverMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ribbons => "ribbons",
            Self::Off => "off",
        }
    }

    /// `none` is how older releases spelled `off`; a stored file must keep loading.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ribbons" => Some(Self::Ribbons),
            "off" | "none" => Some(Self::Off),
            _ => None,
        }
    }
}

/// Night Light timing (`nightShiftMode`). `Manual` uses `nightShiftStart`..`nightShiftEnd`;
/// `Sunset` follows local sunset to sunrise at the weather location (`flamewm_api::blue_light_sun`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NightShiftMode {
    #[default]
    Manual,
    Sunset,
}

wire_enum!(NightShiftMode { Manual => "manual", Sunset => "sunset" });

/// Taskbar layout (`taskbarStyle`). `Floating` insets the bar and rounds its corners.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarStyle {
    Classic,
    Floating,
}

wire_enum!(TaskbarStyle { Classic => "classic", Floating => "floating" });

/// What a middle-click on a task button does (`taskbarMiddleClickAction`). The default is
/// `NewInstance`, as in KDE Plasma's task manager. `None` does nothing; `Close` closes the task's
/// window; `ToggleMinimized` minimises a shown window and restores a minimised one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MiddleClickAction {
    None,
    Close,
    #[default]
    NewInstance,
    ToggleMinimized,
}

wire_enum!(MiddleClickAction {
    None => "none",
    Close => "close",
    NewInstance => "newInstance",
    ToggleMinimized => "toggleMinimized",
});

/// Taskbar surface fill (`taskbar.fill`). Independent of the layout `taskbarStyle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarFill {
    Solid,
    Gradient,
}

wire_enum!(TaskbarFill { Solid => "solid", Gradient => "gradient" });

/// Edge a gradient taskbar fades from (`taskbar.gradientEdge`). `Auto` follows the taskbar edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarGradientEdge {
    Auto,
    Top,
    Bottom,
    Left,
    Right,
}

wire_enum!(TaskbarGradientEdge { Auto => "auto", Top => "top", Bottom => "bottom", Left => "left", Right => "right" });

/// Dock placement (`dock.position`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockPosition {
    Bottom,
    Left,
    Right,
    Top,
}

wire_enum!(DockPosition { Bottom => "bottom", Left => "left", Right => "right", Top => "top" });

/// Motion of the launch icon beside the pointer (`launchFeedbackAnimation`). `None` is static.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchFeedbackAnimation {
    None,
    Bounce,
    Fade,
}

wire_enum!(LaunchFeedbackAnimation { None => "none", Bounce => "bounce", Fade => "fade" });

/// Dock corner shape (`dock.cornerStyle`). `Squared` draws the dock pill with zero radius.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockCornerStyle {
    Rounded,
    Squared,
}

wire_enum!(DockCornerStyle { Rounded => "rounded", Squared => "squared" });

/// Maximum pinned dock apps (`dock.pinned`).
pub const DOCK_PINNED_MAX: usize = 32;

/// Action run when the pointer rests in a screen corner (`hotCorner.*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotCornerAction {
    None,
    /// Present Windows overview. Wayland only: the X11 window manager accepts `overview` and does
    /// nothing with it, so an X11 session behaves as `none` for this value.
    Overview,
    ShowDesktop,
    Lock,
}

wire_enum!(HotCornerAction {
    None => "none",
    Overview => "overview",
    ShowDesktop => "show-desktop",
    Lock => "lock",
});

/// Clock notation on the taskbar (`taskbarClockFormat`). Same `24h`/`12h` wire values as the lock
/// screen, so both keys share one type.
pub type ClockFormat = LockClockFormat;

/// Image source for the desktop wallpaper (`wallpaperMode`) and the lock background
/// (`lockBackgroundMode`). `default` is the bundled image, `solid` the plain colour, and `custom`
/// the saved image path. Switching modes never erases the saved path or colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundMode {
    Default,
    Solid,
    Custom,
}

wire_enum!(BackgroundMode { Default => "default", Solid => "solid", Custom => "custom" });

/// Desktop wallpaper placement (`wallpaperFit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperFit {
    Fill,
    Fit,
    Stretch,
    Center,
    Tile,
}

wire_enum!(WallpaperFit {
    Fill => "fill",
    Fit => "fit",
    Stretch => "stretch",
    Center => "center",
    Tile => "tile",
});

/// Translucent surface policy for the taskbar or Start menu.
///
/// `blur_percent` (0..=100) maps to a blur radius of `blur_percent / 100 * 40` px at 1x (Tahoe blur range 30-40 px). Blur is
/// only applied when `opacity_percent < 100`; at 100% the radius is always 0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Backdrop {
    pub opacity_percent: u8,
    pub blur_percent: u8,
    pub radius_px: f32,
}

/// Typed view of the `screensaver*` keys. Ribbon width is in pixels at 1280x720.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreensaverSettings {
    pub mode: ScreensaverMode,
    pub after_lock: Duration,
    pub num_ribbons: u8,
    pub ribbon_width_px: f32,
    pub span_monitors: bool,
    pub display_off_minutes: u16,
}

/// Animation style shared by every element that animates. Consumers reuse one implementation per
/// variant; `None` means no animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimationStyle {
    None,
    Slide,
    Fade,
    MagicLamp,
    Scale,
}

impl AnimationStyle {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Slide => "slide",
            Self::Fade => "fade",
            Self::MagicLamp => "magic-lamp",
            Self::Scale => "scale",
        }
    }

    /// Parses one stable key's wire value. `slide-up` is the legacy spelling of `slide`.
    pub(super) fn parse_for(key: &str, text: &str) -> Option<Self> {
        let style = match text {
            "none" => Self::None,
            "slide" | "slide-up" => Self::Slide,
            "fade" => Self::Fade,
            "magic-lamp" => Self::MagicLamp,
            "scale" => Self::Scale,
            _ => return None,
        };
        let allowed: &[Self] = match key {
            "startAnimation" => &[Self::None, Self::Slide, Self::Fade, Self::MagicLamp],
            "minimizeAnimation" => &[Self::None, Self::Fade, Self::MagicLamp],
            "maximizeAnimation" => &[Self::None, Self::Fade, Self::Scale],
            "windowOpenAnimation" => &[Self::None, Self::Scale, Self::Fade],
            "windowCloseAnimation" => &[Self::None, Self::Fade],
            _ => return None,
        };
        // Old releases erroneously serialized the maximize Scale effect as
        // "magic-lamp". Keep persisted profiles working, but normalize them to Scale.
        if key == "maximizeAnimation" && text == "magic-lamp" {
            return Some(Self::Scale);
        }
        allowed.contains(&style).then_some(style)
    }
}
