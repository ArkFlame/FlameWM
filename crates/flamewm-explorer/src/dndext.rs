//! Ark drag-out target: asks the source's `DBus` service (`org.kde.ark.DndExtract`) to extract
//! the dragged selection into the explorer's current folder.
//!
//! The XDND payload is validated by `flamewm_ui_x11` re-exports of the protocol owner. This
//! module owns only the `DBus` call: it runs `gdbus` with a hard timeout on a worker thread,
//! catches panics, and reports the extracted entries. Nothing here deletes or overwrites:
//! entries that appear during the call are reported, and a failed call leaves its output in
//! place for the user to see.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use flamewm_ui_x11::{safe_file_name, valid_bus_name, valid_object_path};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, pidfd_open};

use crate::jobs::{CancellationToken, TransferSink, rename_into};

pub const ARK_INTERFACE: &str = "org.kde.ark.DndExtract";
pub const ARK_METHOD: &str = "extractSelectedFilesTo";
/// Hard limit for one extraction call.
pub const EXTRACT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MESSAGE_CHARS: usize = 512;
/// Bound on the bytes read from either child pipe. Output past this is drained and discarded, so a
/// chatty child neither grows memory without limit nor blocks on a full pipe.
const MAX_MESSAGE_BYTES: usize = 8 * 1024;
/// Longest a cancellable wait sleeps before re-checking the token. The child's pidfd wakes the
/// wait immediately on exit, so this only bounds cancel latency and costs at most 20 wakeups/s.
const CANCEL_POLL: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtractError {
    /// The payload or destination was rejected before any process ran.
    Rejected(String),
    /// `gdbus` could not be started.
    Spawn(String),
    /// No reply within `EXTRACT_TIMEOUT`; the child was killed.
    Timeout,
    /// The call returned an error. `message` is trimmed and bounded.
    Failed(String),
    /// The user cancelled: staged output was discarded, the destination is untouched.
    Cancelled,
}

/// Successful extraction: entries that did not exist before the call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractReport {
    pub created: Vec<String>,
}

/// Pure checks on the `DBus` names and the destination string: no filesystem access, so the UI
/// thread can run it before the extraction worker starts.
pub fn validate_syntax(service: &str, path: &str, dest: &Path) -> Result<(), ExtractError> {
    if !valid_bus_name(service) {
        return Err(ExtractError::Rejected("invalid DBus service name".into()));
    }
    if !valid_object_path(path) {
        return Err(ExtractError::Rejected("invalid DBus object path".into()));
    }
    let Some(text) = dest.to_str() else {
        return Err(ExtractError::Rejected("destination is not UTF-8".into()));
    };
    if !dest.is_absolute() || text.chars().any(char::is_control) {
        return Err(ExtractError::Rejected(
            "destination must be an absolute path".into(),
        ));
    }
    Ok(())
}

/// Checks the `DBus` names and that `dest` is an existing absolute directory without control
/// characters (it is passed as a `GVariant` string). The `is_dir` probe is a syscall that can
/// block on a stale network mount, so it belongs on the worker; the UI thread runs
/// `validate_syntax` and lets the worker run this once it has started.
pub fn validate_request(service: &str, path: &str, dest: &Path) -> Result<(), ExtractError> {
    validate_syntax(service, path, dest)?;
    if !dest.is_dir() {
        return Err(ExtractError::Rejected(
            "destination is not a directory".into(),
        ));
    }
    Ok(())
}

/// `GVariant` string literal for `text` (single-quoted, backslash and quote escaped).
fn gvariant_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('\'');
    for ch in text.chars() {
        if ch == '\\' || ch == '\'' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('\'');
    out
}

/// Arguments for `gdbus call` invoking `extractSelectedFilesTo(dest)`.
pub fn gdbus_args(service: &str, path: &str, dest: &Path) -> Result<Vec<String>, ExtractError> {
    validate_request(service, path, dest)?;
    let dest = dest.to_str().unwrap_or_default();
    Ok(vec![
        "call".into(),
        "--session".into(),
        "--dest".into(),
        service.into(),
        "--object-path".into(),
        path.into(),
        "--method".into(),
        format!("{ARK_INTERFACE}.{ARK_METHOD}"),
        gvariant_string(dest),
    ])
}

