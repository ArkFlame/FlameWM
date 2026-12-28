//! Window transitions for open, minimize/restore and maximize/unmaximize.
//!
//! The model changes instantly; this module only remembers what each window looked like on the
//! previous scene build and, when a window's state flips, runs a spring from the old pose to the
//! new one. The render side asks for the current pose of an animating window and draws it there.
//!
//! Nothing here owns a timer. A transition ends at its own settle time and then leaves the
//! registry, so an idle desktop has no running transitions and costs nothing. Motion policy comes
//! from `flamewm_api::motion::motion_scale`, the one place that reads `reducedMotion` and
//! `animationSpeed`; the style per effect comes from the settings snapshot.
//!
//! The registry is a thread-local because the compositor is single-threaded and `State` has no
//! home for it without editing its constructor.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use flamewm_api::motion::motion_scale;
use flamewm_api::settings::{SettingValue, SettingsSnapshot};

use super::spring::{Spring, SpringParams};
use crate::model::{Managed, Mode, Rect, WindowId};

/// Base duration of each effect at the default speed (hundredths 100), in milliseconds.
const MINIMIZE_MS: u64 = 260;
const MAXIMIZE_MS: u64 = 110;
const OPEN_MS: u64 = 160;

/// Scale a window starts from when it opens, about its own centre.
pub(crate) const OPEN_START_SCALE: f64 = 0.6;

/// Spring omega times duration at which a critically damped step is within `REST_EPSILON` of
/// its target. Solves `(1 + W) e^-W <= 0.001`; 9.5 gives `7.9e-4` at `W`, so the spring is at rest
/// when its duration elapses.
const SETTLE_OMEGA_DURATION: f64 = 9.5;
const REST_EPSILON: f64 = 0.001;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    Open,
    Minimize,
    Restore,
    Maximize,
    Unmaximize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Style {
    None,
    Scale,
    Fade,
}

/// The motion policy read from one settings snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Settings {
    /// False under `animationsEnabled=false` or reduced motion: every effect is instant.
    pub enabled: bool,
    /// Hundredths; 100 is the default pace. Larger is faster.
    pub speed: u16,
    pub open: Style,
    pub minimize: Style,
    pub maximize: Style,
}

impl Settings {
    /// No effects until a snapshot says otherwise, so a compositor that has not synced yet draws
    /// every window at its final state.
    pub(crate) const DEFAULT: Self = Self {
        enabled: true,
        speed: 100,
        open: Style::None,
        minimize: Style::None,
        maximize: Style::None,
    };
}

/// Maps `animationsEnabled`, `animationSpeed` (through `motion_scale`) and the per-effect styles.
/// Missing or mistyped keys keep the style off.
#[must_use]
pub(crate) fn settings_from_snapshot(snapshot: &SettingsSnapshot) -> Settings {
    // `motion_scale` is the one motion policy: 0 is reduced motion.
    let scale = motion_scale(snapshot);
    let animations_off = matches!(
        snapshot.values.get("animationsEnabled"),
        Some(SettingValue::Boolean(false))
    );
    let enabled = scale != 0 && !animations_off;
    Settings {
        enabled,
        speed: if scale == 0 { 100 } else { scale },
        open: style_from(
            snapshot,
            "windowOpenAnimationEnabled",
            "windowOpenAnimation",
            &[
                ("none", Style::None),
                ("scale", Style::Scale),
                ("fade", Style::Fade),
            ],
        ),
        // Wayland has no magic-lamp warp: a persisted magic-lamp minimize falls back to fade.
        minimize: style_from(
            snapshot,
            "minimizeAnimationEnabled",
            "minimizeAnimation",
            &[
                ("none", Style::None),
                ("fade", Style::Fade),
                ("magic-lamp", Style::Fade),
            ],
        ),
        // Legacy persisted magic-lamp maximize spelling maps to scale, as on X11.
        maximize: style_from(
            snapshot,
            "maximizeAnimationEnabled",
            "maximizeAnimation",
            &[
                ("none", Style::None),
                ("fade", Style::Fade),
                ("scale", Style::Scale),
                ("magic-lamp", Style::Scale),
            ],
        ),
    }
}

