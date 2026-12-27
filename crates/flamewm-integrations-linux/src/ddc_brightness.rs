//! DDC/CI brightness for external monitors, written by `ddcutil` on a worker thread.
//!
//! A key press only records `(bus, percent)`, so the compositor never waits on a monitor. The queue
//! keeps the latest level per bus, so a backlog holds at most one request per bus however many key
//! presses arrive while `ddcutil` is busy. The worker runs one `ddcutil` at a time and kills it after
//! [`DDC_TIMEOUT`], so a monitor that stops answering cannot stall the queue. Bus lookup reads the
//! sysfs `ddc` link of one connector per call; nothing here polls.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use flamewm_api::child_wait;

/// Program that speaks DDC/CI. Optional: without it, external outputs use the software gain.
pub const DDC_PROGRAM: &str = "ddcutil";

/// Kernel DRM class directory whose `cardN-CONNECTOR/ddc` links name each connector's I2C bus.
pub const SYS_DRM: &str = "/sys/class/drm";

/// VCP feature code for brightness.
pub const VCP_BRIGHTNESS: u8 = 0x10;

/// Longest one `ddcutil` call may run before it is killed. A call still running after this has hung.
pub const DDC_TIMEOUT: Duration = Duration::from_secs(5);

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

/// Runs `ddcutil` from `PATH` with its output discarded. `NotFound` when it is not installed;
/// `TimedOut` when it was still running after [`DDC_TIMEOUT`] and was killed.
///
/// # Errors
/// Returns the spawn error, `TimedOut` as above, or an error when `ddcutil` exits unsuccessfully.
pub fn run_ddcutil(args: &[String]) -> io::Result<()> {
    run_bounded(DDC_PROGRAM, args, DDC_TIMEOUT)
}

/// Runs `program` with `args` and its output discarded. A child still running after `timeout` is
/// killed and reaped, so nothing is left behind.
fn run_bounded(program: &str, args: &[String], timeout: Duration) -> io::Result<()> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Probes start at 5 ms and back off to 100 ms; a pidfd wakes the wait at the child's exit.
    match child_wait::wait_until(
        &mut child,
        timeout,
        Duration::from_millis(5),
        Duration::from_millis(100),
    ) {
        Ok(Some(status)) if status.success() => Ok(()),
        Ok(Some(status)) => Err(io::Error::other(format!("{program} exited with {status}"))),
        Ok(None) => {
            kill_and_reap(&mut child);
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{program} ran past {timeout:?}"),
            ))
        }
        Err(error) => {
            kill_and_reap(&mut child);
            Err(error)
        }
    }
}

/// Kills `child` and reaps it. Errors are ignored: a child that already exited cannot be killed.
fn kill_and_reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Requests the worker has not taken yet, and how many [`DdcWriter`]s are alive.
#[derive(Debug, Default)]
struct Queue {
    /// Latest level per bus, in bus order. A newer request for a bus replaces the pending one.
    latest: BTreeMap<u32, u8>,
    writers: usize,
}

#[derive(Debug)]
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

fn lock(shared: &Shared) -> MutexGuard<'_, Queue> {
    shared.queue.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Queues DDC writes for a worker thread. Sending never blocks the caller.
#[derive(Debug)]
pub struct DdcWriter {
    shared: Arc<Shared>,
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
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                latest: BTreeMap::new(),
                writers: 1,
            }),
            ready: Condvar::new(),
        });
        let worker = Arc::clone(&shared);
        thread::Builder::new()
            .name("flamewm-ddc".to_owned())
            .spawn(move || serve(&worker, &mut run))?;
        Ok(Self { shared })
    }

    /// Queues one level for `bus`, replacing any level still pending for it. Never blocks; a dead
    /// worker leaves the request unread.
    pub fn submit(&self, bus: u32, percent: u8) {
        lock(&self.shared).latest.insert(bus, percent);
        self.shared.ready.notify_one();
    }
}

impl Clone for DdcWriter {
    fn clone(&self) -> Self {
        lock(&self.shared).writers += 1;
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl Drop for DdcWriter {
    fn drop(&mut self) {
        lock(&self.shared).writers -= 1;
        self.shared.ready.notify_one();
    }
}

/// Worker loop: waits for work, takes the whole backlog, and runs it bus by bus. Requests that arrive
/// during a run coalesce in `Queue::latest` and run in the next batch. Returns once every writer is
/// gone and nothing is pending.
fn serve(shared: &Shared, run: &mut impl FnMut(&[String]) -> io::Result<()>) {
    loop {
        let batch = {
            let mut queue = lock(shared);
            while queue.latest.is_empty() && queue.writers > 0 {
                queue = shared
                    .ready
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            if queue.latest.is_empty() {
                return;
            }
            std::mem::take(&mut queue.latest)
        };
        for (bus, percent) in batch {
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
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Instant;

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
    fn a_backlog_keeps_only_the_latest_level_per_bus() {
        let (seen_tx, seen_rx) = mpsc::channel::<Vec<String>>();
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let writer = DdcWriter::spawn(move |args| {
            let _ = seen_tx.send(args.to_vec());
            // Each run waits here until the test releases it, so later submits queue behind it.
            let _ = gate_rx.recv_timeout(Duration::from_secs(10));
            Ok(())
        })
        .expect("spawn");
        writer.submit(3, 10);
        let first = seen_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("first run starts");
        assert_eq!(first, setvcp_args(3, 10));
        // The worker is parked inside the first run, so these four all queue up.
        writer.submit(3, 20);
        writer.submit(3, 30);
        writer.submit(4, 40);
        writer.submit(3, 50);
        assert_eq!(
            lock(&writer.shared).latest.len(),
            2,
            "one pending entry per bus, however many presses"
        );
        for _ in 0..3 {
            gate_tx.send(()).expect("release a run");
        }
        let second = seen_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("batch starts");
        assert_eq!(second, setvcp_args(3, 50));
        let third = seen_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("batch continues");
        assert_eq!(third, setvcp_args(4, 40));
        assert!(
            matches!(
                seen_rx.recv_timeout(Duration::from_millis(200)),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected)
            ),
            "superseded levels never run"
        );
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

    #[test]
    fn a_hung_program_is_killed_at_the_timeout() {
        let started = Instant::now();
        let error = run_bounded("sleep", &["30".to_owned()], Duration::from_millis(100))
            .expect_err("a call past its timeout fails");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "returned at the timeout, not after the sleep"
        );
    }

    #[test]
    fn a_prompt_program_reports_its_exit_status() {
        assert!(run_bounded("true", &[], DDC_TIMEOUT).is_ok());
        assert!(run_bounded("false", &[], DDC_TIMEOUT).is_err());
    }
}