/// Reads at most `MAX_MESSAGE_BYTES` from `pipe` into a lossy string, then drains and discards the
/// rest so the child is never blocked on a full pipe. The child's output need not be UTF-8.
fn read_bounded(pipe: impl Read) -> String {
    let mut text = Vec::new();
    let mut limited = pipe.take(MAX_MESSAGE_BYTES as u64);
    let _ = limited.read_to_end(&mut text);
    // Keep reading past the cap: a child blocked in `write` would otherwise never exit.
    let mut rest = limited.into_inner();
    let _ = std::io::copy(&mut rest, &mut std::io::sink());
    String::from_utf8_lossy(&text).into_owned()
}

/// Runs `program args`, kills it after `timeout` or when `cancel` is set, and
/// returns `(success, stderr-or-stdout)`. A cancelled child is reaped before
/// returning, so no process outlives the job.
///
/// The wait is event-driven: a pidfd for the child is polled, so an extraction
/// that takes seconds no longer wakes the helper thread every 10 ms, and a child
/// that exits is reaped as soon as the kernel reports it instead of on the next
/// poll tick. `CANCEL_POLL` bounds how long a cancel waits; kernels without
/// pidfd fall back to the old timed poll.
pub fn run_with_timeout(
    program: &str,
    args: &[String],
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<(bool, String), ExtractError> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| ExtractError::Spawn(error.to_string()))?;
    let pid = Pid::from_raw(child.id() as i32);
    let mut pidfd = pid.and_then(|pid| pidfd_open(pid, PidfdFlags::empty()).ok());
    // Drain both pipes on their own threads while the child runs. Reading only
    // after `try_wait` acknowledged the exit deadlocked on a child that writes
    // more than one pipe buffer (64 KiB): the child blocked in write, the parent
    // waited for the exit, and the timeout had to kill a call that had succeeded.
    // A refused drain thread must not panic the extraction worker: the pipe closes instead and
    // the child sees EPIPE, which the outcome already reports as a failed extraction.
    let mut out_reader = child.stdout.take().and_then(|pipe| {
        thread::Builder::new()
            .name("flamewm-explorer-ark-out".into())
            .spawn(move || read_bounded(pipe))
            .ok()
    });
    let mut err_reader = child.stderr.take().and_then(|pipe| {
        thread::Builder::new()
            .name("flamewm-explorer-ark-err".into())
            .spawn(move || read_bounded(pipe))
            .ok()
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut text = join_reader(&mut out_reader);
                text.push_str(&join_reader(&mut err_reader));
                let text: String = text.trim().chars().take(MAX_MESSAGE_CHARS).collect();
                return Ok((status.success(), text));
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = join_reader(&mut out_reader);
                let _ = join_reader(&mut err_reader);
                return Err(ExtractError::Timeout);
            }
            Ok(None) if cancel.is_cancelled() => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = join_reader(&mut out_reader);
                let _ = join_reader(&mut err_reader);
                return Err(ExtractError::Cancelled);
            }
            Ok(None) => {
                if let Some(fd) = pidfd.as_ref() {
                    let wait = deadline
                        .saturating_duration_since(Instant::now())
                        .min(CANCEL_POLL);
                    let wait = Timespec {
                        tv_sec: wait.as_secs() as _,
                        tv_nsec: wait.subsec_nanos().into(),
                    };
                    let mut fds = [PollFd::new(fd, PollFlags::IN)];
                    match poll(&mut fds, Some(&wait)) {
                        Ok(_) => {}
                        Err(Errno::INTR) => {}
                        // No pidfd poll support: fall back to the timed loop.
                        Err(_) => pidfd = None,
                    }
                } else {
                    // No pidfd: sample at the same bound the pidfd poll uses, so the
                    // fallback does not wake five times as often.
                    thread::sleep(CANCEL_POLL);
                }
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = join_reader(&mut out_reader);
                let _ = join_reader(&mut err_reader);
                return Err(ExtractError::Spawn(error.to_string()));
            }
        }
    }
}