/// Parses one per-effect style. A disabled group, `none`, unknown text, or a style the effect does
/// not offer all give [`Style::None`].
fn style_from(
    snapshot: &SettingsSnapshot,
    enabled_key: &str,
    style_key: &str,
    allowed: &[(&str, Style)],
) -> Style {
    if matches!(
        snapshot.values.get(enabled_key),
        Some(SettingValue::Boolean(false))
    ) {
        return Style::None;
    }
    match snapshot.values.get(style_key) {
        Some(SettingValue::Text(text)) => allowed
            .iter()
            .find(|(name, _)| *name == text.as_str())
            .map_or(Style::None, |(_, style)| *style),
        _ => Style::None,
    }
}

/// Style for `effect`. Only the effect's own group is consulted.
#[must_use]
pub(crate) fn effect_style(settings: Settings, effect: Effect) -> Style {
    match effect {
        Effect::Minimize | Effect::Restore => settings.minimize,
        Effect::Maximize | Effect::Unmaximize => settings.maximize,
        Effect::Open => settings.open,
    }
}

/// How long `effect` takes at `speed` hundredths.
#[must_use]
pub(crate) fn duration(effect: Effect, speed: u16) -> Duration {
    let base_ms = match effect {
        Effect::Minimize | Effect::Restore => MINIMIZE_MS,
        Effect::Maximize | Effect::Unmaximize => MAXIMIZE_MS,
        Effect::Open => OPEN_MS,
    };
    let speed = u64::from(speed.max(1));
    // ms * 1000 (to us) * 100 / speed, kept in integers.
    Duration::from_micros(base_ms * 100_000 / speed)
}

/// Critically damped spring from 0 to 1 that is at rest after `duration`.
#[must_use]
pub(crate) fn progress_spring(duration: Duration) -> Spring {
    let secs = duration.as_secs_f64().max(1e-3);
    let omega = SETTLE_OMEGA_DURATION / secs;
    Spring {
        from: 0.0,
        to: 1.0,
        initial_velocity: 0.0,
        params: SpringParams::new(1.0, omega * omega, REST_EPSILON),
    }
}

/// A window rectangle in floating-point compositor coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Quad {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Quad {
    #[must_use]
    pub(crate) fn from_rect(rect: Rect) -> Self {
        Self {
            x: f64::from(rect.x),
            y: f64::from(rect.y),
            w: f64::from(rect.w),
            h: f64::from(rect.h),
        }
    }

    /// This rectangle shrunk or grown by `factor` about its centre.
    #[must_use]
    pub(crate) fn scaled_about_centre(self, factor: f64) -> Self {
        let w = self.w * factor;
        let h = self.h * factor;
        Self {
            x: self.x + (self.w - w) * 0.5,
            y: self.y + (self.h - h) * 0.5,
            w,
            h,
        }
    }

    fn lerp(self, to: Self, t: f64) -> Self {
        Self {
            x: self.x + (to.x - self.x) * t,
            y: self.y + (to.y - self.y) * t,
            w: self.w + (to.w - self.w) * t,
            h: self.h + (to.h - self.h) * t,
        }
    }

    /// The smallest rectangle that holds both `self` and `other`.
    #[must_use]
    pub(crate) fn hull(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self {
            x,
            y,
            w: (self.x + self.w).max(other.x + other.w) - x,
            h: (self.y + self.h).max(other.y + other.h) - y,
        }
    }
}

/// Where and how opaque a window is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pose {
    pub rect: Quad,
    pub alpha: f64,
}

impl Pose {
    fn full(rect: Quad) -> Self {
        Self { rect, alpha: 1.0 }
    }

    fn hidden(rect: Quad) -> Self {
        Self { rect, alpha: 0.0 }
    }

    #[must_use]
    pub(crate) fn lerp(self, to: Self, t: f64) -> Self {
        Self {
            rect: self.rect.lerp(to.rect, t),
            alpha: self.alpha + (to.alpha - self.alpha) * t,
        }
    }
}

