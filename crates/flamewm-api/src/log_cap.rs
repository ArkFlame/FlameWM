//! Bounded session logs: size-capped rotation, collapsed repeated lines and startup pruning.
//!
//! The session compositor writes its stderr through a pipe into `flamewm-session --log-cap`, which
//! feeds [`LogSink`]. Every write checks the size cap first, so a runaway message rotates the file
//! instead of filling the disk while the session runs. Retention is [`KEEP_GENERATIONS`] older
//! generations per file (current + 4 = 5 files of at most [`MAX_LOG_BYTES`] each) and at most
//! [`KEEP_SESSION_FILES`] session log files in the cache directory. Failures are never raised:
//! a log that cannot be written drops the line, because a diagnostic must never end the session.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Size at which a log file rotates. Applies to every `FlameWM` session log.
pub const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;
/// Older generations kept beside the current file (`<name>.1` .. `<name>.4`).
pub const KEEP_GENERATIONS: u32 = 4;
/// Session log files (current and rotated) kept in the cache directory after pruning.
pub const KEEP_SESSION_FILES: usize = 5;
/// Longest line kept verbatim; a longer line is cut and the dropped byte count is noted.
pub const MAX_LINE_BYTES: usize = 16 * 1024;
/// Suppressed repeats after which a progress line is written, so a long streak stays visible.
const PROGRESS_EVERY: u64 = 10_000;

/// Single-file logs that rotate by size at startup (their appenders rotate while running).
const SINGLE_FILE_LOGS: &[&str] = &["session-chain.log", "session.log", "x11-session.log"];

/// `<path>.<n>`: the generation `n` of a rotated log.
#[must_use]
pub fn generation_path(path: &Path, generation: u32) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{generation}"));
    PathBuf::from(name)
}

fn rename_if_present(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Shifts `path` to `.1`, `.1` to `.2` and so on; the generation past `keep` is removed.
/// `keep == 0` removes `path` itself. Missing files are not an error.
///
/// # Errors
/// Returns the first filesystem error other than "not found".
pub fn rotate_generations(path: &Path, keep: u32) -> io::Result<()> {
    if keep == 0 {
        return match fs::remove_file(path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        };
    }
    match fs::remove_file(generation_path(path, keep)) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    for generation in (1..keep).rev() {
        rename_if_present(
            &generation_path(path, generation),
            &generation_path(path, generation + 1),
        )?;
    }
    rename_if_present(path, &generation_path(path, 1))
}

/// Rotates `path` when it has reached `max` bytes. A missing file is left alone.
///
/// # Errors
/// Returns the rotation error, if any.
pub fn rotate_if_full(path: &Path, max: u64, keep: u32) -> io::Result<()> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() >= max => rotate_generations(path, keep),
        _ => Ok(()),
    }
}

/// Opens `path` for appending: created mode 0600, never through a symlink.
fn open_append(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(crate::safe_config::O_NOFOLLOW)
        .open(path)
}

/// Appends to one log file and rotates it before a write would pass `max` bytes.
#[derive(Debug)]
pub struct CappedWriter {
    path: PathBuf,
    file: Option<File>,
    len: u64,
    max: u64,
    keep: u32,
}

impl CappedWriter {
    /// A writer for `path`. The file is opened on the first write, so a missing directory costs
    /// nothing until then.
    #[must_use]
    pub fn new(path: PathBuf, max: u64, keep: u32) -> Self {
        Self {
            path,
            file: None,
            len: 0,
            max,
            keep,
        }
    }

    fn reopen(&mut self) {
        self.file = open_append(&self.path).ok();
        self.len = self
            .file
            .as_ref()
            .and_then(|file| file.metadata().ok())
            .map_or(0, |meta| meta.len());
    }

    /// Reopens when the name no longer refers to the file this writer holds, for example after
    /// another writer rotated it. Writes then land in the live file, not in a generation.
    fn follow_path(&mut self) {
        let current = match (&self.file, fs::metadata(&self.path)) {
            (Some(file), Ok(live)) => file
                .metadata()
                .is_ok_and(|open| open.dev() == live.dev() && open.ino() == live.ino()),
            _ => false,
        };
        if !current {
            self.file = None;
            self.reopen();
        }
    }

