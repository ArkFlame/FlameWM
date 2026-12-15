//! User-session local radio policy; native owners remain authoritative.

use std::fs;
use std::path::PathBuf;

use flamewm_api::system::{BluetoothSnapshot, NetworkSnapshot};
use flamewm_api::{ErrorCode, FlameError, FlameResult};

#[derive(Default)]
pub struct AirplanePolicy;

impl AirplanePolicy {
    fn state_path() -> FlameResult<PathBuf> {
        flamewm_api::paths::XdgDirs::from_env()
            .runtime_dir()
            .map(|path| path.join("flamewm-airplane-radios"))
            .ok_or_else(|| FlameError::new(ErrorCode::Unavailable, "runtime directory unavailable"))
    }

    pub fn apply(
        &mut self,
        enabled: bool,
        network: &NetworkSnapshot,
        bluetooth: &BluetoothSnapshot,
        mut wifi: impl FnMut(bool) -> FlameResult<()>,
        mut bt: impl FnMut(bool) -> FlameResult<()>,
    ) -> FlameResult<()> {
        let path = Self::state_path()?;
        if enabled {
            let (wifi_was_on, bt_was_on) = if path.exists() {
                let saved = fs::read_to_string(&path).map_err(|error| {
                    FlameError::new(
                        ErrorCode::Unavailable,
                        format!("airplane restore state unreadable: {error}"),
                    )
                })?;
                let mut fields = saved.split_whitespace();
                (fields.next() == Some("1"), fields.next() == Some("1"))
            } else {
                let initial = format!(
                    "{} {}\n",
                    u8::from(network.wifi_enabled),
                    u8::from(bluetooth.available && bluetooth.powered)
                );
                fs::write(&path, initial).map_err(|error| {
                    FlameError::new(
                        ErrorCode::InternalFailure,
                        format!("airplane state save failed: {error}"),
                    )
                })?;
                (
                    network.wifi_enabled,
                    bluetooth.available && bluetooth.powered,
                )
            };
            let mut failures = Vec::new();
            if wifi_was_on
                && network.wifi_enabled
                && let Err(error) = wifi(false)
            {
                failures.push(format!("Wi-Fi: {error}"));
            }
            if bt_was_on
                && bluetooth.available
                && bluetooth.powered
                && let Err(error) = bt(false)
            {
                failures.push(format!("Bluetooth: {error}"));
            }
            return if failures.is_empty() {
                Ok(())
            } else {
                Err(FlameError::new(ErrorCode::Unavailable, failures.join("; ")))
            };
        }

        let saved = fs::read_to_string(&path).map_err(|error| {
            FlameError::new(
                ErrorCode::Unavailable,
                format!("airplane restore state unavailable: {error}"),
            )
        })?;
        let mut radios = saved.split_whitespace();
        let restore_wifi = radios.next() == Some("1");
        let restore_bt = radios.next() == Some("1");
        let mut failures = Vec::new();
        if restore_wifi
            && !network.wifi_enabled
            && let Err(error) = wifi(true)
        {
            failures.push(format!("Wi-Fi: {error}"));
        }
        if restore_bt {
            if bluetooth.available && !bluetooth.powered {
                if let Err(error) = bt(true) {
                    failures.push(format!("Bluetooth: {error}"));
                }
            } else if !bluetooth.available {
                failures.push("Bluetooth: adapter unavailable".to_owned());
            }
        }
        if failures.is_empty() {
            fs::remove_file(path).map_err(|error| {
                FlameError::new(
                    ErrorCode::InternalFailure,
                    format!("airplane state clear failed: {error}"),
                )
            })?;
            Ok(())
        } else {
            Err(FlameError::new(ErrorCode::Unavailable, failures.join("; ")))
        }
    }
}
