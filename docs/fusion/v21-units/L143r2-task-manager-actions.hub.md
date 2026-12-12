# L143r2 shared-hub request

`crates/flamewm-task-manager/src/app.rs` owns only the UI side of process actions. Force kill and
worker-side PID protection need `crates/flamewm-task-manager/src/lib.rs` (`ProcessRequest` and its
executor) and `crates/flamewm-task-manager/src/model.rs` (identity checks and signal choice), which
this unit does not own.

The landed `app.rs` already dispatches `ProcessRequest::Signal { pid, start, force }` with
`force: true` for the confirmed Force kill dialog and `force: false` for End task, so the change
below is required before the crate compiles again.

## `crates/flamewm-task-manager/src/lib.rs`

Replace the `Terminate` variant and its executor arm (currently lines 35-52):

```rust
enum ProcessRequest {
    Nice { pid: u32, start: u64, nice: i32 },
    Signal { pid: u32, start: u64, force: bool },
}
impl ProcessRequest {
    fn execute(self) -> String {
        match self {
            Self::Nice { pid, start, nice } => match model::change_nice(pid, start, nice) {
                Ok(()) => format!("PID {pid} priority changed to nice {nice}"),
                Err(error) => format!("Cannot change PID {pid}: {error}"),
            },
            Self::Signal { pid, start, force } => {
                let name = if force { "SIGKILL" } else { "SIGTERM" };
                match model::terminate(pid, start, force) {
                    Ok(()) => format!("{name} sent to {pid}"),
                    Err(error) => format!("Cannot send {name} to {pid}: {error}"),
                }
            }
        }
    }
}
```

## `crates/flamewm-task-manager/src/model.rs`

Replace `terminate`/`terminate_with` (currently lines 834-874):

```rust
pub fn terminate(pid: u32, start: u64, force: bool) -> Result<(), String> {
    terminate_with(pid, start, force, |pid| pidfd_open(pid, PfdFlags::empty()))
}

fn terminate_with(
    pid: u32,
    start: u64,
    force: bool,
    open: impl FnOnce(Pid) -> rustix::io::Result<std::os::fd::OwnedFd>,
) -> Result<(), String> {
    // PID 1 anchors the system, and this process hosts the UI that requested the signal.
    if pid <= 1 {
        return Err("Refusing to signal PID 1".to_owned());
    }
    if pid == std::process::id() {
        return Err("Refusing to signal the task manager itself".to_owned());
    }
    let changed = || "Process exited or PID changed".to_owned();
    let target = i32::try_from(pid)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(changed)?;
    if !check_identity(pid, start) {
        return Err(changed());
    }
    let signal = if force { Signal::KILL } else { Signal::TERM };

    match open(target) {
        Ok(pidfd) => {
            // Open first, then check again: a successful signal uses the pinned identity,
            // even if the numeric PID is recycled after this check.
            if !check_identity(pid, start) {
                return Err(changed());
            }
            match pidfd_send_signal(&pidfd, signal) {
                Err(Errno::NOSYS) => {}
                result => return result.map_err(|error| error.to_string()),
            }
        }
        Err(Errno::NOSYS) => {}
        Err(error) => return Err(error.to_string()),
    }

    // Old kernels lack pidfds. Keep the remaining numeric-PID race as small as possible.
    if !check_identity(pid, start) {
        return Err(changed());
    }
    kill_process(target, signal).map_err(|error| error.to_string())
}
```

## Test updates in `crates/flamewm-task-manager/src/model.rs` (compile-required)

- `pidfd_unavailable_rechecks_identity_before_fallback`: `terminate_with(pid, start, |_| {` becomes
  `terminate_with(pid, start, false, |_| {`.
- `terminate_refuses_stale_identity_and_signals_the_matching_child`:
  `terminate(pid, start ^ 1)` becomes `terminate(pid, start ^ 1, false)`, `terminate(pid, start)`
  becomes `terminate(pid, start, false)`, `terminate(1, 0)` becomes `terminate(1, 0, false)`, and
  `terminate(u32::MAX, 0)` becomes `terminate(u32::MAX, 0, false)`.
- Add to that test: `assert!(terminate(std::process::id(), 0, false).is_err());` and
  `assert_eq!(terminate(1, 0, false), Err("Refusing to signal PID 1".into()));`.

`Signal` is already imported in `model.rs`; `std::process::id()` needs no new import.