/// The 1x1 point at the bottom centre of `output`, used when a minimize has no icon to aim at.
/// Wayland clients do not publish taskbar icon rectangles, so every minimize lands here.
#[must_use]
pub(crate) fn minimize_target(output: Quad) -> Quad {
    Quad {
        x: output.x + output.w * 0.5,
        y: output.y + output.h - 1.0,
        w: 1.0,
        h: 1.0,
    }
}

/// Start and end poses of one effect. `shown` is the window's final rectangle, `previous` the
/// rectangle it had before a maximize change, `icon` the minimize target.
#[must_use]
pub(crate) fn endpoints(
    effect: Effect,
    style: Style,
    shown: Quad,
    previous: Quad,
    icon: Quad,
) -> (Pose, Pose) {
    match (effect, style) {
        (Effect::Open, Style::Scale) => (
            Pose::full(shown.scaled_about_centre(OPEN_START_SCALE)),
            Pose::full(shown),
        ),
        (Effect::Open, _) => (Pose::hidden(shown), Pose::full(shown)),
        (Effect::Minimize, _) => (Pose::full(shown), Pose::hidden(icon)),
        (Effect::Restore, _) => (Pose::hidden(icon), Pose::full(shown)),
        (Effect::Maximize | Effect::Unmaximize, Style::Scale) => {
            (Pose::full(previous), Pose::full(shown))
        }
        (Effect::Maximize | Effect::Unmaximize, _) => (Pose::hidden(shown), Pose::full(shown)),
    }
}

/// One window's last observed state, compared against the next scene build.
#[derive(Clone, Copy, Debug)]
struct Seen {
    rect: Quad,
    minimized: bool,
    maximized: bool,
}

struct Running {
    id: WindowId,
    effect: Effect,
    start: Instant,
    spring: Spring,
    from: Pose,
    to: Pose,
    pose: Pose,
    /// Hull of both endpoints. Every pose this run shows lies inside it (`lerp` is clamped to
    /// `[0, 1]`), so it is the whole area the run can change.
    reach: Quad,
}

struct Registry {
    settings: Settings,
    seen: Vec<(WindowId, Seen)>,
    running: Vec<Running>,
    pending_open: Vec<WindowId>,
}

thread_local! {
    static REGISTRY: RefCell<Registry> = const {
        RefCell::new(Registry {
            settings: Settings::DEFAULT,
            seen: Vec::new(),
            running: Vec::new(),
            pending_open: Vec::new(),
        })
    };
}

/// Applies one settings snapshot. A disabled policy cancels every transition in flight, so the
/// windows snap to their final state on the next scene build.
pub(crate) fn apply_settings(snapshot: &SettingsSnapshot) {
    let settings = settings_from_snapshot(snapshot);
    REGISTRY.with_borrow_mut(|registry| {
        registry.settings = settings;
        if !settings.enabled {
            registry.running.clear();
            registry.pending_open.clear();
        }
    });
}

/// Marks a newly mapped window so its first scene build starts the open effect. Windows the
/// compositor has not seen before are otherwise only recorded, so startup does not animate.
pub(crate) fn note_opening(id: WindowId) {
    REGISTRY.with_borrow_mut(|registry| {
        if registry.settings.enabled && !registry.pending_open.contains(&id) {
            registry.pending_open.push(id);
        }
    });
}

/// Compares this scene build with the last one, starts any effects, and steps every running
/// transition to `now`. Returns true while a transition is still running, so the caller can ask
/// for the next frame; false means the scene needs no more frames for transitions.
pub(crate) fn advance(managed: &[Managed], now: Instant, output: Quad) -> bool {
    REGISTRY.with_borrow_mut(|registry| registry.advance(managed, now, output))
}

/// The current pose of `id` while one of its transitions runs.
#[must_use]
pub(crate) fn pose_of(id: WindowId) -> Option<Pose> {
    REGISTRY.with_borrow(|registry| {
        registry
            .running
            .iter()
            .find(|running| running.id == id)
            .map(|running| running.pose)
    })
}

