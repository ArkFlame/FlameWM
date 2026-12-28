//! On-demand model download. A model is a directory `<models>/<name>/` holding every file of its
//! manifest. Each file's bytes go to `<file>.part`, are verified against the pinned size and
//! SHA-256, fsynced, and only then renamed to `<file>`. Files that already verify are skipped, so
//! an interrupted download resumes per file. A manifest without a pinned URL or checksum, or with
//! an unsafe file path, is refused before any network access.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use rustix::process::{Pid, Signal};

use crate::sha256::Sha256;
use crate::speech::{ModelFile, ModelManifest, ModelStore, UNPINNED};
use crate::{AssistantError, CancelToken};
use flamewm_api::child_wait;

/// Written into a model directory after every file verified. Lists `size<TAB>path` per file.
const COMPLETE_MARKER: &str = ".complete";

/// Fetches `url` into `dest`, appending to an existing `dest` when the server allows resume.
pub trait Fetcher {
    fn fetch(
        &mut self,
        url: &str,
        dest: &Path,
        expected: u64,
        progress: &mut dyn FnMut(u64, u64),
        cancel: &CancelToken,
    ) -> Result<(), AssistantError>;
}

/// Downloads with a `curl` subprocess (optional dependency). Redirects and transfers are
/// limited to `proto`; production uses `=https`.
#[derive(Clone, Debug)]
pub struct CurlFetcher {
    pub program: String,
    pub proto: String,
}

impl Default for CurlFetcher {
    fn default() -> Self {
        Self {
            program: "curl".into(),
            proto: "=https".into(),
        }
    }
}

impl CurlFetcher {
    #[must_use]
    pub fn with_program_and_proto(program: &str, proto: &str) -> Self {
        Self {
            program: program.into(),
            proto: proto.into(),
        }
    }
}

impl Fetcher for CurlFetcher {
    fn fetch(
        &mut self,
        url: &str,
        dest: &Path,
        expected: u64,
        progress: &mut dyn FnMut(u64, u64),
        cancel: &CancelToken,
    ) -> Result<(), AssistantError> {
        let mut child = Command::new(&self.program)
            .args(curl_args(&self.proto, dest, url, expected))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => AssistantError::NotConfigured(
                    "curl is required to download models (optional dependency); install curl and retry".into(),
                ),
                _ => AssistantError::Io(format!("curl: {error}")),
            })?;
        let stderr = child.stderr.take().map(drain_stderr);
        let status = supervise(&mut child, dest, expected, progress, cancel)?;
        let message = collect_stderr(stderr);
        let done = file_len(dest);
        progress(done, expected);
        if status.success() {
            return Ok(());
        }
        Err(AssistantError::Io(format!(
            "download failed ({status}): {}",
            message.trim()
        )))
    }
}

/// Polls curl until it exits. Every path that leaves curl running (cancel, a failed wait) kills and
/// reaps its process group first, so no curl outlives the call.
fn supervise(
    child: &mut std::process::Child,
    dest: &Path,
    expected: u64,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &CancelToken,
) -> Result<std::process::ExitStatus, AssistantError> {
    // Report only when the byte count moved (the first poll always reports), so a stalled transfer
    // does not wake the consumer ten times a second.
    let mut last_reported = u64::MAX;
    // The size is a file stat, not an event: poll while the transfer makes
    // progress, then widen the interval to a coarse cap so a slow or stalled
    // download costs a few wakes per second instead of ten. Cancel is still
    // noticed within one cap.
    let mut pause = Duration::from_millis(100);
    // The pidfd wakes the loop when curl exits; the pause still bounds progress and cancel checks.
    let pidfd = child_wait::pidfd(child);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(error) => {
                kill_process_group(child);
                return Err(AssistantError::Io(format!("wait for curl: {error}")));
            }
        }
        if cancel.is_cancelled() {
            kill_process_group(child);
            return Err(AssistantError::Cancelled);
        }
        let len = file_len(dest);
        if len != last_reported {
            last_reported = len;
            progress(len, expected);
            pause = Duration::from_millis(100);
        }
        child_wait::park(pidfd.as_ref(), pause);
        pause = (pause * 2).min(Duration::from_millis(400));
    }
}

/// Drains a child's stderr on a thread so a chatty child cannot block on a full pipe. Only the first
/// `STDERR_KEEP_BYTES` are kept for the error message; the text is sent once the pipe reaches EOF.
fn drain_stderr(pipe: std::process::ChildStderr) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut limited = pipe.take(STDERR_KEEP_BYTES);
        let _ = limited.read_to_end(&mut kept);
        let _ = std::io::copy(&mut limited.into_inner(), &mut std::io::sink());
        let _ = sender.send(String::from_utf8_lossy(&kept).into_owned());
    });
    receiver
}

/// Collects [`drain_stderr`] output for at most `STDERR_GRACE` after the child exited. A grandchild
/// that inherited the pipe keeps it open, so waiting for EOF without a deadline could block forever;
/// past the grace the message is empty and the reader thread is left to finish on its own.
fn collect_stderr(stderr: Option<mpsc::Receiver<String>>) -> String {
    stderr
        .and_then(|receiver| receiver.recv_timeout(STDERR_GRACE).ok())
        .unwrap_or_default()
}

/// Stderr bytes kept from a failed child run.
const STDERR_KEEP_BYTES: u64 = 4096;
/// Time allowed after a child exits for its stderr to reach EOF.
const STDERR_GRACE: Duration = Duration::from_secs(1);

/// Hard ceiling on one transfer. Generous for multi-GB models, but a stalled server cannot hang the worker past it.
const CURL_MAX_TIME_SECS: &str = "21600";
/// Slack above the pinned size, so a small size drift does not fail an otherwise good file.
const CURL_SIZE_SLACK: u64 = 64 * 1024;
/// Abort when throughput stays below 1 byte/s for this many seconds (stall guard).
const CURL_STALL_SECS: &str = "120";
/// Time allowed to connect. curl's own default is 300 s, which left a worker waiting on an
/// unreachable mirror for five minutes before the retry or failure path ran.
const CURL_CONNECT_TIMEOUT_SECS: &str = "30";

