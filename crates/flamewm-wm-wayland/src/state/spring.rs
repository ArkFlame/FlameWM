//! Damped-spring motion for compositor animations (window moves, workspace slides, fades).
//!
//! Upstream reference: `.vendor/cosmic-epoch/cosmic-comp/src/backend/render/animations/spring.rs`
//! (`Spring::value_at`, `Spring::duration`, `SpringParams::new`). That file is itself a port of
//! libadwaita's closed-form spring. This module re-derives the same closed form from the ODE
//! `m x'' + c x' + k x = 0` with `beta = c / 2m` and `omega0 = sqrt(k / m)`; no upstream code is
//! copied. The settle time is found by a bounded numeric scan instead of Newton iteration, which
//! is simpler to reason about and runs once per animation start, not per frame.
//!
//! Dependency-free and GPU-free so the math is testable on any host. Nothing calls it yet; the
//! wiring hunk is in `docs/fusion/hunks/spring-motion.md`.

use std::time::Duration;

/// Upper bound on any settle-time search. A spring that never comes to rest within epsilon
/// (zero stiffness, zero epsilon) reports this value instead of looping.
pub const SETTLE_SEARCH_CAP: Duration = Duration::from_secs(60);

/// Step of the settle-time scan. 1/240 s keeps the answer within one display frame at 240 Hz.
const SCAN_STEP_SECS: f64 = 1.0 / 240.0;

/// Spring constants with unit mass. Build them with [`SpringParams::new`] from a damping ratio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringParams {
    /// Damping coefficient `c` (already multiplied by the critical value).
    pub damping: f64,
    /// Mass `m`. Always 1.0 when built with [`SpringParams::new`].
    pub mass: f64,
    /// Stiffness `k`, in 1/s^2 with unit mass.
    pub stiffness: f64,
    /// Rest threshold: the spring is "done" once `|x - to| <= epsilon`.
    pub epsilon: f64,
}

impl SpringParams {
    /// `damping_ratio` is zeta: 1.0 is critically damped (no overshoot), below 1.0 overshoots,
    /// above 1.0 creeps. Negative inputs are clamped to zero.
    pub fn new(damping_ratio: f64, stiffness: f64, epsilon: f64) -> Self {
        let damping_ratio = damping_ratio.max(0.0);
        let stiffness = stiffness.max(0.0);
        let epsilon = epsilon.max(0.0);
        let mass = 1.0;
        let critical = 2.0 * (mass * stiffness).sqrt();
        Self {
            damping: damping_ratio * critical,
            mass,
            stiffness,
            epsilon,
        }
    }
}

/// One spring transition from `from` to `to`, starting with `initial_velocity` (units per second).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    pub from: f64,
    pub to: f64,
    pub initial_velocity: f64,
    pub params: SpringParams,
}

impl Spring {
    /// Position at `t` seconds after the transition started.
    pub fn position_at_secs(&self, t: f64) -> f64 {
        let beta = self.params.damping / (2.0 * self.params.mass);
        let omega0 = (self.params.stiffness / self.params.mass).sqrt();
        self.position_at_with(t, beta, omega0)
    }

    /// [`Self::position_at_secs`] with the two constants already derived: a settle-time scan calls
    /// it thousands of times, so the square roots are computed once instead of per sample.
    fn position_at_with(&self, t: f64, beta: f64, omega0: f64) -> f64 {
        let x0 = self.from - self.to;
        let v0 = self.initial_velocity;
        let envelope = (-beta * t).exp();

        // Equal roots: the tolerance matches the f32 epsilon used by the upstream reference so a
        // ratio of exactly 1.0 never falls into the oscillating branch on rounding noise.
        if (beta - omega0).abs() <= f64::from(f32::EPSILON) {
            self.to + envelope * (x0 + (beta * x0 + v0) * t)
        } else if beta < omega0 {
            let omega_d = (omega0 * omega0 - beta * beta).sqrt();
            self.to
                + envelope
                    * (x0 * (omega_d * t).cos()
                        + ((beta * x0 + v0) / omega_d) * (omega_d * t).sin())
        } else {
            let omega_h = (beta * beta - omega0 * omega0).sqrt();
            self.to
                + envelope
                    * (x0 * (omega_h * t).cosh()
                        + ((beta * x0 + v0) / omega_h) * (omega_h * t).sinh())
        }
    }

    /// Position at a [`Duration`] after the start.
    pub fn value_at(&self, t: Duration) -> f64 {
        self.position_at_secs(t.as_secs_f64())
    }

    /// True once the spring has stayed within `epsilon` of `to` at time `t`.
    pub fn is_done_at(&self, t: Duration) -> bool {
        (self.value_at(t) - self.to).abs() <= self.params.epsilon
    }