/// The area every running transition can change, as one rectangle: the hull of their endpoints. It holds
/// each old and each new pose, so a paint scoped to it covers the frame it draws. `None` when none runs.
#[must_use]
pub(crate) fn envelope() -> Option<Quad> {
    REGISTRY.with_borrow(|registry| {
        registry
            .running
            .iter()
            .map(|running| running.reach)
            .reduce(Quad::hull)
    })
}

/// Windows that are minimized but still animating out. The model hides them, so the render side
/// draws them from here.
#[must_use]
pub(crate) fn minimizing() -> Vec<(WindowId, Pose)> {
    REGISTRY.with_borrow(|registry| {
        registry
            .running
            .iter()
            .filter(|running| running.effect == Effect::Minimize)
            .map(|running| (running.id, running.pose))
            .collect()
    })
}

impl Registry {
    fn advance(&mut self, managed: &[Managed], now: Instant, output: Quad) -> bool {
        let icon = minimize_target(output);
        for window in managed {
            let shown = Quad::from_rect(window.rect);
            let maximized = window.mode == Mode::Maximized;
            let previous = self.seen_entry(window.id);
            self.set_seen(
                window.id,
                Seen {
                    rect: shown,
                    minimized: window.minimized,
                    maximized,
                },
            );
            let Some(previous) = previous else {
                if let Some(index) = self.pending_open.iter().position(|id| *id == window.id) {
                    self.pending_open.swap_remove(index);
                    self.begin(window.id, Effect::Open, shown, shown, icon, now);
                }
                continue;
            };
            let effect = if window.minimized != previous.minimized {
                Some(if window.minimized {
                    Effect::Minimize
                } else {
                    Effect::Restore
                })
            } else if !window.minimized && maximized != previous.maximized {
                Some(if maximized {
                    Effect::Maximize
                } else {
                    Effect::Unmaximize
                })
            } else {
                None
            };
            if let Some(effect) = effect {
                self.begin(window.id, effect, shown, previous.rect, icon, now);
            }
        }

        self.seen
            .retain(|(id, _)| managed.iter().any(|window| window.id == *id));
        self.pending_open
            .retain(|id| managed.iter().any(|window| window.id == *id));
        self.running.retain_mut(|running| {
            let elapsed = now.saturating_duration_since(running.start);
            if running.spring.is_done_at(elapsed) {
                return false;
            }
            let t = running.spring.value_at(elapsed).clamp(0.0, 1.0);
            running.pose = running.from.lerp(running.to, t);
            true
        });
        !self.running.is_empty()
    }

    fn begin(
        &mut self,
        id: WindowId,
        effect: Effect,
        shown: Quad,
        previous: Quad,
        icon: Quad,
        now: Instant,
    ) {
        let style = effect_style(self.settings, effect);
        // A new effect replaces whatever was running for this window, from where it is now.
        let mut from_current = None;
        self.running.retain(|running| {
            if running.id == id {
                from_current = Some(running.pose);
                false
            } else {
                true
            }
        });
        if !self.settings.enabled || style == Style::None {
            return;
        }
        let (start, end) = endpoints(effect, style, shown, previous, icon);
        let from = from_current.unwrap_or(start);
        let length = duration(effect, self.settings.speed);
        let spring = progress_spring(length);
        // The constant behind `progress_spring` must hold: the spring is at rest within one scan
        // step of its duration. Debug builds only, since the scan is not free.
        debug_assert!(spring.settle_time() <= length + Duration::from_millis(5));
        self.running.push(Running {
            id,
            effect,
            start: now,
            spring,
            from,
            to: end,
            pose: from,
            reach: from.rect.hull(end.rect),
        });
    }

    fn seen_entry(&self, id: WindowId) -> Option<Seen> {
        self.seen
            .iter()
            .find(|(seen_id, _)| *seen_id == id)
            .map(|(_, seen)| *seen)
    }

