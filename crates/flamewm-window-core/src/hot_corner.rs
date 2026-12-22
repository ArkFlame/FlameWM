//! Screen-corner dwell detection for `hotCorner.*`, shared by both WM backends. Pure state: the
//! caller feeds the pointer's corner and a monotonic millisecond clock, and arms one one-shot timer
//! for [`Dwell::Pending`]'s deadline. There is no polling; leaving the corner cancels the dwell.

use flamewm_api::Rect;
use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_platform::settings::HotCornerAction;

/// Pointer must rest in a corner this long before the corner action fires.
pub const DWELL_MS: u64 = 150;

/// A pointer within this many pixels of an output corner counts as being in that corner.
pub const CORNER_PX: i32 = 2;

/// Corner containing the point, if it is within [`CORNER_PX`] of two edges of `output`.
#[must_use]
pub fn corner_at(x: i32, y: i32, output: Rect) -> Option<Corner> {
    let right = output.right();
    let bottom = output.bottom();
    if x < output.x || x >= right || y < output.y || y >= bottom {
        return None;
    }
    let left = x < output.x + CORNER_PX;
    let right_edge = x >= right - CORNER_PX;
    let top = y < output.y + CORNER_PX;
    let bottom_edge = y >= bottom - CORNER_PX;
    match (left, right_edge, top, bottom_edge) {
        (true, _, true, _) => Some(Corner::TopLeft),
        (_, true, true, _) => Some(Corner::TopRight),
        (true, _, _, true) => Some(Corner::BottomLeft),
        (_, true, _, true) => Some(Corner::BottomRight),
        _ => None,
    }
}

/// `hotCorner.*` wire values in top-left, top-right, bottom-left, bottom-right order. Unknown or
/// missing values mean `none`, so a hand-edited file cannot arm a corner by accident.
#[must_use]
pub fn hot_corners_from_snapshot(snapshot: &SettingsSnapshot) -> [HotCornerAction; 4] {
    const KEYS: [&str; 4] = [
        "hotCorner.topLeft",
        "hotCorner.topRight",
        "hotCorner.bottomLeft",
        "hotCorner.bottomRight",
    ];
    KEYS.map(|key| match snapshot.values.get(key) {
        Some(SettingValue::Text(value)) => {
            HotCornerAction::parse(value).unwrap_or(HotCornerAction::None)
        }
        _ => HotCornerAction::None,
    })
}

