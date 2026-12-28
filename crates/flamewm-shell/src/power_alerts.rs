//! Battery alerts for the shell: mains plug and unplug transitions, and low or critical charge
//! while discharging.
//!
//! The tracker is a pure function of successive `PowerSnapshot`s, so both sessions raise the same
//! alerts from the snapshot each backend publishes. Delivery is one `notify-send` call per alert,
//! the same route the shell uses for its other notices.

use flamewm_api::system::{PowerSnapshot, PowerState, ServiceAvailability};

/// A discharging battery at or below this charge raises a low alert.
pub const LOW_PERCENT: u8 = 15;
/// A discharging battery at or below this charge raises a critical alert.
pub const CRITICAL_PERCENT: u8 = 5;

/// Charge severity while on battery. Ordered so that an escalation compares greater than the
/// level already alerted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChargeLevel {
    #[default]
    Normal,
    Low,
    Critical,
}

/// Severity of a charge reading: at or below [`CRITICAL_PERCENT`] is critical, at or below
/// [`LOW_PERCENT`] is low, otherwise normal.
#[must_use]
pub const fn charge_level(percent: u8) -> ChargeLevel {
    if percent <= CRITICAL_PERCENT {
        ChargeLevel::Critical
    } else if percent <= LOW_PERCENT {
        ChargeLevel::Low
    } else {
        ChargeLevel::Normal
    }
}

/// One user-facing battery event. `percent` is the charge when the event was observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAlert {
    /// Mains power returned after a discharge.
    PluggedIn { percent: u8 },
    /// Mains power was removed.
    OnBattery { percent: u8 },
    /// The charge fell to the low threshold while on battery.
    Low { percent: u8 },
    /// The charge fell to the critical threshold while on battery.
    Critical { percent: u8 },
}

/// Remembers the last battery state and the highest charge level already alerted in the current
/// discharge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PowerAlertTracker {
    /// `None` until a battery state is known. The first reading sets the baseline and raises no
    /// transition alert, so a session that starts on battery does not announce the unplug.
    on_battery: Option<bool>,
    /// Highest charge level alerted during the current discharge. Reset when mains power returns.
    alerted: ChargeLevel,
}

impl PowerAlertTracker {
    /// Feeds one reading and returns the alerts it raises, in order. An unavailable or absent
    /// battery and the `Unknown` state leave the tracker unchanged. A repeated reading raises
    /// nothing new.
    pub fn observe(&mut self, power: &PowerSnapshot) -> Vec<PowerAlert> {
        let mut alerts = Vec::new();
        if power.available != ServiceAvailability::Available || !power.present {
            return alerts;
        }
        let on_battery = match power.state {
            PowerState::Charging | PowerState::Full => false,
            PowerState::Discharging | PowerState::Empty => true,
            PowerState::Unknown => return alerts,
        };
        let percent = power.percent;
        if self
            .on_battery
            .is_some_and(|previous| previous != on_battery)
        {
            alerts.push(if on_battery {
                PowerAlert::OnBattery { percent }
            } else {
                PowerAlert::PluggedIn { percent }
            });
        }
        self.on_battery = Some(on_battery);
        if !on_battery {
            self.alerted = ChargeLevel::Normal;
            return alerts;
        }
        let level = charge_level(percent);
        // `alerted` starts at `Normal`, so a `Normal` reading never passes this check.
        if level > self.alerted {
            self.alerted = level;
            alerts.push(match level {
                ChargeLevel::Critical => PowerAlert::Critical { percent },
                ChargeLevel::Low | ChargeLevel::Normal => PowerAlert::Low { percent },
            });
        }
        alerts
    }
}

/// Notification text and urgency for one alert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub summary: &'static str,
    pub body: String,
    pub critical: bool,
}

#[must_use]
pub fn notice(alert: PowerAlert) -> Notice {
    match alert {
        PowerAlert::PluggedIn { percent } => Notice {
            summary: "Power adapter connected",
            body: format!("Battery at {percent}%."),
            critical: false,
        },
        PowerAlert::OnBattery { percent } => Notice {
            summary: "Running on battery",
            body: format!("{percent}% remaining."),
            critical: false,
        },
        PowerAlert::Low { percent } => Notice {
            summary: "Battery low",
            body: format!("{percent}% remaining. Connect the power adapter soon."),
            critical: false,
        },
        PowerAlert::Critical { percent } => Notice {
            summary: "Battery critically low",
            body: format!("{percent}% remaining. Connect the power adapter now or save your work."),
            critical: true,
        },
    }
}