    fn set_seen(&mut self, id: WindowId, seen: Seen) {
        match self.seen.iter_mut().find(|(seen_id, _)| *seen_id == id) {
            Some(entry) => entry.1 = seen,
            None => self.seen.push((id, seen)),
        }
    }
}

#[cfg(test)]
mod hull_tests {
    use super::Quad;

    #[test]
    fn hull_covers_both_rects_and_nothing_more() {
        let a = Quad {
            x: 10.0,
            y: 20.0,
            w: 30.0,
            h: 40.0,
        };
        let b = Quad {
            x: 0.0,
            y: 50.0,
            w: 5.0,
            h: 5.0,
        };
        // Left 0, top 20, right max(40, 5) = 40, bottom max(60, 55) = 60.
        assert_eq!(
            a.hull(b),
            Quad {
                x: 0.0,
                y: 20.0,
                w: 40.0,
                h: 40.0,
            }
        );
        assert_eq!(a.hull(a), a);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::WindowModel;

    fn snapshot(entries: &[(&str, SettingValue)]) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        for (key, value) in entries {
            snapshot.values.insert((*key).to_owned(), value.clone());
        }
        snapshot
    }

    fn text(value: &str) -> SettingValue {
        SettingValue::Text(value.to_owned())
    }

    #[test]
    fn effect_style_selects_the_effects_own_group() {
        let settings = Settings {
            enabled: true,
            speed: 100,
            open: Style::Scale,
            minimize: Style::Fade,
            maximize: Style::None,
        };
        assert_eq!(effect_style(settings, Effect::Open), Style::Scale);
        assert_eq!(effect_style(settings, Effect::Minimize), Style::Fade);
        assert_eq!(effect_style(settings, Effect::Restore), Style::Fade);
        assert_eq!(effect_style(settings, Effect::Maximize), Style::None);
        assert_eq!(effect_style(settings, Effect::Unmaximize), Style::None);
    }

    #[test]
    fn reduced_motion_and_animations_off_disable_every_effect() {
        let reduced = snapshot(&[("reducedMotion", SettingValue::Boolean(true))]);
        assert!(!settings_from_snapshot(&reduced).enabled);
        let off = snapshot(&[("animationsEnabled", SettingValue::Boolean(false))]);
        assert!(!settings_from_snapshot(&off).enabled);
    }

    #[test]
    fn magic_lamp_minimize_falls_back_to_fade() {
        let snap = snapshot(&[
            ("minimizeAnimationEnabled", SettingValue::Boolean(true)),
            ("minimizeAnimation", text("magic-lamp")),
        ]);
        assert_eq!(settings_from_snapshot(&snap).minimize, Style::Fade);
    }

    #[test]
    fn disabled_group_and_unknown_text_stay_off() {
        let snap = snapshot(&[
            ("windowOpenAnimationEnabled", SettingValue::Boolean(false)),
            ("windowOpenAnimation", text("scale")),
            ("maximizeAnimation", text("bounce")),
        ]);
        let settings = settings_from_snapshot(&snap);
        assert_eq!(settings.open, Style::None);
        assert_eq!(settings.maximize, Style::None);
    }

    #[test]
    fn duration_follows_speed_hundredths() {
        assert_eq!(duration(Effect::Open, 100), Duration::from_millis(160));
        assert_eq!(duration(Effect::Open, 50), Duration::from_millis(320));
        assert_eq!(duration(Effect::Maximize, 200), Duration::from_millis(55));
    }

    #[test]
    fn spring_is_at_rest_at_its_duration_but_not_at_half() {
        let d = duration(Effect::Open, 100);
        let spring = progress_spring(d);
        assert!(spring.is_done_at(d));
        assert!(!spring.is_done_at(d / 2));
    }

    #[test]
    fn spring_never_overshoots_under_critical_damping() {
        let spring = progress_spring(Duration::from_millis(260));
        let mut last = 0.0_f64;
        for step in 0..=260 {
            let value = spring.value_at(Duration::from_millis(step));
            assert!(value >= last - 1e-9, "not monotonic at {step} ms");
            assert!(value <= 1.0 + 1e-9, "overshoot at {step} ms");
            last = value;
        }
    }