    /// Writes `bytes` as one unit, rotating first when the file would pass the cap. Errors are
    /// dropped.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.follow_path();
        self.write_units(bytes, <[u8]>::len);
    }

    /// Writes newline-terminated lines as the same units [`Self::write_bytes`] would be called
    /// with one per line, so rotation points are identical. The name is checked once for the
    /// whole batch, and consecutive lines that fit under the cap go out in one syscall.
    pub fn write_lines(&mut self, lines: &[u8]) {
        if lines.is_empty() {
            return;
        }
        self.follow_path();
        self.write_units(lines, |rest| {
            rest.iter()
                .position(|&b| b == b'\n')
                .map_or(rest.len(), |i| i + 1)
        });
    }

    /// Writes `buf` unit by unit; `unit_len` returns the length of the unit at the front of its
    /// argument. Before each unit, the rotation check uses the length the file would have if the
    /// unit were written on its own, so the cut points match a write per unit.
    fn write_units(&mut self, buf: &[u8], unit_len: fn(&[u8]) -> usize) {
        let mut group = 0..0;
        while group.end < buf.len() {
            let unit = unit_len(&buf[group.end..]) as u64;
            let queued = self.len + (group.end - group.start) as u64;
            if queued > 0 && queued + unit > self.max {
                self.write_group(&buf[group.clone()]);
                self.file = None;
                let rotated = rotate_generations(&self.path, self.keep).is_ok();
                self.reopen();
                if !rotated {
                    self.truncate_live();
                }
                group = group.end..group.end;
            }
            group.end += unit as usize;
        }
        self.write_group(&buf[group]);
    }

    /// Empties the open file after a rotation that could not run, so the cap still bounds the live
    /// file. Without this the file would keep growing and every later write would retry the rotation.
    fn truncate_live(&mut self) {
        if let Some(file) = self.file.as_ref()
            && file.set_len(0).is_ok()
        {
            self.len = 0;
        }
    }

    /// One syscall for `bytes`, which never crosses a rotation point. Errors are dropped.
    fn write_group(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if let Some(file) = self.file.as_mut()
            && file.write_all(bytes).is_ok()
        {
            self.len += bytes.len() as u64;
        }
    }
}

/// Splits a byte stream into lines, collapses consecutive identical lines into a count, and
/// writes the result through a [`CappedWriter`].
#[derive(Debug)]
pub struct LogSink {
    out: CappedWriter,
    /// Line in progress; reused across lines.
    partial: Vec<u8>,
    partial_dropped: u64,
    /// Previous emitted line, valid when `has_last`; swapped with `partial`, so no allocation
    /// per line.
    last: Vec<u8>,
    has_last: bool,
    suppressed: u64,
    /// Complete output lines for the current `feed` call, written as one batch.
    pending: Vec<u8>,
}

impl LogSink {
    #[must_use]
    pub fn new(out: CappedWriter) -> Self {
        Self {
            out,
            partial: Vec::new(),
            partial_dropped: 0,
            last: Vec::new(),
            has_last: false,
            suppressed: 0,
            pending: Vec::new(),
        }
    }

    /// Consumes `bytes`; every complete line is emitted or counted. The output of the call is
    /// written to the file in one batch.
    pub fn feed(&mut self, mut bytes: &[u8]) {
        while let Some(end) = bytes.iter().position(|&b| b == b'\n') {
            self.push_partial(&bytes[..end]);
            self.finish_line();
            bytes = &bytes[end + 1..];
        }
        self.push_partial(bytes);
        self.flush_pending();
    }

    /// Writes any unterminated line and the pending repeat count. Call once at end of input.
    pub fn finish(&mut self) {
        if !self.partial.is_empty() || self.partial_dropped > 0 {
            self.finish_line();
        }
        self.flush_repeats();
        self.flush_pending();
    }

    fn push_partial(&mut self, bytes: &[u8]) {
        let take = MAX_LINE_BYTES
            .saturating_sub(self.partial.len())
            .min(bytes.len());
        self.partial.extend_from_slice(&bytes[..take]);
        self.partial_dropped += (bytes.len() - take) as u64;
    }

    fn finish_line(&mut self) {
        let dropped = std::mem::take(&mut self.partial_dropped);
        if dropped == 0 && self.has_last && self.partial == self.last {
            self.partial.clear();
            self.suppressed += 1;
            if self.suppressed >= PROGRESS_EVERY {
                self.flush_repeats();
            }
            return;
        }
        self.flush_repeats();
        self.pending.extend_from_slice(&self.partial);
        if dropped > 0 {
            let _ = write!(self.pending, " [line truncated: {dropped} bytes dropped]");
        }
        self.pending.push(b'\n');
        self.has_last = dropped == 0;
        std::mem::swap(&mut self.partial, &mut self.last);
        self.partial.clear();
    }