/// Builds the curl argument vector. `--max-filesize` is set only when the pinned size is known (non-zero).
fn curl_args(proto: &str, dest: &Path, url: &str, expected: u64) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = [
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        proto,
        "--proto-redir",
        proto,
        "--tlsv1.2",
        "--connect-timeout",
        CURL_CONNECT_TIMEOUT_SECS,
        "--max-time",
        CURL_MAX_TIME_SECS,
        "--speed-limit",
        "1",
        "--speed-time",
        CURL_STALL_SECS,
        "-C",
        "-",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    if expected > 0 {
        args.push("--max-filesize".into());
        args.push((expected + CURL_SIZE_SLACK).to_string().into());
    }
    args.push("-o".into());
    args.push(dest.as_os_str().to_owned());
    args.push(url.into());
    args
}

fn file_len(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |meta| meta.len())
}

/// `<path>.part`, next to the final file.
fn part_of(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

/// Models stored as `<dir>/<name>/<file path>`. The directory is `$XDG_DATA_HOME/flamewm/assistant/models`
/// (see [`default_models_dir`]).
pub struct DiskModelStore<F: Fetcher> {
    dir: PathBuf,
    fetcher: F,
    cancel: CancelToken,
}

impl<F: Fetcher> DiskModelStore<F> {
    pub fn new(dir: PathBuf, fetcher: F) -> Self {
        Self {
            dir,
            fetcher,
            cancel: CancelToken::new(),
        }
    }

    /// Ties downloads to a token so the UI can abort them. Partial files are kept for resume.
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancelToken) -> Self {
        self.cancel = cancel;
        self
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The directory that holds a model's files.
    pub fn model_dir(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Downloads and verifies one file. `base` is the verified byte count of earlier files, so
    /// progress reported for the whole model is monotonic.
    fn fetch_file(
        &mut self,
        model: &str,
        file: &ModelFile,
        final_path: &Path,
        base: u64,
        total: u64,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), AssistantError> {
        let part = part_of(final_path);
        if file_len(&part) > file.size_bytes {
            fs::remove_file(&part)?;
        }
        let mut relay = |done: u64, _: u64| progress(base + done, total);
        let fetched =
            self.fetcher
                .fetch(&file.url, &part, file.size_bytes, &mut relay, &self.cancel);
        if let Err(error) = fetched {
            // A complete-looking partial is still verified below; anything else stays for resume.
            if file_len(&part) < file.size_bytes {
                return Err(error);
            }
        }
        if let Err(error) = verify_file(&part, model, file, &self.cancel) {
            // A cancelled check keeps the complete-looking partial, so the next attempt verifies it again.
            if !matches!(error, AssistantError::Cancelled) {
                let _ = fs::remove_file(&part);
            }
            return Err(error);
        }
        File::open(&part)?.sync_all()?;
        fs::rename(&part, final_path)?;
        Ok(())
    }
}

/// Rejects manifests that cannot be fetched safely. Runs before any file or network work.
pub fn check_pinned(manifest: &ModelManifest) -> Result<(), AssistantError> {
    let name_ok = !manifest.name.is_empty()
        && manifest
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !name_ok {
        return Err(AssistantError::Config(format!(
            "invalid model name: {:?}",
            manifest.name
        )));
    }
    if manifest.files.is_empty() {
        return Err(AssistantError::Config(format!(
            "model {} lists no files",
            manifest.name
        )));
    }
    let mut seen = HashSet::new();
    for file in &manifest.files {
        if !is_safe_relative(&file.path) {
            return Err(AssistantError::Config(format!(
                "model {} has an unsafe file path: {:?}",
                manifest.name, file.path
            )));
        }
        if !seen.insert(file.path.as_str()) {
            return Err(AssistantError::Config(format!(
                "model {} lists {} twice",
                manifest.name, file.path
            )));
        }
        if file.url.trim().is_empty() || file.url == UNPINNED {
            return Err(AssistantError::NotConfigured(format!(
                "model {} file {} has no pinned download URL; no model was fetched",
                manifest.name, file.path
            )));
        }
        if file.sha256.is_empty() || file.sha256 == UNPINNED {
            return Err(AssistantError::ChecksumUnavailable(format!(
                "model {} file {} has no pinned SHA-256; refusing to download an unverified model",
                manifest.name, file.path
            )));
        }
        if file.sha256.len() != 64 || !file.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(AssistantError::Config(format!(
                "model {} file {} SHA-256 is malformed",
                manifest.name, file.path
            )));
        }
        if file.size_bytes == 0 {
            return Err(AssistantError::Config(format!(
                "model {} file {} has no pinned size",
                manifest.name, file.path
            )));
        }
    }
    Ok(())
}

/// True for a relative path of plain components: no `..`, `.`, root, prefix, or backslash.
fn is_safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && !path.contains('\0')
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

/// Hashes `path` in 64 KiB chunks. Checks `cancel` before each read, so a multi-GB model can be
/// abandoned within one chunk.
fn sha256_of(path: &Path, cancel: &CancelToken) -> Result<String, AssistantError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err(AssistantError::Cancelled);
        }
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hasher.hex())
}

/// Checks size (when pinned) and SHA-256 of one file against its pinned values.
pub fn verify_file(
    path: &Path,
    model: &str,
    file: &ModelFile,
    cancel: &CancelToken,
) -> Result<(), AssistantError> {
    let len = fs::metadata(path)?.len();
    if file.size_bytes > 0 && len != file.size_bytes {
        return Err(AssistantError::ChecksumMismatch(format!(
            "model {model} file {} is {len} bytes, expected {}",
            file.path, file.size_bytes
        )));
    }
    if sha256_of(path, cancel)? != file.sha256.to_ascii_lowercase() {
        return Err(AssistantError::ChecksumMismatch(format!(
            "model {model} file {} SHA-256 does not match",
            file.path
        )));
    }
    Ok(())
}