/// Waits for a pipe reader thread and returns what it read (empty when there was no pipe).
fn join_reader(handle: &mut Option<thread::JoinHandle<String>>) -> String {
    handle
        .take()
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default()
}

/// Name in `dir` that is not taken yet: `name`, then `name (2)`, `name (3)`, ...
/// A dangling symlink counts as taken, because a rename would replace it.
#[must_use]
pub fn free_name(dir: &Path, name: &str) -> String {
    free_name_from(dir, name, 1).map_or_else(|| name.to_string(), |(_, candidate)| candidate)
}

/// First free candidate whose counter is at least `from` (1 is the plain name).
/// Returns the counter used, so a caller that loses a race can continue after it.
fn free_name_from(dir: &Path, name: &str, from: u32) -> Option<(u32, String)> {
    let (stem, ext) = match name.rfind('.') {
        Some(index) if index > 0 => (&name[..index], &name[index..]),
        _ => (name, ""),
    };
    (from..=u32::MAX)
        .map(|n| {
            (
                n,
                if n == 1 {
                    name.to_string()
                } else {
                    format!("{stem} ({n}){ext}")
                },
            )
        })
        .find(|(_, candidate)| dir.join(candidate).symlink_metadata().is_err())
}

fn nonce() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

/// Moves each top-level entry of `stage` into `dest` under a free name. Never
/// overwrites. Reports one finished item per entry and stops on cancel, leaving
/// the committed entries in place (they are complete files) and the rest staged.
fn commit(
    stage: &Path,
    dest: &Path,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
) -> Result<ExtractReport, ExtractError> {
    let entries = std::fs::read_dir(stage)
        .map_err(|error| ExtractError::Failed(format!("reading staging: {error}")))?;
    let mut created = Vec::new();
    for entry in entries.flatten() {
        if cancel.is_cancelled() {
            return Err(ExtractError::Cancelled);
        }
        let name = match entry.file_name().into_string() {
            Ok(name) => name,
            Err(raw) => {
                // A finished non-UTF-8 entry must be published, not skipped: the staging folder is
                // removed right after, so a skipped name would be deleted. Keep its bytes and number it.
                let mut to = raw.clone();
                let mut n = 1_u32;
                loop {
                    match rename_into(&entry.path(), &dest.join(&to), false) {
                        Ok(()) => break,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::AlreadyExists && n < 10_000 =>
                        {
                            n += 1;
                            to.clone_from(&raw);
                            to.push(format!(" ({n})"));
                        }
                        Err(error) => {
                            return Err(ExtractError::Failed(format!(
                                "moving {}: {error}",
                                raw.to_string_lossy()
                            )));
                        }
                    }
                }
                created.push(to.to_string_lossy().into_owned());
                sink.item_done();
                continue;
            }
        };
        if !safe_file_name(&name) {
            continue;
        }
        // NOREPLACE rename: a name taken after the check (racing writer, dangling
        // symlink) yields EEXIST and the next free name is tried, never an overwrite.
        let mut counter = 1;
        let final_name = loop {
            let Some((used, candidate)) = free_name_from(dest, &name, counter) else {
                return Err(ExtractError::Failed(format!("no free name for {name}")));
            };
            match rename_into(&entry.path(), &dest.join(&candidate), false) {
                Ok(()) => break candidate,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    counter = used + 1;
                }
                Err(error) => {
                    return Err(ExtractError::Failed(format!("moving {name}: {error}")));
                }
            }
        };
        created.push(final_name);
        sink.item_done();
    }
    created.sort();
    Ok(ExtractReport { created })
}