    #[test]
    fn open_scale_starts_at_sixty_percent_about_the_centre() {
        let shown = Quad {
            x: 100.0,
            y: 50.0,
            w: 500.0,
            h: 400.0,
        };
        let (from, to) = endpoints(Effect::Open, Style::Scale, shown, shown, shown);
        assert!((from.rect.w - 300.0).abs() < 1e-9);
        assert!((from.rect.h - 240.0).abs() < 1e-9);
        assert!((from.rect.x - 200.0).abs() < 1e-9);
        assert!((from.rect.y - 130.0).abs() < 1e-9);
        assert_eq!(to.rect, shown);
        assert!((to.alpha - 1.0).abs() < 1e-9);
    }

    #[test]
    fn minimize_aims_at_the_output_bottom_centre_and_fades() {
        let output = Quad {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        let icon = minimize_target(output);
        assert_eq!((icon.x, icon.y, icon.w, icon.h), (960.0, 1079.0, 1.0, 1.0));
        let shown = Quad {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        };
        let (from, to) = endpoints(Effect::Minimize, Style::Fade, shown, shown, icon);
        assert!((from.alpha - 1.0).abs() < 1e-9);
        assert!(to.alpha.abs() < 1e-9);
        assert_eq!(to.rect, icon);
    }

    #[test]
    fn first_sight_records_without_animating_and_pending_open_starts() {
        let mut registry = Registry {
            settings: Settings {
                enabled: true,
                speed: 100,
                open: Style::Fade,
                minimize: Style::None,
                maximize: Style::None,
            },
            seen: Vec::new(),
            running: Vec::new(),
            pending_open: Vec::new(),
        };
        let output = Quad {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        let now = Instant::now();
        let window = test_window(7, Mode::Normal, false);
        assert!(!registry.advance(std::slice::from_ref(&window), now, output));

        let fresh = test_window(8, Mode::Normal, false);
        registry.pending_open.push(8);
        assert!(registry.advance(&[window.clone(), fresh], now, output));
        assert!(registry.running.iter().any(|running| running.id == 8));
        assert!(!registry.running.iter().any(|running| running.id == 7));
    }

    #[test]
    fn minimize_is_detected_and_finishes_after_its_duration() {
        let mut registry = Registry {
            settings: Settings {
                enabled: true,
                speed: 100,
                open: Style::None,
                minimize: Style::Fade,
                maximize: Style::None,
            },
            seen: Vec::new(),
            running: Vec::new(),
            pending_open: Vec::new(),
        };
        let output = Quad {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        let t0 = Instant::now();
        registry.advance(&[test_window(3, Mode::Normal, false)], t0, output);
        let minimized = registry.advance(&[test_window(3, Mode::Normal, true)], t0, output);
        assert!(minimized);
        let later = t0 + Duration::from_secs(1);
        assert!(!registry.advance(&[test_window(3, Mode::Normal, true)], later, output));
    }

    #[test]
    fn disabled_settings_start_nothing() {
        let mut registry = Registry {
            settings: Settings {
                enabled: false,
                speed: 100,
                open: Style::Fade,
                minimize: Style::Fade,
                maximize: Style::Scale,
            },
            seen: Vec::new(),
            running: Vec::new(),
            pending_open: Vec::new(),
        };
        let output = Quad {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        let t0 = Instant::now();
        registry.advance(&[test_window(5, Mode::Normal, false)], t0, output);
        assert!(!registry.advance(&[test_window(5, Mode::Maximized, false)], t0, output));
    }

    /// A real `Managed` record from the model, with the state under test set on it.
    fn test_window(id: WindowId, mode: Mode, minimized: bool) -> Managed {
        let mut model = WindowModel::new(1);
        model.add(id, Rect::new(10, 20, 300, 200), 0);
        let mut window = model.managed()[0].clone();
        window.mode = mode;
        window.minimized = minimized;
        window
    }
}