/// Single-file form of [`verify_file`]: the manifest must list exactly one file.
pub fn verify(
    path: &Path,
    manifest: &ModelManifest,
    cancel: &CancelToken,
) -> Result<(), AssistantError> {
    match manifest.files.as_slice() {
        [file] => verify_file(path, &manifest.name, file, cancel),
        _ => Err(AssistantError::Config(format!(
            "model {} has {} files; verify checks a single-file manifest",
            manifest.name,
            manifest.files.len()
        ))),
    }
}

impl<F: Fetcher> ModelStore for DiskModelStore<F> {
    fn fetch(
        &mut self,
        manifest: &ModelManifest,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<PathBuf, AssistantError> {
        check_pinned(manifest)?;
        let model_dir = self.model_dir(&manifest.name);
        fs::create_dir_all(&model_dir)?;
        // The marker describes the last complete fetch; it is rewritten only once all files verify.
        let _ = fs::remove_file(model_dir.join(COMPLETE_MARKER));
        let total = manifest.total_bytes();
        let mut done = 0u64;
        for file in &manifest.files {
            let final_path = model_dir.join(&file.path);
            if final_path.is_file() {
                match verify_file(&final_path, &manifest.name, file, &self.cancel) {
                    Ok(()) => {
                        done += file.size_bytes;
                        progress(done, total);
                        continue;
                    }
                    // A cancelled check keeps the file; only one that fails verification is removed.
                    Err(AssistantError::Cancelled) => return Err(AssistantError::Cancelled),
                    Err(_) => fs::remove_file(&final_path)?,
                }
            }
            if let Some(parent) = final_path.parent() {
                fs::create_dir_all(parent)?;
            }
            self.fetch_file(&manifest.name, file, &final_path, done, total, progress)?;
            done += file.size_bytes;
        }
        write_marker(&model_dir, manifest)?;
        Ok(model_dir)
    }

    fn installed(&self, name: &str) -> Option<PathBuf> {
        let model_dir = self.model_dir(name);
        let marker = fs::read_to_string(model_dir.join(COMPLETE_MARKER)).ok()?;
        let complete = marker.lines().all(|line| {
            let Some((size, path)) = line.split_once('\t') else {
                return false;
            };
            let Ok(size) = size.parse::<u64>() else {
                return false;
            };
            // A marker line that escapes the model directory never counts as installed.
            if !is_safe_relative(path) {
                return false;
            }
            fs::metadata(model_dir.join(path))
                .is_ok_and(|meta| meta.is_file() && meta.len() == size)
        });
        (complete && !marker.is_empty()).then_some(model_dir)
    }
}

fn write_marker(model_dir: &Path, manifest: &ModelManifest) -> Result<(), AssistantError> {
    let body: String = manifest
        .files
        .iter()
        .map(|f| format!("{}\t{}\n", f.size_bytes, f.path))
        .collect();
    // Shared atomic writer: a unique O_EXCL temp, so a planted `<marker>.part` symlink is never
    // written through and the marker is durable before it is published.
    crate::store::write_atomic(&model_dir.join(COMPLETE_MARKER), body.as_bytes())
}

/// Unpacks a zstd-compressed tar archive into `dest` with `tar --zstd`. Call only on an archive
/// that passed [`verify_file`]. Needs GNU tar and the `zstd` program; see docs/INSTALL.md.
pub fn extract_zstd_tar(archive: &Path, dest: &Path) -> Result<(), AssistantError> {
    extract_zstd_tar_with("tar", archive, dest)
}

/// [`extract_zstd_tar`] with the tar program given explicitly, for tests and alternate installs.
pub fn extract_zstd_tar_with(
    program: &str,
    archive: &Path,
    dest: &Path,
) -> Result<(), AssistantError> {
    // Refuse before the destination exists: links, specials and `..` names must never be written.
    check_tar_listing(program, archive)?;
    refuse_linked_dest(dest)?;
    fs::create_dir_all(dest)?;
    let mut child = Command::new(program)
        .args(["--zstd", "--no-same-owner", "-xf"])
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| tar_spawn_error(program, &error))?;
    // Stderr is drained on a thread with a cap, so a tar that writes a flood of warnings cannot grow
    // this process without bound.
    let stderr = child.stderr.take().map(drain_stderr);
    let status = match child.wait() {
        Ok(status) => status,
        Err(error) => {
            // A failed wait leaves tar running; kill and reap it so it cannot outlive this call.
            let _ = child.kill();
            let _ = child.wait();
            return Err(AssistantError::Io(format!("wait for {program}: {error}")));
        }
    };
    let message = collect_stderr(stderr);
    if status.success() {
        return Ok(());
    }
    Err(AssistantError::Io(format!(
        "{program} --zstd failed ({status}): {}",
        message.trim()
    )))
}

fn tar_spawn_error(program: &str, error: &std::io::Error) -> AssistantError {
    match error.kind() {
        std::io::ErrorKind::NotFound => AssistantError::NotConfigured(format!(
            "{program} is required to unpack speech model archives (optional dependency); install tar and zstd"
        )),
        _ => AssistantError::Io(format!("{program}: {error}")),
    }
}

