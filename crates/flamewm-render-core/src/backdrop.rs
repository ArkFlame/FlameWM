//! Window-level pseudo-transparency description.
//!
//! Pure data so every backend can name a backdrop without pulling in a renderer. The X11
//! renderer re-exports this type at its historical path; a Wayland renderer consumes the same
//! fields.

use std::path::{Path, PathBuf};

use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_image_core::wallpaper::{self, DEFAULT_WALLPAPER_PATH, WallpaperFit};

/// Flat colour of the desktop layer when `wallpaperColor` does not parse (the settings default).
const DEFAULT_SOLID: [u8; 3] = [0x23, 0x26, 0x29];

/// What the desktop layer is made of, as the desktop draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopSource {
    Solid([u8; 3]),
    Image { path: PathBuf, fit: WallpaperFit },
}

/// The desktop layer named by `wallpaperMode`, `wallpaper`, `wallpaperColor` and `wallpaperFit`:
/// the rule the desktop wallpaper owner applies (`flamewm-desktop` `source_for_settings`). Every
/// consumer that blends over the desktop resolves through here, so it blurs what is on screen.
///
/// `solid` is the flat colour. `custom` with a path is that file. Any other mode, and `custom`
/// with an empty or blank path, is the bundled default under `packaged_root`, so a saved path that
/// `default` mode ignores is never read. A non-blank path is used as stored, without trimming, as
/// the desktop reads it. The desktop also treats a blank path as the default
/// (`is_default_wallpaper`).
#[must_use]
pub fn desktop_source(settings: &SettingsSnapshot, packaged_root: &Path) -> DesktopSource {
    let text = |key: &str| match settings.values.get(key) {
        Some(SettingValue::Text(value)) => value.as_str(),
        _ => "",
    };
    match text("wallpaperMode") {
        "solid" => DesktopSource::Solid(
            flamewm_api::color::parse_hex_rgb(text("wallpaperColor"))
                .map_or(DEFAULT_SOLID, |(r, g, b)| [r, g, b]),
        ),
        mode => DesktopSource::Image {
            path: if mode == "custom" && !text("wallpaper").trim().is_empty() {
                PathBuf::from(text("wallpaper"))
            } else {
                packaged_root.join(DEFAULT_WALLPAPER_PATH)
            },
            fit: wallpaper::parse(text("wallpaperFit")),
        },
    }
}

/// Window-level pseudo-transparency for a Normal window (for example the explorer): the
/// wallpaper under the whole window, blurred per `blur_percent`, is laid under the window's
/// translucent fills. Wallpaper pixels come from the shared wallpaper owner, never a root read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowBackdrop {
    /// The desktop layer the window blends over, resolved by [`desktop_source`].
    pub wallpaper: DesktopSource,
    /// Surface opacity percent. 100 is opaque and installs no backdrop.
    pub opacity_percent: u8,
    /// Blur percent applied to the snapshot (`blur_radius_px` policy).
    pub blur_percent: u8,
}

impl WindowBackdrop {
    /// Whether translucent fills need a backdrop at all.
    #[must_use]
    pub fn is_translucent(&self) -> bool {
        self.opacity_percent < 100
    }
}

/// Outgoing file-drag request: written by the UI, taken by the event loop after the event
/// that requested it. `Some(paths)` starts a file drag with absolute `paths`. Shared so a
/// document is not tied to one event source.
pub type FileDragSlot = std::rc::Rc<std::cell::RefCell<Option<Vec<std::path::PathBuf>>>>;

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(values: &[(&str, &str)]) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        for (key, value) in values {
            snapshot
                .values
                .insert((*key).to_owned(), SettingValue::Text((*value).to_owned()));
        }
        snapshot
    }

    #[test]
    fn solid_mode_uses_the_wallpaper_colour_or_the_default() {
        let root = Path::new("/usr/share/flamewm");
        assert_eq!(
            desktop_source(
                &settings(&[("wallpaperMode", "solid"), ("wallpaperColor", "#102030")]),
                root
            ),
            DesktopSource::Solid([0x10, 0x20, 0x30])
        );
        assert_eq!(
            desktop_source(&settings(&[("wallpaperMode", "solid")]), root),
            DesktopSource::Solid(DEFAULT_SOLID)
        );
    }

    #[test]
    fn bare_hex_is_not_a_desktop_colour() {
        let root = Path::new("/usr/share/flamewm");
        assert_eq!(
            desktop_source(
                &settings(&[("wallpaperMode", "solid"), ("wallpaperColor", "102030")]),
                root
            ),
            DesktopSource::Solid(DEFAULT_SOLID)
        );
    }

    #[test]
    fn only_custom_mode_reads_the_saved_path() {
        let root = Path::new("/usr/share/flamewm");
        let custom = settings(&[
            ("wallpaperMode", "custom"),
            ("wallpaper", "/tmp/w.png"),
            ("wallpaperFit", "tile"),
        ]);
        assert_eq!(
            desktop_source(&custom, root),
            DesktopSource::Image {
                path: PathBuf::from("/tmp/w.png"),
                fit: WallpaperFit::Tile,
            }
        );
        let default = settings(&[("wallpaperMode", "default"), ("wallpaper", "/tmp/w.png")]);
        assert_eq!(
            desktop_source(&default, root),
            DesktopSource::Image {
                path: root.join(DEFAULT_WALLPAPER_PATH),
                fit: WallpaperFit::Fill,
            }
        );
    }

    #[test]
    fn custom_mode_without_a_path_is_the_packaged_default() {
        let root = Path::new("/usr/share/flamewm");
        assert_eq!(
            desktop_source(&settings(&[("wallpaperMode", "custom")]), root),
            DesktopSource::Image {
                path: root.join(DEFAULT_WALLPAPER_PATH),
                fit: WallpaperFit::Fill,
            }
        );
    }

    #[test]
    fn custom_mode_with_a_blank_path_is_the_packaged_default() {
        let root = Path::new("/usr/share/flamewm");
        let blank = settings(&[("wallpaperMode", "custom"), ("wallpaper", "  ")]);
        assert_eq!(
            desktop_source(&blank, root),
            DesktopSource::Image {
                path: root.join(DEFAULT_WALLPAPER_PATH),
                fit: WallpaperFit::Fill,
            }
        );
    }

    #[test]
    fn only_translucent_opacity_needs_a_backdrop() {
        let mut spec = WindowBackdrop {
            wallpaper: DesktopSource::Solid(DEFAULT_SOLID),
            opacity_percent: 100,
            blur_percent: 40,
        };
        assert!(!spec.is_translucent());
        spec.opacity_percent = 99;
        assert!(spec.is_translucent());
    }
}