/// Sends one alert as a desktop notification. A spawn failure reaches the diagnostic log only.
pub fn deliver(alert: PowerAlert) {
    let text = notice(alert);
    let urgency = if text.critical {
        "--urgency=critical"
    } else {
        "--urgency=normal"
    };
    let mut command = std::process::Command::new("notify-send");
    command
        .arg("--app-name=FlameWM")
        .arg(urgency)
        .arg("--")
        .arg(text.summary)
        .arg(&text.body)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Err(error) =
        flamewm_integrations_linux::realtime::spawn_user_program_reaped(&mut command)
    {
        flamewm_api::diag_eprintln!("flamewm-shell: power notification unavailable: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(state: PowerState, percent: u8) -> PowerSnapshot {
        PowerSnapshot {
            available: ServiceAvailability::Available,
            present: true,
            percent,
            state,
            ..Default::default()
        }
    }

    #[test]
    fn first_reading_on_battery_sets_baseline_without_alert() {
        let mut tracker = PowerAlertTracker::default();
        assert!(tracker
            .observe(&reading(PowerState::Discharging, 60))
            .is_empty());
        assert!(tracker
            .observe(&reading(PowerState::Discharging, 59))
            .is_empty());
    }

    #[test]
    fn unplug_and_replug_raise_transition_alerts_once() {
        let mut tracker = PowerAlertTracker::default();
        assert!(tracker
            .observe(&reading(PowerState::Charging, 80))
            .is_empty());
        assert_eq!(
            tracker.observe(&reading(PowerState::Discharging, 79)),
            vec![PowerAlert::OnBattery { percent: 79 }]
        );
        assert!(tracker
            .observe(&reading(PowerState::Discharging, 79))
            .is_empty());
        assert_eq!(
            tracker.observe(&reading(PowerState::Charging, 79)),
            vec![PowerAlert::PluggedIn { percent: 79 }]
        );
    }

    #[test]
    fn full_counts_as_mains_power() {
        let mut tracker = PowerAlertTracker::default();
        assert!(tracker
            .observe(&reading(PowerState::Charging, 99))
            .is_empty());
        assert!(tracker.observe(&reading(PowerState::Full, 100)).is_empty());
    }

    #[test]
    fn empty_counts_as_battery_and_raises_critical_too() {
        let mut tracker = PowerAlertTracker::default();
        assert!(tracker
            .observe(&reading(PowerState::Charging, 10))
            .is_empty());
        assert_eq!(
            tracker.observe(&reading(PowerState::Empty, 0)),
            vec![
                PowerAlert::OnBattery { percent: 0 },
                PowerAlert::Critical { percent: 0 },
            ]
        );
    }

    #[test]
    fn low_then_critical_alert_once_each_per_discharge() {
        let mut tracker = PowerAlertTracker::default();
        assert!(tracker
            .observe(&reading(PowerState::Charging, 50))
            .is_empty());
        assert_eq!(
            tracker.observe(&reading(PowerState::Discharging, 15)),
            vec![
                PowerAlert::OnBattery { percent: 15 },
                PowerAlert::Low { percent: 15 },
            ]
        );
        assert!(tracker
            .observe(&reading(PowerState::Discharging, 14))
            .is_empty());
        assert!(tracker
            .observe(&reading(PowerState::Discharging, 12))
            .is_empty());
        assert_eq!(
            tracker.observe(&reading(PowerState::Discharging, 5)),
            vec![PowerAlert::Critical { percent: 5 }]
        );
        assert!(tracker
            .observe(&reading(PowerState::Discharging, 4))
            .is_empty());
    }

    #[test]
    fn starting_below_low_raises_only_the_highest_level() {
        let mut tracker = PowerAlertTracker::default();
        assert_eq!(
            tracker.observe(&reading(PowerState::Discharging, 3)),
            vec![PowerAlert::Critical { percent: 3 }]
        );
    }

    #[test]
    fn mains_return_rearms_the_low_alert() {
        let mut tracker = PowerAlertTracker::default();
        assert!(tracker
            .observe(&reading(PowerState::Charging, 50))
            .is_empty());
        assert_eq!(
            tracker.observe(&reading(PowerState::Discharging, 14)),
            vec![
                PowerAlert::OnBattery { percent: 14 },
                PowerAlert::Low { percent: 14 },
            ]
        );
        assert_eq!(
            tracker.observe(&reading(PowerState::Charging, 14)),
            vec![PowerAlert::PluggedIn { percent: 14 }]
        );
        assert_eq!(
            tracker.observe(&reading(PowerState::Discharging, 14)),
            vec![
                PowerAlert::OnBattery { percent: 14 },
                PowerAlert::Low { percent: 14 },
            ]
        );
    }

    #[test]
    fn unknown_unavailable_and_absent_readings_leave_state_unchanged() {
        let mut tracker = PowerAlertTracker::default();
        assert!(tracker
            .observe(&reading(PowerState::Charging, 50))
            .is_empty());
        assert!(tracker
            .observe(&reading(PowerState::Unknown, 10))
            .is_empty());
        let unavailable = PowerSnapshot {
            available: ServiceAvailability::Unavailable,
            ..reading(PowerState::Discharging, 3)
        };
        assert!(tracker.observe(&unavailable).is_empty());
        let absent = PowerSnapshot {
            present: false,
            ..reading(PowerState::Discharging, 3)
        };
        assert!(tracker.observe(&absent).is_empty());
        assert_eq!(
            tracker.observe(&reading(PowerState::Discharging, 49)),
            vec![PowerAlert::OnBattery { percent: 49 }]
        );
    }

    #[test]
    fn charge_level_boundaries() {
        assert_eq!(charge_level(100), ChargeLevel::Normal);
        assert_eq!(charge_level(16), ChargeLevel::Normal);
        assert_eq!(charge_level(15), ChargeLevel::Low);
        assert_eq!(charge_level(6), ChargeLevel::Low);
        assert_eq!(charge_level(5), ChargeLevel::Critical);
        assert_eq!(charge_level(0), ChargeLevel::Critical);
    }

    #[test]
    fn only_critical_notice_is_urgent_and_carries_the_percent() {
        let critical = notice(PowerAlert::Critical { percent: 5 });
        assert!(critical.critical);
        assert!(critical.body.starts_with("5%"));
        assert!(!notice(PowerAlert::Low { percent: 15 }).critical);
        assert!(!notice(PowerAlert::OnBattery { percent: 40 }).critical);
        assert!(!notice(PowerAlert::PluggedIn { percent: 40 }).critical);
    }
}