    /// Earliest time after which the spring stays within `epsilon` of `to`.
    ///
    /// Scans forward in [`SCAN_STEP_SECS`] steps and records the last sample that is still
    /// outside the rest band, then adds one step. Returns [`SETTLE_SEARCH_CAP`] when the spring
    /// is still outside the band at the cap (for example zero stiffness).
    pub fn settle_time(&self) -> Duration {
        let mut last_outside: Option<f64> = None;
        let steps = (SETTLE_SEARCH_CAP.as_secs_f64() / SCAN_STEP_SECS).ceil() as u64;
        // Loop-invariant constants of the closed form: derived once for the whole scan.
        let beta = self.params.damping / (2.0 * self.params.mass);
        let omega0 = (self.params.stiffness / self.params.mass).sqrt();
        for i in 0..=steps {
            let t = i as f64 * SCAN_STEP_SECS;
            if (self.position_at_with(t, beta, omega0) - self.to).abs() > self.params.epsilon {
                last_outside = Some(t);
            }
        }
        match last_outside {
            None => Duration::ZERO,
            Some(t) if t + SCAN_STEP_SECS >= SETTLE_SEARCH_CAP.as_secs_f64() => SETTLE_SEARCH_CAP,
            Some(t) => Duration::from_secs_f64(t + SCAN_STEP_SECS),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spring(ratio: f64, from: f64, to: f64, v0: f64) -> Spring {
        Spring {
            from,
            to,
            initial_velocity: v0,
            params: SpringParams::new(ratio, 400.0, 0.001),
        }
    }

    #[test]
    fn starts_at_from_with_initial_velocity() {
        for ratio in [0.5, 1.0, 2.0] {
            let s = spring(ratio, 10.0, 100.0, 0.0);
            assert!(
                (s.position_at_secs(0.0) - 10.0).abs() < 1e-9,
                "ratio {ratio}"
            );
            let h = 1e-6;
            let v = (s.position_at_secs(h) - s.position_at_secs(0.0)) / h;
            assert!(v.abs() < 1.0, "zero start velocity, ratio {ratio}: {v}");
        }
        let moving = spring(1.0, 0.0, 1.0, 2.0);
        let h = 1e-6;
        let v = (moving.position_at_secs(h) - moving.position_at_secs(0.0)) / h;
        assert!((v - 2.0).abs() < 1e-3, "initial velocity honoured: {v}");
    }

    #[test]
    fn critically_damped_never_overshoots() {
        let s = spring(1.0, 0.0, 100.0, 0.0);
        let max = (0..2000)
            .map(|i| s.position_at_secs(f64::from(i) / 1000.0))
            .fold(f64::MIN, f64::max);
        assert!(max <= 100.0 + 1e-6, "critical overshoot {max}");
    }

    #[test]
    fn underdamped_overshoots_target() {
        let s = spring(0.3, 0.0, 100.0, 0.0);
        let max = (0..2000)
            .map(|i| s.position_at_secs(f64::from(i) / 1000.0))
            .fold(f64::MIN, f64::max);
        assert!(max > 100.0, "underdamped should overshoot, max {max}");
    }

    #[test]
    fn overdamped_is_monotonic_and_converges() {
        let s = spring(2.0, 0.0, 100.0, 0.0);
        let mut prev = f64::MIN;
        for i in 0..5000 {
            let x = s.position_at_secs(f64::from(i) / 1000.0);
            assert!(x >= prev - 1e-9, "non-monotonic at step {i}");
            assert!(x <= 100.0 + 1e-6);
            prev = x;
        }
        assert!((s.position_at_secs(5.0) - 100.0).abs() < 0.01);
    }

    #[test]
    fn settle_time_is_tight_and_finite() {
        for ratio in [0.3, 0.7, 1.0, 1.5] {
            let s = spring(ratio, 0.0, 100.0, 0.0);
            let settle = s.settle_time();
            assert!(
                settle > Duration::ZERO && settle < SETTLE_SEARCH_CAP,
                "ratio {ratio}"
            );
            assert!(
                s.is_done_at(settle + Duration::from_millis(5)),
                "ratio {ratio}"
            );
        }
    }

    #[test]
    fn settle_is_zero_when_already_at_rest() {
        let s = spring(1.0, 50.0, 50.0, 0.0);
        assert_eq!(s.settle_time(), Duration::ZERO);
    }

    #[test]
    fn zero_stiffness_hits_the_cap_instead_of_looping() {
        let s = Spring {
            from: 0.0,
            to: 100.0,
            initial_velocity: 0.0,
            params: SpringParams::new(1.0, 0.0, 0.001),
        };
        assert_eq!(s.settle_time(), SETTLE_SEARCH_CAP);
    }

    #[test]
    fn negative_inputs_are_clamped() {
        let p = SpringParams::new(-1.0, -5.0, -0.1);
        assert_eq!(p.damping, 0.0);
        assert_eq!(p.stiffness, 0.0);
        assert_eq!(p.epsilon, 0.0);
    }
}