/// Entry, size and output caps for a listed archive. Mirrors `flamewm-conversion-core`
/// (a Cargo dependency between the two crates is not allowed), so keep the two in step.
const LISTING_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Exit probe interval when no pidfd can wake the listing wait.
const LISTING_PROBE: Duration = Duration::from_millis(10);
const LISTING_MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LISTED_ENTRIES: usize = 100_000;
const MAX_LISTED_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Refuses a destination that already holds a symlink, at any depth. Tar follows an existing link when
/// it writes a member's path, so a link left in the tree by an earlier run or another process would
/// send the extracted bytes outside `dest`. A missing destination passes.
fn refuse_linked_dest(dest: &Path) -> Result<(), AssistantError> {
    let root = match fs::symlink_metadata(dest) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let linked = || {
        AssistantError::Io(format!(
            "archive refused: destination {} holds a symlink",
            dest.display()
        ))
    };
    if root.file_type().is_symlink() {
        return Err(linked());
    }
    let mut pending = vec![dest.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                return Err(linked());
            }
            if kind.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    Ok(())
}

/// Lists the archive by names, then by verbose kinds, and refuses it through
/// [`validate_tar_listing`]. Nothing is extracted until both listings pass.
fn check_tar_listing(program: &str, archive: &Path) -> Result<(), AssistantError> {
    let names = tar_listing(program, "-tf", archive)?;
    let kinds = tar_listing(program, "-tvf", archive)?;
    validate_tar_listing(&names, &kinds)
}