/// Index of `corner` in the `hotCorner.*` array from [`hot_corners_from_snapshot`].
#[must_use]
pub const fn corner_index(corner: Corner) -> usize {
    match corner {
        Corner::TopLeft => 0,
        Corner::TopRight => 1,
        Corner::BottomLeft => 2,
        Corner::BottomRight => 3,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dwell {
    /// Pointer is outside every corner, or the current corner already fired.
    Idle,
    /// Pointer entered `corner`; it must still be there at `deadline_ms`.
    Pending { corner: Corner, deadline_ms: u64 },
    /// Dwell completed; fires once per entry into the corner.
    Fire(Corner),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CornerDwell {
    /// Corner the pointer is in, with its entry time, until it leaves.
    current: Option<(Corner, u64)>,
    /// True once the current entry has fired, so resting there does not re-fire.
    fired: bool,
}

impl CornerDwell {
    /// Reports the pointer state at `now_ms`. `corner` is `None` when the pointer is not in any
    /// corner. Call again when the armed deadline passes (with the same corner) to collect the fire.
    pub fn update(&mut self, corner: Option<Corner>, now_ms: u64) -> Dwell {
        match (corner, self.current) {
            (None, _) => {
                *self = Self::default();
                Dwell::Idle
            }
            (Some(corner), Some((entered, since))) if entered == corner => {
                if self.fired {
                    Dwell::Idle
                } else if now_ms.saturating_sub(since) >= DWELL_MS {
                    self.fired = true;
                    Dwell::Fire(corner)
                } else {
                    Dwell::Pending {
                        corner,
                        deadline_ms: since.saturating_add(DWELL_MS),
                    }
                }
            }
            (Some(corner), _) => {
                self.current = Some((corner, now_ms));
                self.fired = false;
                Dwell::Pending {
                    corner,
                    deadline_ms: now_ms.saturating_add(DWELL_MS),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fires_only_after_full_dwell() {
        let mut dwell = CornerDwell::default();
        assert_eq!(
            dwell.update(Some(Corner::TopLeft), 1000),
            Dwell::Pending {
                corner: Corner::TopLeft,
                deadline_ms: 1000 + DWELL_MS,
            }
        );
        // Early wake-up before the debounce elapsed does not fire.
        assert!(matches!(
            dwell.update(Some(Corner::TopLeft), 1000 + DWELL_MS - 1),
            Dwell::Pending { .. }
        ));
        assert_eq!(
            dwell.update(Some(Corner::TopLeft), 1000 + DWELL_MS),
            Dwell::Fire(Corner::TopLeft)
        );
    }

    #[test]
    fn leaving_before_deadline_cancels_dwell() {
        let mut dwell = CornerDwell::default();
        dwell.update(Some(Corner::BottomRight), 0);
        assert_eq!(dwell.update(None, 50), Dwell::Idle);
        // Returning restarts the full 150 ms; the old entry time is not reused.
        assert!(matches!(
            dwell.update(Some(Corner::BottomRight), 100),
            Dwell::Pending {
                deadline_ms: 250,
                ..
            }
        ));
        assert_eq!(
            dwell.update(Some(Corner::BottomRight), 249),
            Dwell::Pending {
                corner: Corner::BottomRight,
                deadline_ms: 250,
            }
        );
    }

    #[test]
    fn fires_once_per_entry() {
        let mut dwell = CornerDwell::default();
        dwell.update(Some(Corner::TopRight), 0);
        assert_eq!(
            dwell.update(Some(Corner::TopRight), DWELL_MS),
            Dwell::Fire(Corner::TopRight)
        );
        assert_eq!(
            dwell.update(Some(Corner::TopRight), DWELL_MS + 1000),
            Dwell::Idle
        );
        dwell.update(None, DWELL_MS + 1001);
        assert!(matches!(
            dwell.update(Some(Corner::TopRight), DWELL_MS + 1002),
            Dwell::Pending { .. }
        ));
    }

    #[test]
    fn moving_between_corners_restarts_dwell() {
        let mut dwell = CornerDwell::default();
        dwell.update(Some(Corner::TopLeft), 0);
        assert_eq!(
            dwell.update(Some(Corner::BottomLeft), 120),
            Dwell::Pending {
                corner: Corner::BottomLeft,
                deadline_ms: 120 + DWELL_MS,
            }
        );
        assert_eq!(
            dwell.update(Some(Corner::BottomLeft), 120 + DWELL_MS),
            Dwell::Fire(Corner::BottomLeft)
        );
    }

    fn output() -> Rect {
        Rect::new(0, 0, 1000, 800)
    }

    #[test]
    fn corner_zones_are_the_outer_pixels_of_each_corner() {
        assert_eq!(corner_at(0, 0, output()), Some(Corner::TopLeft));
        assert_eq!(corner_at(999, 0, output()), Some(Corner::TopRight));
        assert_eq!(corner_at(0, 799, output()), Some(Corner::BottomLeft));
        assert_eq!(corner_at(999, 799, output()), Some(Corner::BottomRight));
        assert_eq!(
            corner_at(CORNER_PX - 1, CORNER_PX - 1, output()),
            Some(Corner::TopLeft)
        );
        assert_eq!(corner_at(CORNER_PX, 0, output()), None);
        assert_eq!(corner_at(500, 0, output()), None);
        assert_eq!(corner_at(0, 400, output()), None);
    }

    #[test]
    fn points_outside_the_output_are_not_corners() {
        assert_eq!(corner_at(-1, 0, output()), None);
        assert_eq!(corner_at(1000, 0, output()), None);
        assert_eq!(corner_at(0, 800, output()), None);
    }

    #[test]
    fn corner_at_follows_an_offset_output() {
        let second = Rect::new(1000, 100, 800, 600);
        assert_eq!(corner_at(1000, 100, second), Some(Corner::TopLeft));
        assert_eq!(corner_at(1799, 699, second), Some(Corner::BottomRight));
        assert_eq!(corner_at(999, 100, second), None);
    }

    #[test]
    fn unknown_or_missing_corner_values_mean_none() {
        let mut values = std::collections::BTreeMap::new();
        values.insert(
            "hotCorner.topLeft".to_owned(),
            SettingValue::Text("lock".to_owned()),
        );
        values.insert(
            "hotCorner.topRight".to_owned(),
            SettingValue::Text("bogus".to_owned()),
        );
        values.insert("hotCorner.bottomLeft".to_owned(), SettingValue::Integer(1));
        let snapshot = SettingsSnapshot {
            revision: 1,
            values,
        };
        assert_eq!(
            hot_corners_from_snapshot(&snapshot),
            [
                HotCornerAction::Lock,
                HotCornerAction::None,
                HotCornerAction::None,
                HotCornerAction::None,
            ]
        );
    }
}
