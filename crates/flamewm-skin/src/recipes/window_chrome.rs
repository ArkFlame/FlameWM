use crate::icons::IconRole;
use crate::palette::{PANEL, Rgb};
use crate::typography::{TextStyle, Typography};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowControlRole {
    Minimize,
    Maximize,
    Restore,
    Close,
}

impl WindowControlRole {
    /// Breeze asset role for this control (`assets/web/breeze/window-*.svg`).
    #[must_use]
    pub const fn icon_role(self) -> IconRole {
        match self {
            Self::Minimize => IconRole::Minimize,
            Self::Maximize => IconRole::Maximize,
            Self::Restore => IconRole::Restore,
            Self::Close => IconRole::Close,
        }
    }
}

/// Renderer-neutral pixel rectangle (no native types).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl SceneRect {
    #[must_use]
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Pure window chrome scene: bounds, title, style, icon/controls, pointer and state flags.
/// No rendering, no native calls, no WM policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowChromeScene {
    pub bounds: SceneRect,
    pub title: String,
    pub title_style: TextStyle,
    pub app_icon: Option<IconRole>,
    pub control_roles: [WindowControlRole; 3],
    pub hover: Option<WindowControlRole>,
    pub pressed: Option<WindowControlRole>,
    pub active: bool,
    pub maximized: bool,
    pub fullscreen: bool,
}