/// Runs one `tar --zstd <flag>` listing. The pipe is drained on a thread so a large listing cannot
/// block tar; a timeout kills the whole process group.
fn tar_listing(program: &str, flag: &str, archive: &Path) -> Result<String, AssistantError> {
    let mut command = Command::new(program);
    command
        .args(["--zstd", flag])
        .arg(archive)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = command
        .spawn()
        .map_err(|error| tar_spawn_error(program, &error))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AssistantError::Io(format!("{program} listing has no stdout")))?;
    let reader = thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut buffer = Vec::new();
        // One byte past the cap tells an oversized listing apart from an exact fit. The rest is
        // drained so tar never blocks on a full pipe; the size check after the wait refuses it.
        let mut limited = std::io::Read::take(stdout, LISTING_MAX_BYTES + 1);
        std::io::Read::read_to_end(&mut limited, &mut buffer)?;
        std::io::copy(&mut limited.into_inner(), &mut std::io::sink())?;
        Ok(buffer)
    });
    let started = std::time::Instant::now();
    let pidfd = child_wait::pidfd(&child);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= LISTING_TIMEOUT => {
                kill_process_group(&mut child);
                return Err(AssistantError::Io(format!("{program} listing timed out")));
            }
            Ok(None) => {
                // With a pidfd, sleep until the exit or the deadline; without one, keep the 10 ms probe.
                let pause = if pidfd.is_some() {
                    LISTING_TIMEOUT.saturating_sub(started.elapsed())
                } else {
                    LISTING_PROBE
                };
                child_wait::park(pidfd.as_ref(), pause);
            }
            Err(error) => {
                kill_process_group(&mut child);
                return Err(AssistantError::Io(format!("wait for {program}: {error}")));
            }
        }
    };
    let buffer = reader
        .join()
        .map_err(|_| AssistantError::Io(format!("{program} listing reader panicked")))?
        .map_err(|error| AssistantError::Io(format!("read {program} listing: {error}")))?;
    if !status.success() {
        return Err(AssistantError::Io(format!(
            "{program} listing failed ({status})"
        )));
    }
    if u64::try_from(buffer.len()).unwrap_or(u64::MAX) > LISTING_MAX_BYTES {
        return Err(AssistantError::Io(
            "archive listing is too large: refused".to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

/// SIGKILL to the child's process group (the child leads it: spawned with `process_group(0)`),
/// then to the child itself, and reap it. Errors are ignored: the child may already be gone.
fn kill_process_group(child: &mut std::process::Child) {
    let _ = rustix::process::kill_process_group(Pid::from_child(child), Signal::KILL);
    let _ = child.kill();
    let _ = child.wait();
}

/// Pure check of a GNU tar listing. `names` is `tar -tf` (one name per line, escaped by tar),
/// `kinds` is `tar -tvf` (`mode owner/group size date time name`). Only `-` files and `d` folders
/// pass; every other type (link, hard link, device, FIFO, socket, unknown) is refused, and so is
/// any line whose size cannot be read. Names with a `..` part or an absolute/drive prefix are refused.
fn validate_tar_listing(names: &str, kinds: &str) -> Result<(), AssistantError> {
    let refuse = |reason: String| AssistantError::Io(format!("archive refused: {reason}"));
    let mut entries = 0usize;
    for line in names.lines() {
        entries += 1;
        if entries > MAX_LISTED_ENTRIES {
            return Err(refuse("too many entries".to_owned()));
        }
        let bytes = line.as_bytes();
        let absolute = matches!(bytes.first(), Some(b'/' | b'\\'))
            || (bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic());
        if absolute || line.split(['/', '\\']).any(|part| part == "..") {
            return Err(refuse(format!("entry escapes its folder: {line}")));
        }
    }
    let mut kind_lines = 0usize;
    let mut total: u64 = 0;
    for line in kinds.lines() {
        if !matches!(line.as_bytes().first(), Some(b'-' | b'd')) {
            return Err(refuse(format!("link or special entry: {line}")));
        }
        kind_lines += 1;
        let size = line
            .split_whitespace()
            .nth(2)
            .and_then(|field| field.parse::<u64>().ok())
            .ok_or_else(|| refuse(format!("size unreadable: {line}")))?;
        total = total
            .checked_add(size)
            .ok_or_else(|| refuse("size overflows".to_owned()))?;
    }
    if kind_lines != entries {
        return Err(refuse("listing does not match its entries".to_owned()));
    }
    if total > MAX_LISTED_BYTES {
        return Err(refuse("too large when extracted".to_owned()));
    }
    Ok(())
}

/// `$XDG_DATA_HOME/flamewm/assistant/models`, falling back to `~/.local/share`.
#[must_use]
pub fn default_models_dir() -> Option<PathBuf> {
    let xdg = flamewm_api::paths::XdgDirs::from_env();
    Some(
        xdg.data_dir()?
            .join("flamewm")
            .join("assistant")
            .join("models"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_dir;
    use std::collections::HashMap;
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    fn args_as_strings(args: &[std::ffi::OsString]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn stderr_collection_gives_up_when_a_grandchild_holds_the_pipe() {
        // The background `sleep` inherits stderr and outlives the shell, so EOF never arrives.
        let mut child = Command::new("sh")
            .args(["-c", "sleep 10 & echo err >&2"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("sh spawns");
        let stderr = child.stderr.take().map(drain_stderr);
        child.wait().expect("sh exits");
        let started = std::time::Instant::now();
        assert_eq!(collect_stderr(stderr), "");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn curl_args_bound_size_and_stalls() {
        let dest = Path::new("/tmp/x.part");
        let known = args_as_strings(&curl_args("=https", dest, "https://h/m.bin", 1000));
        let at = known
            .iter()
            .position(|a| a == "--max-filesize")
            .expect("bound set");
        assert_eq!(known[at + 1], (1000 + CURL_SIZE_SLACK).to_string());
        let max_time = known
            .iter()
            .position(|a| a == "--max-time")
            .expect("max-time set");
        assert_eq!(known[max_time + 1], CURL_MAX_TIME_SECS);
        let connect = known
            .iter()
            .position(|a| a == "--connect-timeout")
            .expect("connect timeout set");
        assert_eq!(known[connect + 1], CURL_CONNECT_TIMEOUT_SECS);
        let speed = known
            .iter()
            .position(|a| a == "--speed-limit")
            .expect("stall guard set");
        assert_eq!(known[speed + 1], "1");
        assert_eq!(known[speed + 2], "--speed-time");
        assert_eq!(known[speed + 3], CURL_STALL_SECS);
        assert_eq!(known[known.len() - 3], "-o");
        assert_eq!(known[known.len() - 2], "/tmp/x.part");
        assert_eq!(known[known.len() - 1], "https://h/m.bin");

        let unknown = args_as_strings(&curl_args("=https", dest, "https://h/m.bin", 0));
        assert!(!unknown.iter().any(|a| a == "--max-filesize"));
        assert!(unknown.iter().any(|a| a == "--max-time"));
    }

    /// Deterministic bytes that exercise several SHA-256 blocks. `seed` varies the content.
    fn body_seeded(len: usize, seed: usize) -> Vec<u8> {
        (0..len)
            .map(|i| (i.wrapping_mul(31).wrapping_add(i >> 7).wrapping_add(seed) % 253) as u8)
            .collect()
    }

    fn body(len: usize) -> Vec<u8> {
        body_seeded(len, 0)
    }

    fn sha_of(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        hasher.hex()
    }

    fn file(path: &str, url: &str, data: &[u8]) -> ModelFile {
        ModelFile {
            path: path.into(),
            url: url.into(),
            sha256: sha_of(data),
            size_bytes: data.len() as u64,
        }
    }

    /// Loopback HTTP server. Serves `files` by request path, honours one `Range: bytes=N-` per
    /// connection, answers 404 for unknown paths, and returns the base URL plus the request heads.
    fn serve_files(
        files: Vec<(String, Vec<u8>)>,
        connections: usize,
    ) -> (String, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let handle = thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..connections {
                let (mut conn, _) = listener.accept().expect("accept");
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = conn.read(&mut tmp).expect("read");
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let request_path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let Some((_, data)) = files.iter().find(|(path, _)| *path == request_path) else {
                    let _ = conn.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    seen.push(head);
                    continue;
                };
                let start = head
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("range: bytes=")
                            .map(str::to_owned)
                    })
                    .and_then(|r| {
                        r.trim_end_matches('-')
                            .split('-')
                            .next()
                            .and_then(|n| n.parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                let slice = &data[start.min(data.len())..];
                let status = if start > 0 {
                    "206 Partial Content"
                } else {
                    "200 OK"
                };
                let range = if start > 0 {
                    format!(
                        "Content-Range: bytes {start}-{}/{}\r\n",
                        data.len() - 1,
                        data.len()
                    )
                } else {
                    String::new()
                };
                let header = format!(
                    "HTTP/1.1 {status}\r\n{range}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    slice.len()
                );
                let _ = conn.write_all(header.as_bytes());
                let _ = conn.write_all(slice);
                seen.push(head);
            }
            seen
        });
        (base, handle)
    }

    /// Single-file server at `/model.bin`. Returns that URL.
    fn serve_body(body: Vec<u8>, connections: usize) -> (String, JoinHandle<Vec<String>>) {
        let (base, handle) = serve_files(vec![("/model.bin".into(), body)], connections);
        (format!("{base}/model.bin"), handle)
    }

    struct PanickingFetcher;
    impl Fetcher for PanickingFetcher {
        fn fetch(
            &mut self,
            _: &str,
            _: &Path,
            _: u64,
            _: &mut dyn FnMut(u64, u64),
            _: &CancelToken,
        ) -> Result<(), AssistantError> {
            panic!("network must not be touched");
        }
    }

    /// Serves bytes from memory keyed by URL. `tamper` names one URL that gets wrong bytes.
    struct MapFetcher {
        files: HashMap<String, Vec<u8>>,
        tamper: Option<String>,
        requested: Vec<String>,
    }
    impl Fetcher for MapFetcher {
        fn fetch(
            &mut self,
            url: &str,
            dest: &Path,
            _: u64,
            progress: &mut dyn FnMut(u64, u64),
            _: &CancelToken,
        ) -> Result<(), AssistantError> {
            self.requested.push(url.to_owned());
            let data = if self.tamper.as_deref() == Some(url) {
                b"tampered".to_vec()
            } else {
                self.files[url].clone()
            };
            fs::write(dest, &data)?;
            progress(data.len() as u64, data.len() as u64);
            Ok(())
        }
    }

    #[test]
    fn downloads_verifies_and_renames_from_loopback_server() {
        let data = body(300_000);
        let (url, server) = serve_body(data.clone(), 1);
        let dir = test_dir("download-basic");
        let m = ModelManifest::single(
            "stt-test",
            "model.bin",
            &url,
            &sha_of(&data),
            data.len() as u64,
        );
        let mut store = DiskModelStore::new(
            dir.clone(),
            CurlFetcher::with_program_and_proto("curl", "=http"),
        );
        let mut last = (0, 0);
        let path = store
            .fetch(&m, &mut |done, total| last = (done, total))
            .expect("fetch");
        server.join().expect("server");
        assert_eq!(path, dir.join("stt-test"));
        assert_eq!(fs::read(path.join("model.bin")).expect("read"), data);
        assert_eq!(last, (data.len() as u64, data.len() as u64));
        assert!(!path.join("model.bin.part").exists());
        assert_eq!(store.installed("stt-test"), Some(path));
    }

    #[test]
    fn multi_file_download_fetches_each_file_and_aggregates_progress() {
        let files = [
            ("/model.bin", body(300_000)),
            ("/config.json", body_seeded(4_634, 7)),
            ("/sub/tok.json", body_seeded(9_000, 9)),
        ];
        let served: Vec<(String, Vec<u8>)> = files
            .iter()
            .map(|(p, d)| ((*p).to_owned(), d.clone()))
            .collect();
        let (base, server) = serve_files(served, files.len());
        let dir = test_dir("download-multi");
        let manifest = ModelManifest {
            name: "tts-multi".into(),
            files: files
                .iter()
                .map(|(p, d)| file(p.trim_start_matches('/'), &format!("{base}{p}"), d))
                .collect(),
        };
        let total = manifest.total_bytes();
        let mut store = DiskModelStore::new(
            dir.clone(),
            CurlFetcher::with_program_and_proto("curl", "=http"),
        );
        let mut reports = Vec::new();
        let model_dir = store
            .fetch(&manifest, &mut |done, t| reports.push((done, t)))
            .expect("fetch");
        let heads = server.join().expect("server");
        assert_eq!(heads.len(), 3);
        assert_eq!(model_dir, dir.join("tts-multi"));
        for (path, data) in &files {
            assert_eq!(
                fs::read(model_dir.join(path.trim_start_matches('/'))).expect("read"),
                *data
            );
            assert!(
                !model_dir
                    .join(format!("{}.part", path.trim_start_matches('/')))
                    .exists()
            );
        }
        assert!(
            reports.windows(2).all(|w| w[0].0 <= w[1].0),
            "progress is monotonic: {reports:?}"
        );
        assert!(reports.iter().all(|&(done, t)| t == total && done <= total));
        assert_eq!(reports.last(), Some(&(total, total)));
        assert_eq!(store.installed("tts-multi"), Some(model_dir.clone()));
        // Removing any listed file makes the model not installed.
        fs::remove_file(model_dir.join("sub/tok.json")).expect("remove");
        assert_eq!(store.installed("tts-multi"), None);
    }

    #[test]
    fn partial_resume_skips_verified_files_and_resumes_the_partial_one() {
        let first = body_seeded(5_000, 1);
        let second = body(200_000);
        // Only the second file is served: a request for the first would be a 404 and fail the test.
        let (base, server) = serve_files(vec![("/tok.json".into(), second.clone())], 1);
        let dir = test_dir("download-multi-resume");
        let model_dir = dir.join("tts-resume");
        fs::create_dir_all(&model_dir).expect("model dir");
        fs::write(model_dir.join("config.json"), &first).expect("seed verified file");
        fs::write(model_dir.join("tok.json.part"), &second[..80_000]).expect("seed partial");
        let manifest = ModelManifest {
            name: "tts-resume".into(),
            files: vec![
                file("config.json", "https://example.invalid/config.json", &first),
                file("tok.json", &format!("{base}/tok.json"), &second),
            ],
        };
        let mut store = DiskModelStore::new(
            dir.clone(),
            CurlFetcher::with_program_and_proto("curl", "=http"),
        );
        let mut first_report = None;
        store
            .fetch(&manifest, &mut |done, _| {
                first_report.get_or_insert(done);
            })
            .expect("resume fetch");
        let heads = server.join().expect("server");
        assert_eq!(heads.len(), 1);
        assert!(
            heads[0]
                .to_ascii_lowercase()
                .contains("range: bytes=80000-"),
            "{}",
            heads[0]
        );
        assert_eq!(fs::read(model_dir.join("tok.json")).expect("read"), second);
        assert_eq!(
            first_report,
            Some(first.len() as u64),
            "verified file is counted before the download starts"
        );
        assert_eq!(store.installed("tts-resume"), Some(model_dir));
    }

    #[test]
    fn checksum_mismatch_on_one_file_installs_nothing_and_keeps_the_verified_file() {
        let good_a = body_seeded(64, 1);
        let good_b = body_seeded(128, 2);
        let base = "https://example.invalid";
        let manifest = ModelManifest {
            name: "tts-bad".into(),
            files: vec![
                file("a.bin", &format!("{base}/a.bin"), &good_a),
                file("b.bin", &format!("{base}/b.bin"), &good_b),
            ],
        };
        let mut fetcher = MapFetcher {
            files: HashMap::from([
                (format!("{base}/a.bin"), good_a.clone()),
                (format!("{base}/b.bin"), good_b.clone()),
            ]),
            tamper: Some(format!("{base}/b.bin")),
            requested: Vec::new(),
        };
        let dir = test_dir("download-mismatch-multi");
        let mut store = DiskModelStore::new(dir.clone(), MapFetcherRef(&mut fetcher));
        let result = store.fetch(&manifest, &mut |_, _| {});
        assert!(
            matches!(result, Err(AssistantError::ChecksumMismatch(message)) if message.contains("b.bin"))
        );
        let model_dir = dir.join("tts-bad");
        assert!(!model_dir.join("b.bin.part").exists());
        assert!(!model_dir.join("b.bin").exists());
        assert_eq!(
            fs::read(model_dir.join("a.bin")).expect("verified file kept"),
            good_a
        );
        assert_eq!(store.installed("tts-bad"), None);
        drop(store);
        assert_eq!(fetcher.requested.len(), 2);
    }

    /// Lets a test keep the fake's request log after the store has consumed it.
    struct MapFetcherRef<'a>(&'a mut MapFetcher);
    impl Fetcher for MapFetcherRef<'_> {
        fn fetch(
            &mut self,
            url: &str,
            dest: &Path,
            expected: u64,
            progress: &mut dyn FnMut(u64, u64),
            cancel: &CancelToken,
        ) -> Result<(), AssistantError> {
            self.0.fetch(url, dest, expected, progress, cancel)
        }
    }

    #[test]
    fn unsafe_file_paths_are_refused_before_any_network_access() {
        let dir = test_dir("download-unsafe-path");
        for path in [
            "../evil.bin",
            "/abs.bin",
            "a/../../b.bin",
            "./c.bin",
            "d\\e.bin",
            "",
        ] {
            let manifest = ModelManifest {
                name: "tts-unsafe".into(),
                files: vec![ModelFile {
                    path: path.into(),
                    url: "https://example.invalid/x".into(),
                    sha256: "a".repeat(64),
                    size_bytes: 10,
                }],
            };
            let mut store = DiskModelStore::new(dir.clone(), PanickingFetcher);
            assert!(
                matches!(
                    store.fetch(&manifest, &mut |_, _| {}),
                    Err(AssistantError::Config(_))
                ),
                "{path:?}"
            );
        }
        assert!(!dir.join("tts-unsafe").exists());
    }

    #[test]
    fn unpinned_manifests_refuse_before_any_network_access() {
        let dir = test_dir("download-unpinned");
        let mut store = DiskModelStore::new(dir.clone(), PanickingFetcher);
        let no_url = ModelManifest::single("tts", "m.bin", UNPINNED, UNPINNED, 10);
        assert!(matches!(
            store.fetch(&no_url, &mut |_, _| {}),
            Err(AssistantError::NotConfigured(_))
        ));
        let no_sum = ModelManifest::single(
            "tts",
            "m.bin",
            "https://example.invalid/m.bin",
            UNPINNED,
            10,
        );
        assert!(matches!(
            store.fetch(&no_sum, &mut |_, _| {}),
            Err(AssistantError::ChecksumUnavailable(_))
        ));
        assert!(!dir.exists() || fs::read_dir(&dir).expect("dir").next().is_none());
    }

    #[test]
    fn checksum_mismatch_removes_partial_and_installs_nothing() {
        struct WrongBytes;
        impl Fetcher for WrongBytes {
            fn fetch(
                &mut self,
                _: &str,
                dest: &Path,
                _: u64,
                _: &mut dyn FnMut(u64, u64),
                _: &CancelToken,
            ) -> Result<(), AssistantError> {
                fs::write(dest, b"tampered")?;
                Ok(())
            }
        }
        let dir = test_dir("download-mismatch");
        let good = body(64);
        let m = ModelManifest::single(
            "tts-bad",
            "model.bin",
            "https://example.invalid/m.bin",
            &sha_of(&good),
            64,
        );
        let mut store = DiskModelStore::new(dir.clone(), WrongBytes);
        assert!(matches!(
            store.fetch(&m, &mut |_, _| {}),
            Err(AssistantError::ChecksumMismatch(_))
        ));
        assert!(!dir.join("tts-bad/model.bin.part").exists());
        assert_eq!(store.installed("tts-bad"), None);
    }

    #[test]
    fn cancelled_download_keeps_partial_for_resume() {
        struct Stall;
        impl Fetcher for Stall {
            fn fetch(
                &mut self,
                _: &str,
                dest: &Path,
                _: u64,
                _: &mut dyn FnMut(u64, u64),
                cancel: &CancelToken,
            ) -> Result<(), AssistantError> {
                fs::write(dest, b"abc")?;
                cancel.cancel();
                Err(AssistantError::Cancelled)
            }
        }
        let dir = test_dir("download-cancel");
        let data = body(10);
        let m = ModelManifest::single(
            "stt-cancel",
            "model.bin",
            "https://example.invalid/m.bin",
            &sha_of(&data),
            10,
        );
        let mut store = DiskModelStore::new(dir.clone(), Stall);
        assert_eq!(
            store.fetch(&m, &mut |_, _| {}),
            Err(AssistantError::Cancelled)
        );
        assert_eq!(
            fs::read(dir.join("stt-cancel/model.bin.part")).expect("partial kept"),
            b"abc"
        );
    }

    #[test]
    fn production_fetcher_refuses_plain_http() {
        let dir = test_dir("download-https-only");
        let data = body(8);
        let (url, _server) = serve_body(data.clone(), 0);
        let m = ModelManifest::single("stt-plain", "model.bin", &url, &sha_of(&data), 8);
        let mut store = DiskModelStore::new(dir.clone(), CurlFetcher::default());
        assert!(matches!(
            store.fetch(&m, &mut |_, _| {}),
            Err(AssistantError::Io(_))
        ));
        assert_eq!(store.installed("stt-plain"), None);
    }

    #[test]
    fn missing_curl_is_reported_as_optional_dependency() {
        let dir = test_dir("download-no-curl");
        let data = body(8);
        let (url, _server) = serve_body(data.clone(), 0);
        let m = ModelManifest::single("stt-nocurl", "model.bin", &url, &sha_of(&data), 8);
        let mut store = DiskModelStore::new(
            dir,
            CurlFetcher::with_program_and_proto("flamewm-no-such-curl", "=http"),
        );
        match store.fetch(&m, &mut |_, _| {}) {
            Err(AssistantError::NotConfigured(message)) => assert!(message.contains("curl")),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn missing_tar_is_reported_as_optional_dependency() {
        let dir = test_dir("extract-no-tar");
        let archive = dir.join("a.tar.zst");
        fs::write(&archive, b"not used").expect("archive");
        match extract_zstd_tar_with("flamewm-no-such-tar", &archive, &dir.join("out")) {
            Err(AssistantError::NotConfigured(message)) => assert!(message.contains("tar")),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn zstd_tar_round_trips_when_tar_is_available() {
        let dir = test_dir("extract-roundtrip");
        let src = dir.join("src");
        fs::create_dir_all(src.join("inner")).expect("src");
        fs::write(src.join("inner/model.fermion"), body(4_000)).expect("payload");
        let archive = dir.join("pack.tar.zst");
        let created = Command::new("tar")
            .args(["--zstd", "-cf"])
            .arg(&archive)
            .arg("-C")
            .arg(&src)
            .arg(".")
            .output();
        let Ok(created) = created else {
            eprintln!("skipping: tar not installed");
            return;
        };
        if !created.status.success() {
            eprintln!(
                "skipping: tar --zstd unsupported: {}",
                String::from_utf8_lossy(&created.stderr)
            );
            return;
        }
        let out = dir.join("out");
        extract_zstd_tar(&archive, &out).expect("extract");
        assert_eq!(
            fs::read(out.join("inner/model.fermion")).expect("read"),
            body(4_000)
        );
    }

    #[test]
    fn destination_holding_a_symlink_is_refused() {
        let dir = test_dir("extract-linked-dest");
        let out = dir.join("out");
        fs::create_dir_all(out.join("inner")).expect("out");
        assert!(refuse_linked_dest(&out).is_ok());
        std::os::unix::fs::symlink(&dir, out.join("inner/escape")).expect("link");
        assert!(refuse_linked_dest(&out).is_err());
        assert!(refuse_linked_dest(&dir.join("missing")).is_ok());
    }

    #[test]
    fn corrupt_archive_reports_tar_failure_without_panicking() {
        let dir = test_dir("extract-corrupt");
        let archive = dir.join("bad.tar.zst");
        let mut file = File::create(&archive).expect("archive");
        file.write_all(b"definitely not zstd").expect("write");
        drop(file);
        match extract_zstd_tar(&archive, &dir.join("out")) {
            Err(AssistantError::Io(message)) => {
                // The corrupt archive is refused by the pre-extraction listing (a0fdbb3d6 /
                // 7e69bf736), so the tar failure surfaces as a listing failure.
                assert!(message.contains("listing failed"), "{message}");
            }
            Err(AssistantError::NotConfigured(_)) => eprintln!("skipping: tar not installed"),
            other => panic!("unexpected: {other:?}"),
        }
    }
}

#[cfg(test)]
mod tar_listing_tests {
    use super::validate_tar_listing;

    // Real GNU tar 1.35 `tar -tf` / `tar -tvf` lines (default escape quoting).
    const DIR: &str = "drwxrwxr-x linsaftw/linsaftw 0 2026-12-21 04:15 pkg/";
    const FILE: &str = "-rw-rw-r-- linsaftw/linsaftw 2 2026-12-21 04:15 pkg/readme.txt";
    const SPACED: &str = "-rw-rw-r-- linsaftw/linsaftw 1 2026-12-21 04:15 pkg/sub/a -> b.txt";
    const LINK: &str = "lrwxrwxrwx linsaftw/linsaftw 0 2026-12-21 04:15 pkg/link -> /etc";
    const HARD: &str =
        "hrw-rw-r-- linsaftw/linsaftw 0 2026-12-21 04:15 pkg/readme.txt link to pkg/hard.txt";
    const FIFO: &str = "prw-rw-r-- linsaftw/linsaftw 0 2026-12-21 04:15 pkg/fifo";

    fn check(names: &[&str], kinds: &[&str]) -> bool {
        validate_tar_listing(&names.join("\n"), &kinds.join("\n")).is_ok()
    }

    #[test]
    fn real_listing_with_spaces_arrows_and_dot_prefix_passes() {
        assert!(check(
            &["pkg/", "pkg/readme.txt", "pkg/sub/a -> b.txt", "./dot/z"],
            &[
                DIR,
                FILE,
                SPACED,
                "-rw-rw-r-- linsaftw/linsaftw 1 2026-12-21 04:15 ./dot/z"
            ]
        ));
    }

    #[test]
    fn traversal_absolute_and_drive_names_are_refused() {
        for name in [
            "../x",
            "./../x",
            "a/../../x",
            "/etc/passwd",
            "..",
            "C:evil",
            "..\\x",
        ] {
            assert!(!check(&[name], &[FILE]), "{name}");
        }
    }

    #[test]
    fn links_hard_links_and_specials_are_refused() {
        for kind in [LINK, HARD, FIFO, "crw-r--r-- u/g 1, 3 2026-12-21 04:15 dev"] {
            assert!(!check(&["x"], &[kind]), "{kind}");
        }
    }

    #[test]
    fn unreadable_size_and_count_mismatch_are_refused() {
        assert!(!check(&["x"], &["-rw-r--r-- u/g size 2026 x"]));
        assert!(!check(&["a", "b"], &[FILE]));
        assert!(!check(&["a"], &[FILE, FILE]));
    }

    #[test]
    fn total_size_cap_is_enforced() {
        let big = "-rw-r--r-- u/g 3000000000 2026-01-01 00:00 a";
        assert!(!check(&["a", "b"], &[big, big]));
    }
}