    fn flush_repeats(&mut self) {
        if self.suppressed > 0 {
            let _ = writeln!(
                self.pending,
                "[previous line repeated {} more times]",
                self.suppressed
            );
            self.suppressed = 0;
        }
    }

    fn flush_pending(&mut self) {
        self.out.write_lines(&self.pending);
        self.pending.clear();
    }
}

/// Copies `reader` into `sink` until end of input. Read errors end the copy quietly, and the
/// sink is finished, so a broken pipe never leaves a partial line or a pending count behind.
pub fn pump(reader: &mut impl Read, sink: &mut LogSink) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => sink.feed(&buf[..n]),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    sink.finish();
}

/// Startup pruning of one cache or state directory. Only `FlameWM`'s own names are touched:
/// `wayland-session.<token>.log` and its generations (the newest [`KEEP_SESSION_FILES`] regular
/// files survive), and the single-file logs in [`SINGLE_FILE_LOGS`], which rotate once full.
/// Symlinks (the `wayland-session.log` pointer) and other files are never removed.
///
/// # Errors
/// Returns an error only when `dir` cannot be read; per-file failures are skipped.
pub fn prune_dir(dir: &Path) -> io::Result<()> {
    for name in SINGLE_FILE_LOGS {
        let _ = rotate_if_full(&dir.join(name), MAX_LOG_BYTES, KEEP_GENERATIONS);
    }
    let mut sessions: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !is_session_log_name(name) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        sessions.push((modified, path));
    }
    sessions.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, path) in sessions.into_iter().skip(KEEP_SESSION_FILES) {
        let _ = fs::remove_file(path);
    }
    Ok(())
}

/// `wayland-session.<digits>-<digits>.log` with an optional `.<n>` generation, or the legacy
/// `wayland-session.log` with the same suffix.
fn is_session_log_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("wayland-session.") else {
        return false;
    };
    let base = match rest.rsplit_once('.') {
        Some((head, generation)) if all_digits(generation) => head,
        _ => rest,
    };
    if base == "log" {
        return true;
    }
    let Some(id) = base.strip_suffix(".log") else {
        return false;
    };
    id.split_once('-')
        .is_some_and(|(pid, nonce)| all_digits(pid) && all_digits(nonce))
}

