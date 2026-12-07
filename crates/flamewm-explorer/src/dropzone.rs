//! Pure drop-target logic for internal drags in the Explorer: the hit boxes of sidebar places and
//! breadcrumbs, and the spring-loaded folder state machine (Dolphin-style: a folder under the
//! pointer for `SPRING_OPEN_DELAY` opens by itself). No UI, filesystem or thread access here; the
//! app supplies the boxes, the clock and the timer.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long the pointer must rest on a folder during a drag before that folder opens.
pub const SPRING_OPEN_DELAY: Duration = Duration::from_millis(700);

/// A drop target outside the file list: its layout box `(x, y, width, height)` in window
/// coordinates and the folder it stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct DropZone {
    pub rect: (f32, f32, f32, f32),
    pub path: PathBuf,
}

/// Folder of the first zone under `(x, y)`; zones are listed in paint order. Empty boxes never match.
#[must_use]
pub fn zone_at(zones: &[DropZone], x: f32, y: f32) -> Option<&Path> {
    zones
        .iter()
        .find(|zone| {
            let (left, top, width, height) = zone.rect;
            width > 0.0
                && height > 0.0
                && x >= left
                && x < left + width
                && y >= top
                && y < top + height
        })
        .map(|zone| zone.path.as_path())
}

/// Spring-loaded folder state. The app arms one timer per `hover` that returns a generation and
/// calls `due` when that timer fires; a timer from an older generation can never open anything.
#[derive(Debug, Default)]
pub struct SpringLoad {
    target: Option<PathBuf>,
    generation: u64,
    armed_at: Option<Instant>,
    fired: bool,
}

impl SpringLoad {
    /// The pointer is now over `target` (`None` when over nothing droppable). Returns the generation
    /// of a new timer to arm. Motion over the same target returns `None` and keeps the running timer,
    /// so a pointer that wiggles inside a folder does not restart its delay. Any change restarts it.
    pub fn hover(&mut self, target: Option<&Path>, now: Instant) -> Option<u64> {
        if self.target.as_deref() == target {
            return None;
        }
        self.generation += 1;
        self.target = target.map(Path::to_path_buf);
        self.armed_at = Some(now);
        self.fired = false;
        self.target.as_ref().map(|_| self.generation)
    }

    /// The timer for `generation` fired at `now`. Returns the folder to open, at most once per hover,
    /// and only when the timer is current, the pointer is still over the folder and the delay elapsed.
    pub fn due(&mut self, generation: u64, now: Instant) -> Option<PathBuf> {
        if generation != self.generation || self.fired {
            return None;
        }
        let armed = self.armed_at?;
        if now.saturating_duration_since(armed) < SPRING_OPEN_DELAY {
            return None;
        }
        let target = self.target.clone()?;
        self.fired = true;
        Some(target)
    }

    /// The drag ended or left every target: any timer still in flight becomes stale.
    pub fn reset(&mut self) {
        self.hover(None, Instant::now());
    }

    /// The folder currently under the pointer, if any.
    #[must_use]
    pub fn target(&self) -> Option<&Path> {
        self.target.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(base: Instant, millis: u64) -> Instant {
        base + Duration::from_millis(millis)
    }

    #[test]
    fn entering_a_folder_arms_one_timer_and_motion_inside_it_does_not_restart() {
        let t0 = Instant::now();
        let mut spring = SpringLoad::default();
        let generation = spring.hover(Some(Path::new("/a")), t0).expect("enter arms");
        assert_eq!(spring.hover(Some(Path::new("/a")), at(t0, 300)), None);
        assert_eq!(spring.hover(Some(Path::new("/a")), at(t0, 650)), None);
        assert_eq!(
            spring.due(generation, at(t0, 700)),
            Some(PathBuf::from("/a"))
        );
    }

    #[test]
    fn leaving_before_the_delay_cancels_the_timer() {
        let t0 = Instant::now();
        let mut spring = SpringLoad::default();
        let generation = spring.hover(Some(Path::new("/a")), t0).unwrap();
        assert_eq!(spring.hover(None, at(t0, 300)), None);
        assert_eq!(
            spring.due(generation, at(t0, 700)),
            None,
            "left early: nothing opens"
        );
        assert_eq!(spring.target(), None);
    }

    #[test]
    fn stale_timer_from_an_earlier_target_never_opens_anything() {
        let t0 = Instant::now();
        let mut spring = SpringLoad::default();
        let first = spring.hover(Some(Path::new("/a")), t0).unwrap();
        let second = spring.hover(Some(Path::new("/b")), at(t0, 100)).unwrap();
        assert_ne!(first, second);
        assert_eq!(spring.due(first, at(t0, 800)), None);
        assert_eq!(spring.due(second, at(t0, 800)), Some(PathBuf::from("/b")));
    }

    #[test]
    fn restart_after_leaving_waits_the_full_delay_again() {
        let t0 = Instant::now();
        let mut spring = SpringLoad::default();
        let _ = spring.hover(Some(Path::new("/a")), t0);
        let _ = spring.hover(None, at(t0, 100));
        let again = spring.hover(Some(Path::new("/a")), at(t0, 200)).unwrap();
        assert_eq!(
            spring.due(again, at(t0, 800)),
            None,
            "only 600 ms since re-entry"
        );
        assert_eq!(spring.due(again, at(t0, 900)), Some(PathBuf::from("/a")));
    }

    #[test]
    fn fires_once_per_hover() {
        let t0 = Instant::now();
        let mut spring = SpringLoad::default();
        let generation = spring.hover(Some(Path::new("/a")), t0).unwrap();
        assert!(spring.due(generation, at(t0, 700)).is_some());
        assert_eq!(spring.due(generation, at(t0, 1500)), None);
        assert_eq!(
            spring.hover(Some(Path::new("/a")), at(t0, 1600)),
            None,
            "still the same folder"
        );
    }

    #[test]
    fn no_fire_before_the_delay_elapses() {
        let t0 = Instant::now();
        let mut spring = SpringLoad::default();
        let generation = spring.hover(Some(Path::new("/a")), t0).unwrap();
        assert_eq!(spring.due(generation, at(t0, 699)), None);
        assert!(spring.due(generation, at(t0, 700)).is_some());
    }

    #[test]
    fn reset_makes_pending_timers_stale() {
        let t0 = Instant::now();
        let mut spring = SpringLoad::default();
        let generation = spring.hover(Some(Path::new("/a")), t0).unwrap();
        spring.reset();
        assert_eq!(spring.due(generation, at(t0, 800)), None);
    }

    #[test]
    fn zone_hit_test_uses_half_open_boxes_and_skips_empty_ones() {
        let zones = vec![
            DropZone {
                rect: (0.0, 0.0, 0.0, 10.0),
                path: PathBuf::from("/empty"),
            },
            DropZone {
                rect: (10.0, 20.0, 50.0, 30.0),
                path: PathBuf::from("/drive"),
            },
            DropZone {
                rect: (10.0, 20.0, 50.0, 30.0),
                path: PathBuf::from("/shadowed"),
            },
        ];
        assert_eq!(zone_at(&zones, 10.0, 20.0), Some(Path::new("/drive")));
        assert_eq!(zone_at(&zones, 59.9, 49.9), Some(Path::new("/drive")));
        assert_eq!(zone_at(&zones, 60.0, 30.0), None, "right edge is exclusive");
        assert_eq!(
            zone_at(&zones, 30.0, 50.0),
            None,
            "bottom edge is exclusive"
        );
        assert_eq!(zone_at(&zones, 0.0, 10.0), None);
    }
}
