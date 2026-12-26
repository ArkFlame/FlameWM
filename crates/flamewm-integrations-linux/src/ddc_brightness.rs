//! DDC/CI brightness for external monitors, written by `ddcutil` on a worker thread.
//!
//! A key press only queues `(bus, percent)`, so the compositor never waits on a monitor. The worker
//! runs one `ddcutil` at a time and coalesces queued requests to the latest level per bus. Bus lookup
//! reads the sysfs `ddc` link of one connector per call; nothing here polls.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

/// Program that speaks DDC/CI. Optional: without it, external outputs use the software gain.
pub const DDC_PROGRAM: &str = "ddcutil";

/// Kernel DRM class directory whose `cardN-CONNECTOR/ddc` links name each connector's I2C bus.
pub const SYS_DRM: &str = "/sys/class/drm";

/// VCP feature code for brightness.
pub const VCP_BRIGHTNESS: u8 = 0x10;

/// `ddcutil` arguments that set brightness on one bus, without the read-back check.
#[must_use]
pub fn setvcp_args(bus: u32, percent: u8) -> Vec<String> {
    vec![
        "--bus".to_owned(),
        bus.to_string(),
        "--noverify".to_owned(),
        "setvcp".to_owned(),
        // ddcutil reads the feature code as hex: 0x10 is passed as "10".
        format!("{VCP_BRIGHTNESS:02x}"),
        percent.to_string(),
    ]
}

/// Latest requested level per bus, in bus order. Earlier requests for the same bus are dropped.
#[must_use]
pub fn coalesce(requests: impl IntoIterator<Item = (u32, u8)>) -> Vec<(u32, u8)> {
    let mut latest = BTreeMap::new();
    for (bus, percent) in requests {
        latest.insert(bus, percent);
    }
    latest.into_iter().collect()
}

/// I2C bus of the DDC channel behind `connector`, read from `sys_drm`. `None` when the connector has
/// no DDC link (a built-in panel, or a monitor without DDC) or the link cannot be read.
#[must_use]
pub fn ddc_bus_in(sys_drm: &Path, connector: &str) -> Option<u32> {
    let suffix = format!("-{connector}");
    for entry in std::fs::read_dir(sys_drm).ok()?.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with("card") || !name.ends_with(&suffix) {
            continue;
        }
        let Ok(target) = std::fs::read_link(entry.path().join("ddc")) else {
            continue;
        };
        let bus = target
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("i2c-"))
            .and_then(|digits| digits.parse::<u32>().ok());
        if bus.is_some() {
            return bus;
        }
    }
    None
}

/// [`ddc_bus_in`] over the live kernel directory.
#[must_use]
pub fn ddc_bus(connector: &str) -> Option<u32> {
    ddc_bus_in(Path::new(SYS_DRM), connector)
}

/// Runs `ddcutil` from `PATH` with its output discarded. `NotFound` when it is not installed.
///
/// # Errors
/// Returns the spawn error, or an error when `ddcutil` exits unsuccessfully.
pub fn run_ddcutil(args: &[String]) -> io::Result<()> {
    let status = std::process::Command::new(DDC_PROGRAM)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("ddcutil exited with {status}")))
    }
}

/// Queues DDC writes for a worker thread. Sending never blocks the caller.
#[derive(Debug, Clone)]
pub struct DdcWriter {
    tx: Sender<(u32, u8)>,
}

impl DdcWriter {
    /// Starts the worker. `run` executes one argument list; a failed run is logged and the worker
    /// carries on with the next request. The worker exits once every `DdcWriter` is dropped.
    ///
    /// # Errors
    /// Returns the error from starting the thread.
    pub fn spawn<F>(mut run: F) -> io::Result<Self>
    where
        F: FnMut(&[String]) -> io::Result<()> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel::<(u32, u8)>();
        thread::Builder::new()
            .name("flamewm-ddc".to_owned())
            .spawn(move || serve(&rx, &mut run))?;
        Ok(Self { tx })
    }

    /// Queues one level for `bus`. Never blocks; a dead worker drops the request silently.
    pub fn submit(&self, bus: u32, percent: u8) {
        let _ = self.tx.send((bus, percent));
    }
}

fn serve(rx: &Receiver<(u32, u8)>, run: &mut impl FnMut(&[String]) -> io::Result<()>) {
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        batch.extend(rx.try_iter());
        for (bus, percent) in coalesce(batch) {
            if let Err(error) = run(&setvcp_args(bus, percent)) {
                crate::tracing::warn!("DDC brightness on bus {bus} was not applied: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Duration;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        std::env::temp_dir().join(format!("flamewm-ddc-{}-{nanos}-{name}", std::process::id()))
    }

    #[test]
    fn setvcp_targets_brightness_on_the_bus() {
        assert_eq!(
            setvcp_args(7, 40),
            ["--bus", "7", "--noverify", "setvcp", "10", "40"]
        );
    }

    #[test]
    fn coalesce_keeps_the_last_level_per_bus_in_bus_order() {
        assert_eq!(
            coalesce([(5, 10), (6, 30), (5, 20), (5, 25)]),
            vec![(5, 25), (6, 30)]
        );
        assert_eq!(coalesce(std::iter::empty()), vec![]);
    }

    #[test]
    fn bus_comes_from_the_connector_ddc_link_and_panels_have_none() {
        let root = temp_dir("bus");
        std::fs::create_dir_all(root.join("card1-HDMI-A-1")).expect("dir");
        std::fs::create_dir_all(root.join("card1-eDP-1")).expect("dir");
        std::os::unix::fs::symlink("../../i2c-7", root.join("card1-HDMI-A-1/ddc")).expect("link");
        assert_eq!(ddc_bus_in(&root, "HDMI-A-1"), Some(7));
        assert_eq!(ddc_bus_in(&root, "eDP-1"), None);
        assert_eq!(ddc_bus_in(&root, "DP-9"), None);
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn writer_hands_the_arguments_to_the_runner_off_the_caller_thread() {
        let (seen_tx, seen_rx) = mpsc::channel::<Vec<String>>();
        let writer = DdcWriter::spawn(move |args| {
            let _ = seen_tx.send(args.to_vec());
            Ok(())
        })
        .expect("spawn");
        writer.submit(3, 55);
        let args = seen_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("runner receives the request");
        assert_eq!(args, setvcp_args(3, 55));
        drop(writer);
    }

    #[test]
    fn a_failing_runner_does_not_stop_the_worker() {
        let (seen_tx, seen_rx) = mpsc::channel::<u8>();
        let writer = DdcWriter::spawn(move |args| {
            let value: u8 = args[5].parse().expect("value");
            let _ = seen_tx.send(value);
            if value == 1 {
                Err(io::Error::other("refused"))
            } else {
                Ok(())
            }
        })
        .expect("spawn");
        // Different buses, so coalescing keeps both requests whatever the worker's timing.
        writer.submit(3, 1);
        writer.submit(4, 2);
        let mut seen = Vec::new();
        while seen.len() < 2 {
            match seen_rx.recv_timeout(Duration::from_secs(10)) {
                Ok(value) => seen.push(value),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        }
        assert!(
            seen.contains(&1) && seen.contains(&2),
            "both reached the runner: {seen:?}"
        );
    }
}