fn all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("flamewm-logcap-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn sink(path: &Path, max: u64) -> LogSink {
        LogSink::new(CappedWriter::new(path.to_path_buf(), max, KEEP_GENERATIONS))
    }

    #[test]
    fn rotation_shifts_generations_and_drops_the_oldest() {
        let dir = scratch("shift");
        let log = dir.join("wayland-session.1-2.log");
        for text in ["one", "two", "three", "four", "five", "six"] {
            fs::write(&log, text).expect("write");
            rotate_generations(&log, 2).expect("rotate");
        }
        assert!(!log.exists());
        assert_eq!(
            fs::read_to_string(generation_path(&log, 1)).expect("gen 1"),
            "six"
        );
        assert_eq!(
            fs::read_to_string(generation_path(&log, 2)).expect("gen 2"),
            "five"
        );
        assert!(!generation_path(&log, 3).exists());
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn writer_never_exceeds_the_cap_by_more_than_one_write() {
        let dir = scratch("cap");
        let log = dir.join("wayland-session.3-4.log");
        let mut writer = CappedWriter::new(log.clone(), 100, 2);
        for _ in 0..50 {
            writer.write_bytes(b"0123456789abcdef");
        }
        let current = fs::metadata(&log).expect("current").len();
        assert!(current <= 100, "current {current}");
        assert!(generation_path(&log, 1).exists());
        assert!(generation_path(&log, 2).exists());
        assert!(!generation_path(&log, 3).exists());
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn writer_keeps_the_cap_when_rotation_cannot_run() {
        let dir = scratch("cap-refused");
        let log = dir.join("wayland-session.9-10.log");
        // A non-empty directory at the last generation makes `remove_file` fail, so every rotation
        // is refused before anything is renamed.
        let blocker = generation_path(&log, 2);
        fs::create_dir_all(&blocker).expect("blocker dir");
        fs::write(blocker.join("held"), b"x").expect("blocker file");
        let mut writer = CappedWriter::new(log.clone(), 100, 2);
        for _ in 0..50 {
            writer.write_bytes(b"0123456789abcdef");
        }
        let current = fs::metadata(&log).expect("current").len();
        assert!(current <= 100, "current {current}");
        assert!(!generation_path(&log, 1).exists());
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn identical_consecutive_lines_collapse_into_one_count() {
        let dir = scratch("collapse");
        let log = dir.join("wayland-session.5-6.log");
        let mut sink = sink(&log, MAX_LOG_BYTES);
        sink.feed(b"boom\nboom\nboom\nboom\nnext\n");
        sink.feed(b"tail\ntail");
        sink.finish();
        let text = fs::read_to_string(&log).expect("read");
        assert_eq!(
            text,
            "boom\n[previous line repeated 3 more times]\nnext\ntail\n[previous line repeated 1 more times]\n"
        );
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn partial_lines_survive_split_writes_and_long_lines_are_cut() {
        let dir = scratch("split");
        let log = dir.join("wayland-session.7-8.log");
        let mut sink = sink(&log, MAX_LOG_BYTES);
        sink.feed(b"hel");
        sink.feed(b"lo\n");
        sink.feed(&vec![b'x'; MAX_LINE_BYTES + 10]);
        sink.feed(b"\n");
        sink.finish();
        let text = fs::read_to_string(&log).expect("read");
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("hello"));
        let long = lines.next().expect("long line");
        assert!(
            long.ends_with("[line truncated: 10 bytes dropped]"),
            "{long}"
        );
        assert_eq!(
            long.len(),
            MAX_LINE_BYTES + " [line truncated: 10 bytes dropped]".len()
        );
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn a_runaway_stream_stays_within_the_retained_bytes() {
        let dir = scratch("runaway");
        let log = dir.join("wayland-session.9-10.log");
        let mut sink = LogSink::new(CappedWriter::new(log.clone(), 4096, KEEP_GENERATIONS));
        for i in 0..20_000u32 {
            sink.feed(format!("distinct line {i}\n").as_bytes());
        }
        sink.finish();
        let total: u64 = (0..=KEEP_GENERATIONS)
            .filter_map(|n| {
                fs::metadata(if n == 0 {
                    log.clone()
                } else {
                    generation_path(&log, n)
                })
                .ok()
            })
            .map(|m| m.len())
            .sum();
        assert!(total <= 5 * (4096 + 64), "total {total}");
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn unwritable_destination_is_dropped_not_raised() {
        let dir = scratch("unwritable");
        let log = dir.join("missing-parent").join("wayland-session.11-12.log");
        let mut sink = sink(&log, MAX_LOG_BYTES);
        sink.feed(b"line\nline\n");
        sink.finish();
        assert!(!log.exists());
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn prune_keeps_newest_session_files_and_ignores_foreign_names() {
        let dir = scratch("prune");
        let base = std::time::SystemTime::UNIX_EPOCH;
        for i in 0..8u64 {
            let path = dir.join(format!("wayland-session.{}-1.log", 100 + i));
            let file = File::create(&path).expect("create");
            file.set_modified(base + std::time::Duration::from_secs(1000 + i))
                .expect("mtime");
        }
        fs::write(dir.join("unrelated.log"), "keep").expect("foreign");
        fs::write(dir.join("wayland-session-last-failure.log"), "keep").expect("failure report");
        std::os::unix::fs::symlink("wayland-session.107-1.log", dir.join("wayland-session.log"))
            .expect("link");
        prune_dir(&dir).expect("prune");
        let remaining: Vec<String> = fs::read_dir(&dir)
            .expect("read")
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect();
        assert!(remaining.contains(&"wayland-session.107-1.log".to_owned()));
        assert!(!remaining.contains(&"wayland-session.100-1.log".to_owned()));
        assert_eq!(
            remaining
                .iter()
                .filter(|n| n.starts_with("wayland-session.1"))
                .count(),
            5
        );
        assert!(remaining.contains(&"unrelated.log".to_owned()));
        assert!(remaining.contains(&"wayland-session-last-failure.log".to_owned()));
        assert!(remaining.contains(&"wayland-session.log".to_owned()));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn prune_rotates_single_file_logs_once_full() {
        let dir = scratch("single");
        let chain = dir.join("session-chain.log");
        let file = File::create(&chain).expect("create");
        file.set_len(MAX_LOG_BYTES).expect("grow");
        prune_dir(&dir).expect("prune");
        assert!(!chain.exists());
        assert!(generation_path(&chain, 1).exists());
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn session_log_name_shapes() {
        assert!(is_session_log_name("wayland-session.12-34.log"));
        assert!(is_session_log_name("wayland-session.12-34.log.4"));
        assert!(is_session_log_name("wayland-session.log"));
        assert!(is_session_log_name("wayland-session.log.1"));
        assert!(!is_session_log_name("wayland-session-last-failure.log"));
        assert!(!is_session_log_name("wayland-session.12-x.log"));
        assert!(!is_session_log_name("other.log"));
    }
}