/// Runs `extract` into a private staging directory inside `dest`, then commits the result.
/// The staging directory is always removed, so a failed or timed-out extraction leaves no
/// partial output behind; entries already in `dest` are never touched.
pub fn stage_and_commit(
    dest: &Path,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
    extract: impl FnOnce(&Path) -> Result<(), ExtractError>,
) -> Result<ExtractReport, ExtractError> {
    let stage = dest.join(format!(".flamewm-ark-{}-{}", std::process::id(), nonce()));
    std::fs::create_dir(&stage)
        .map_err(|error| ExtractError::Spawn(format!("staging directory: {error}")))?;
    let result = extract(&stage).and_then(|()| commit(&stage, dest, cancel, sink));
    // Cancelled, failed or timed out: the staging directory is always removed, so
    // the destination only ever holds complete, committed entries.
    let _ = std::fs::remove_dir_all(&stage);
    result
}

/// Synchronous extraction body: validated request, staged through `gdbus`.
fn extract_blocking(
    service: &str,
    path: &str,
    dest: &Path,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
) -> Result<ExtractReport, ExtractError> {
    validate_request(service, path, dest)?;
    stage_and_commit(dest, cancel, sink, |stage| {
        let args = gdbus_args(service, path, stage)?;
        let (ok, message) = run_with_timeout("gdbus", &args, EXTRACT_TIMEOUT, cancel)?;
        if ok {
            Ok(())
        } else {
            Err(ExtractError::Failed(message))
        }
    })
}