impl WindowChromeScene {
    #[must_use]
    pub fn new(bounds: SceneRect, title: impl Into<String>) -> Self {
        Self {
            bounds,
            title: title.into(),
            title_style: Typography::RWR_0_0_9.title,
            app_icon: None,
            control_roles: WINDOW_CHROME.controls,
            hover: None,
            pressed: None,
            active: true,
            maximized: false,
            fullscreen: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowChromeRecipe {
    pub metrics: crate::metrics::WindowChromeMetrics,
    pub controls: [WindowControlRole; 3],
    pub titlebar_background: Rgb,
    pub border: Rgb,
    pub close_hover: Rgb,
}

/// CSS `.window`, `.titlebar`, `.title-side`, `.window-controls`, and title-button rules.
pub const WINDOW_CHROME: WindowChromeRecipe = WindowChromeRecipe {
    metrics: crate::DEFAULT.chrome,
    controls: [
        WindowControlRole::Minimize,
        WindowControlRole::Maximize,
        WindowControlRole::Close,
    ],
    titlebar_background: PANEL,
    // Shared rim `#ffffff7f` (CSS `--rim`, 50%) composited over PANEL, so Wayland matches the X11 rim.
    border: Rgb(0x008c_8d8e),
    close_hover: Rgb(0x00e8_1123),
};

/// Vertical padding inside the titlebar reserved above/below the icon slot.
pub const ICON_SLOT_PAD_Y: u16 = 4;
/// Minimum icon slot edge when the titlebar is short.
pub const ICON_SLOT_MIN: u16 = 8;
/// Left padding before the icon slot.
pub const ICON_PAD_LEFT: i32 = 13;
/// Padding between the occupied edges and the centered title.
pub const TITLE_PAD: i32 = 6;

/// Button geometry for one titlebar control, left-to-right index 0..=2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlGeometry {
    pub role: WindowControlRole,
    pub bounds: SceneRect,
}

/// Total width occupied by the three titlebar controls.
#[must_use]
pub const fn controls_width() -> i32 {
    WINDOW_CHROME.metrics.button_width as i32 * 3
}

/// Square icon slot edge, vertically centered: `min(icon, titlebar - pad)`, floored at min.
#[must_use]
pub const fn icon_slot_edge() -> u16 {
    let metrics = crate::DEFAULT.chrome;
    let room = metrics.titlebar.saturating_sub(ICON_SLOT_PAD_Y);
    let edge = if room < metrics.icon {
        room
    } else {
        metrics.icon
    };
    if edge < ICON_SLOT_MIN {
        ICON_SLOT_MIN
    } else {
        edge
    }
}

/// X offsets of the control buttons from the right frame edge (index 0 = leftmost).
#[must_use]
pub fn control_button_geometries(titlebar: SceneRect) -> [ControlGeometry; 3] {
    let width = i32::from(WINDOW_CHROME.metrics.button_width);
    let height = i32::from(WINDOW_CHROME.metrics.titlebar);
    let roles = WINDOW_CHROME.controls;
    [0, 1, 2].map(|index: usize| {
        let from_right = 2 - index as i32;
        let x = titlebar
            .x
            .saturating_add(titlebar.width)
            .saturating_sub(width.saturating_mul(from_right + 1));
        ControlGeometry {
            role: roles[index],
            bounds: SceneRect::new(x, titlebar.y, width, height),
        }
    })
}

/// Available title text width after respecting the left icon and right control strip.
/// Both native backends must shorten the title *before* computing its centered origin;
/// `center_title_x` alone cannot prevent overlap when the title exceeds this space.
#[must_use]
pub fn title_available_width(left_occupied: i32, right_occupied: i32, padding: i32) -> i32 {
    right_occupied
        .saturating_sub(left_occupied)
        .saturating_sub(padding.saturating_mul(2))
        .max(0)
}

/// A backend supplies its font's measured/estimated advance for each character. Keep the
/// ellipsis inside the available width so it never paints across close/maximize controls.
#[must_use]
pub fn elide_title(
    title: &str,
    available_width: i32,
    mut advance: impl FnMut(char) -> i32,
) -> String {
    let capacity = available_width.max(0);
    let mut result = String::new();
    let mut width = 0_i32;
    for ch in title.chars().take(256) {
        let next = advance(ch).max(0);
        if width.saturating_add(next) > capacity {
            let dots = 3_i32.saturating_mul(advance('.').max(0));
            if dots > capacity {
                return result;
            }
            while !result.is_empty() && width.saturating_add(dots) > capacity {
                if let Some(removed) = result.pop() {
                    width = width.saturating_sub(advance(removed).max(0));
                }
            }
            if dots <= capacity && width.saturating_add(dots) <= capacity {
                result.push_str("...");
            }
            return result;
        }
        result.push(ch);
        width = width.saturating_add(next);
    }
    result
}

/// Elides a window title to `available_width`, measured with the backend's glyph advances (never a character count).
/// A path title (`/a/b/c — App`, `~/a/b — App`) keeps its ` — App` suffix whole and loses leading parts first, shown as
/// `…/last/parts`; a path cut below one part is cut by character from its end. Any other title, or one whose suffix
/// alone does not fit, takes [`elide_title`]'s end elision. The result never measures wider than `available_width`.
#[must_use]
pub fn elide_title_path(
    title: &str,
    available_width: i32,
    advance: impl FnMut(char) -> i32,
) -> String {
    elide_title_path_with(title, available_width, "…", advance)
}

/// [`elide_title_path`] with the marker supplied by the caller. A backend whose glyph table has no U+2026
/// (the bitmap fallback draws an unknown character as a box) passes `"..."`, and the marker is measured with
/// the same advances as the rest of the title.
#[must_use]
pub fn elide_title_path_with(
    title: &str,
    available_width: i32,
    ellipsis: &str,
    mut advance: impl FnMut(char) -> i32,
) -> String {
    let capacity = available_width.max(0);
    if text_width(title, &mut advance) <= capacity {
        return title.to_owned();
    }
    let is_path = title.starts_with('/') || title.starts_with("~/");
    let (path, suffix) = match title.rfind(" — ") {
        Some(at) => title.split_at(at),
        None => (title, ""),
    };
    let suffix_width = text_width(suffix, &mut advance);
    let ellipsis_width = text_width(ellipsis, &mut advance);
    let budget = capacity.saturating_sub(suffix_width);
    if !is_path || suffix_width > capacity || ellipsis_width > budget {
        return elide_title(title, available_width, advance);
    }
    // Whole leading parts first: the longest `/tail` whose marked form fits the budget.
    for (at, _) in path.match_indices('/') {
        let tail = &path[at..];
        if ellipsis_width + text_width(tail, &mut advance) <= budget {
            return format!("{ellipsis}{tail}{suffix}");
        }
    }
    // Not even the last part fits: keep as many trailing characters as the budget allows.
    let mut kept = 0_i32;
    let mut start = path.len();
    for (at, ch) in path.char_indices().rev() {
        let next = advance(ch).max(0);
        if ellipsis_width + kept + next > budget {
            break;
        }
        kept += next;
        start = at;
    }
    format!("{ellipsis}{}{suffix}", &path[start..])
}

/// Measured width of `text`, one backend advance per character.
fn text_width(text: &str, advance: &mut impl FnMut(char) -> i32) -> i32 {
    text.chars()
        .map(|ch| advance(ch).max(0))
        .fold(0_i32, i32::saturating_add)
}

/// Center-title formula: `desired = (bar_w - title_w) / 2` clamped into
/// `[left_occupied + pad, right_occupied - pad - title_w]` with sorted bounds.
#[must_use]
pub fn center_title_x(
    titlebar_width: i32,
    title_text_width: i32,
    left_occupied: i32,
    right_occupied: i32,
    padding: i32,
) -> i32 {
    let desired = titlebar_width.saturating_sub(title_text_width) / 2;
    let minimum = left_occupied.saturating_add(padding);
    let maximum = right_occupied
        .saturating_sub(padding)
        .saturating_sub(title_text_width);
    desired.clamp(minimum.min(maximum), maximum.max(minimum))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn center_formula_matches_flame_contract() {
        // desired=(400-90)/2=155 inside free region.
        assert_eq!(center_title_x(400, 90, 22, 304, TITLE_PAD), 155);
        // Desired below minimum but free region inverted: sorted clamp keeps desired (20).
        assert_eq!(center_title_x(400, 360, 22, 304, TITLE_PAD), 20);
        // Title wider than the free region: sorted clamp keeps desired (10).
        assert_eq!(center_title_x(200, 180, 22, 104, TITLE_PAD), 10);
    }

    #[test]
    fn long_title_cannot_intrude_into_control_strip() {
        let available = title_available_width(22, 304, TITLE_PAD);
        assert_eq!(available, 270);
        let text = elide_title(&"A".repeat(100), available, |_| 7);
        assert!(text.ends_with("..."));
        assert!((text.chars().count() as i32) * 7 <= available);
        let x = center_title_x(400, text.chars().count() as i32 * 7, 22, 304, TITLE_PAD);
        assert!(x >= 22 + TITLE_PAD);
        assert!(x + (text.chars().count() as i32 * 7) <= 304 - TITLE_PAD);
        assert_eq!(elide_title("Example", 0, |_| 7), "");
        assert_eq!(elide_title("Example", 14, |_| 7), "Ex");
    }

    #[test]
    fn control_geometry_tiles_titlebar_right_edge() {
        let titlebar = SceneRect::new(100, 20, 400, 31);
        let geometries = control_button_geometries(titlebar);
        assert_eq!(
            geometries.map(|geometry| geometry.role),
            WINDOW_CHROME.controls
        );
        let width = i32::from(WINDOW_CHROME.metrics.button_width);
        assert_eq!(geometries[2].bounds.x + width, titlebar.x + titlebar.width);
        assert_eq!(geometries[1].bounds.x + width, geometries[2].bounds.x);
        assert_eq!(geometries[0].bounds.x + width, geometries[1].bounds.x);
    }

    #[test]
    fn control_slots_are_38_by_31_and_flush_to_titlebar_right_edge() {
        let geometries = control_button_geometries(SceneRect::new(0, 0, 400, 31));
        for geometry in &geometries {
            assert_eq!(geometry.bounds.width, 38);
            assert_eq!(geometry.bounds.height, 31);
        }
        assert_eq!(geometries[2].bounds.x + geometries[2].bounds.width, 400);
    }

    // Six device units per character; the suffix ` — FlameWM Explorer` is 19 characters (114 units).
    const PATH: &str = "/data/person/Documents/projects/notes — FlameWM Explorer";

    #[test]
    fn path_title_that_fits_is_unchanged() {
        assert_eq!(
            elide_title_path("/srv — FlameWM Explorer", 400, |_| 6),
            "/srv — FlameWM Explorer"
        );
    }

    #[test]
    fn path_title_keeps_its_last_parts_and_the_app_name() {
        // Budget for the path is 210 - 114 = 96 units: `…` (6) + `/projects/notes` (90) fits exactly.
        assert_eq!(
            elide_title_path(PATH, 210, |_| 6),
            "…/projects/notes — FlameWM Explorer"
        );
    }

    #[test]
    fn narrower_bar_drops_more_leading_parts() {
        // One unit less: `/projects/notes` no longer fits, so only `/notes` is kept.
        assert_eq!(
            elide_title_path(PATH, 209, |_| 6),
            "…/notes — FlameWM Explorer"
        );
    }

    #[test]
    fn wider_bar_keeps_more_leading_parts() {
        // `/Documents/projects/notes` is 25 characters (150 units); with `…` that is 156 <= 114 + 156.
        assert_eq!(
            elide_title_path(PATH, 270, |_| 6),
            "…/Documents/projects/notes — FlameWM Explorer"
        );
    }

    #[test]
    fn measured_widths_not_character_counts_decide_the_cut() {
        // `i` and `l` measure 2 units, the rest 6. The suffix is 17 * 6 + 2 * 2 = 106 units, so 130 - 106 = 24
        // leaves 24 - `…` (6) = 18 units: `tes` (6 + 6 + 6). A fixed 6-unit count would keep only `s`.
        let advance = |ch: char| if ch == 'i' || ch == 'l' { 2 } else { 6 };
        let elided = elide_title_path("/a/lilili/notes — FlameWM Explorer", 130, advance);
        assert_eq!(elided, "…tes — FlameWM Explorer");
        assert!(text_width(&elided, &mut { advance }) <= 130, "{elided}");
    }

    #[test]
    fn elision_never_measures_wider_than_the_bar() {
        let advance = |ch: char| if ch == 'i' || ch == 'l' { 2 } else { 6 };
        for available in 0..=320 {
            for title in [
                PATH,
                "/a/lilili/notes — FlameWM Explorer",
                "~/Documents/x",
                "plain title",
            ] {
                let elided = elide_title_path(title, available, advance);
                assert!(
                    text_width(&elided, &mut { advance }) <= available,
                    "{available}: {elided}"
                );
            }
        }
    }

    #[test]
    fn suffix_too_wide_falls_back_to_end_elision() {
        assert_eq!(
            elide_title_path(PATH, 60, |_| 6),
            elide_title(PATH, 60, |_| 6)
        );
    }

    #[test]
    fn ascii_marker_is_measured_when_the_backend_has_no_ellipsis_glyph() {
        // Budget 210 - 114 = 96; `...` is 18 units, so `/projects/notes` (90) no longer fits beside it.
        assert_eq!(
            elide_title_path_with(PATH, 210, "...", |_| 6),
            ".../notes — FlameWM Explorer"
        );
    }

    #[test]
    fn non_path_title_keeps_end_elision() {
        let title = "A very long application window title";
        assert_eq!(
            elide_title_path(title, 120, |_| 6),
            elide_title(title, 120, |_| 6)
        );
    }
}