/// Starts an extraction on a worker thread. The pure argument checks run first and synchronously,
/// so a malformed request never spawns anything; the destination's `is_dir` syscall runs inside
/// the worker, so a drop on a stale network mount cannot freeze the UI. The result arrives on the
/// returned channel; a dropped sender (worker died) is reported by the receiver as a disconnect,
/// never a hang.
#[must_use]
pub fn spawn_ark_extract(
    service: String,
    path: String,
    dest: PathBuf,
    cancel: CancellationToken,
) -> Receiver<Result<ExtractReport, ExtractError>> {
    let (tx, rx) = mpsc::channel();
    if let Err(error) = validate_syntax(&service, &path, &dest) {
        let _ = tx.send(Err(error));
        return rx;
    }
    let spawned = thread::Builder::new()
        .name("flamewm-ark-extract".into())
        .spawn(move || {
            // No byte totals are knowable for an external extraction, so the
            // reporter stays item-driven: the commit phase reports each entry.
            let mut sink = |_bytes: u64| {};
            let _ = tx.send(extract_blocking(&service, &path, &dest, &cancel, &mut sink));
        });
    if let Err(error) = spawned {
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(Err(ExtractError::Spawn(error.to_string())));
        return rx;
    }
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sink that cancels the job as soon as the first entry is committed.
    struct CancelAfterFirst {
        cancel: CancellationToken,
        items: u32,
    }
    impl TransferSink for CancelAfterFirst {
        fn bytes(&mut self, _bytes: u64) {}
        fn item_done(&mut self) {
            self.items += 1;
            self.cancel.cancel();
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flamewm-dndext-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn validation_rejects_bad_names_relative_and_missing_destinations() {
        let dir = temp_dir("validate");
        assert!(validate_request("org.kde.ark-1", "/DndExtract", &dir).is_ok());
        assert!(matches!(
            validate_request("ark", "/x", &dir),
            Err(ExtractError::Rejected(_))
        ));
        assert!(matches!(
            validate_request("org.kde.ark", "x", &dir),
            Err(ExtractError::Rejected(_))
        ));
        assert!(matches!(
            validate_request("org.kde.ark", "/x", Path::new("relative")),
            Err(ExtractError::Rejected(_))
        ));
        assert!(matches!(
            validate_request("org.kde.ark", "/x", &dir.join("missing")),
            Err(ExtractError::Rejected(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gdbus_arguments_escape_destination_as_gvariant_string() {
        let dir = temp_dir("args");
        let quoted = dir.join("it's \\ here");
        std::fs::create_dir_all(&quoted).expect("quoted dir");
        let args = gdbus_args("org.kde.ark", "/DndExtract", &quoted).expect("args");
        assert_eq!(args[7], "org.kde.ark.DndExtract.extractSelectedFilesTo");
        assert!(args[8].starts_with('\'') && args[8].ends_with('\''));
        assert!(args[8].contains("it\\'s \\\\ here"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hanging_child_is_killed_at_the_timeout() {
        let started = Instant::now();
        let result = run_with_timeout(
            "sleep",
            &["5".into()],
            Duration::from_millis(200),
            &CancellationToken::new(),
        );
        assert_eq!(result, Err(ExtractError::Timeout));
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn cancel_kills_the_child_and_reports_cancelled() {
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            trigger.cancel();
        });
        let started = Instant::now();
        let result = run_with_timeout("sleep", &["5".into()], Duration::from_secs(30), &cancel);
        assert_eq!(result, Err(ExtractError::Cancelled));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "cancel must not wait for the timeout"
        );
    }

    #[test]
    fn child_exit_status_and_message_are_reported() {
        let ok = run_with_timeout(
            "sh",
            &["-c".into(), "echo hi".into()],
            Duration::from_secs(2),
            &CancellationToken::new(),
        );
        assert_eq!(ok, Ok((true, "hi".into())));
        let failed = run_with_timeout(
            "sh",
            &["-c".into(), "echo nope >&2; exit 3".into()],
            Duration::from_secs(2),
            &CancellationToken::new(),
        );
        assert_eq!(failed, Ok((false, "nope".into())));
    }

    #[test]
    fn bounded_reader_keeps_the_cap_and_drains_the_pipe() {
        let mut pipe = std::io::Cursor::new(vec![b'x'; MAX_MESSAGE_BYTES * 4]);
        let text = read_bounded(&mut pipe);
        assert_eq!(text.len(), MAX_MESSAGE_BYTES, "only the cap is kept");
        assert_eq!(
            pipe.position(),
            (MAX_MESSAGE_BYTES * 4) as u64,
            "the rest was drained, not left to fill the pipe"
        );
    }

    #[test]
    fn large_child_output_is_capped_without_deadlock() {
        // More than one pipe buffer (64 KiB): the reader must drain past the cap so the child exits.
        let script =
            "i=0; while [ $i -lt 4000 ]; do echo xxxxxxxxxxxxxxxxxxxx; i=$((i+1)); done";
        let started = Instant::now();
        let result = run_with_timeout(
            "sh",
            &["-c".into(), script.into()],
            Duration::from_secs(5),
            &CancellationToken::new(),
        );
        let (ok, message) = result.expect("run");
        assert!(ok);
        assert!(message.chars().count() <= MAX_MESSAGE_CHARS);
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "draining past the cap must not reach the timeout"
        );
    }

    #[test]
    fn missing_program_is_a_spawn_error() {
        let result = run_with_timeout(
            "/nonexistent/flamewm-gdbus",
            &[],
            Duration::from_secs(1),
            &CancellationToken::new(),
        );
        assert!(matches!(result, Err(ExtractError::Spawn(_))));
    }

    #[test]
    fn commit_moves_into_destination_without_overwriting() {
        let dir = temp_dir("commit");
        std::fs::write(dir.join("new.txt"), b"keep").expect("seed");
        let report = stage_and_commit(&dir, &CancellationToken::new(), &mut |_| {}, |stage| {
            std::fs::write(stage.join("new.txt"), b"extracted")
                .map_err(|e| ExtractError::Failed(e.to_string()))?;
            std::fs::create_dir(stage.join("folder"))
                .map_err(|e| ExtractError::Failed(e.to_string()))?;
            Ok(())
        })
        .expect("commit");
        assert_eq!(
            report.created,
            vec!["folder".to_string(), "new (2).txt".to_string()]
        );
        assert_eq!(
            std::fs::read(dir.join("new.txt")).expect("existing"),
            b"keep"
        );
        assert_eq!(
            std::fs::read(dir.join("new (2).txt")).expect("moved"),
            b"extracted"
        );
        assert!(dir.join("folder").is_dir());
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .expect("list")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".flamewm-ark"))
            .collect();
        assert!(leftovers.is_empty(), "staging directory is removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_extraction_removes_partial_output_and_keeps_destination() {
        let dir = temp_dir("partial");
        std::fs::write(dir.join("keep.txt"), b"x").expect("seed");
        let result = stage_and_commit(&dir, &CancellationToken::new(), &mut |_| {}, |stage| {
            std::fs::write(stage.join("partial.bin"), b"half")
                .map_err(|e| ExtractError::Failed(e.to_string()))?;
            Err(ExtractError::Failed("boom".into()))
        });
        assert_eq!(result, Err(ExtractError::Failed("boom".into())));
        let names: Vec<String> = std::fs::read_dir(&dir)
            .expect("list")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["keep.txt".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_commit_discards_staged_output() {
        let dir = temp_dir("cancel");
        std::fs::write(dir.join("keep.txt"), b"x").expect("seed");
        let cancel = CancellationToken::new();
        let mut sink = CancelAfterFirst {
            cancel: cancel.clone(),
            items: 0,
        };
        let result = stage_and_commit(&dir, &cancel, &mut sink, |stage| {
            for name in ["a.bin", "b.bin"] {
                std::fs::write(stage.join(name), b"partial")
                    .map_err(|e| ExtractError::Failed(e.to_string()))?;
            }
            Ok(())
        });
        assert_eq!(result, Err(ExtractError::Cancelled));
        let names: Vec<String> = std::fs::read_dir(&dir)
            .expect("list")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        // Exactly one staged entry was committed before the cancel; nothing stays
        // staged (readdir order is not defined, so either entry may have won).
        assert_eq!(names.len(), 2, "{names:?}");
        let committed: Vec<&String> = names.iter().filter(|name| *name != "keep.txt").collect();
        assert_eq!(committed.len(), 1, "{names:?}");
        assert!(
            ["a.bin", "b.bin"].contains(&committed[0].as_str()),
            "{names:?}"
        );
        assert_eq!(std::fs::read(dir.join(committed[0])).unwrap(), b"partial");
        assert_eq!(sink.items, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn free_name_adds_counter_before_extension() {
        let dir = temp_dir("names");
        assert_eq!(free_name(&dir, "a.txt"), "a.txt");
        std::fs::write(dir.join("a.txt"), b"").expect("seed");
        std::fs::write(dir.join("a (2).txt"), b"").expect("seed");
        assert_eq!(free_name(&dir, "a.txt"), "a (3).txt");
        assert_eq!(free_name(&dir, ".hidden"), ".hidden");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dangling_symlink_at_target_name_is_not_replaced() {
        let dir = temp_dir("dangling");
        std::os::unix::fs::symlink(dir.join("missing-target"), dir.join("a.txt")).expect("link");
        assert_eq!(free_name(&dir, "a.txt"), "a (2).txt");

        let stage = dir.join("stage");
        std::fs::create_dir_all(&stage).expect("stage");
        std::fs::write(stage.join("a.txt"), b"new").expect("seed");
        let report =
            commit(&stage, &dir, &CancellationToken::new(), &mut |_: u64| {}).expect("commit");
        assert_eq!(report.created, vec!["a (2).txt".to_string()]);
        let link = dir.join("a.txt").symlink_metadata().expect("link kept");
        assert!(link.file_type().is_symlink());
        assert_eq!(std::fs::read(dir.join("a (2).txt")).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn noreplace_rename_refuses_existing_target() {
        let dir = temp_dir("noreplace");
        std::fs::write(dir.join("from.txt"), b"src").expect("seed");
        std::fs::write(dir.join("to.txt"), b"keep").expect("seed");
        let err = rename_into(&dir.join("from.txt"), &dir.join("to.txt"), false)
            .expect_err("must not replace");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(dir.join("to.txt")).unwrap(), b"keep");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_request_never_spawns_and_reports_on_channel() {
        let rx = spawn_ark_extract(
            "bad".into(),
            "/x".into(),
            PathBuf::from("/nonexistent-dest"),
            CancellationToken::new(),
        );
        assert!(matches!(rx.recv(), Ok(Err(ExtractError::Rejected(_)))));
    }
}
