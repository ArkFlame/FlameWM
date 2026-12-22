//! Desktop image conversion policy. Decoder/encoder delegates to the optional
//! system `ImageMagick` installation; no shell, no unbounded in-memory decoding.
//! File creation is atomic in the source directory and NEVER overwrites files.
use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use flamewm_desktop_core::file_actions::rename_entry_no_replace;
use flamewm_desktop_core::model::TEMP_CONVERT_PREFIX;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
static ACTIVE_CONVERSIONS: AtomicUsize = AtomicUsize::new(0);
const MAX_CONCURRENT_CONVERSIONS: usize = 2;
const CONVERSION_TIMEOUT: Duration = Duration::from_secs(90);
/// Largest document (DOCX, PDF, Markdown, text) handed to pandoc or pdftotext, which have no memory rlimit.
const MAX_DOCUMENT_SOURCE_BYTES: u64 = 32 * 1024 * 1024;
/// Audio and video transcodes take minutes for long sources; the stalled-child
/// guard still stops a hung ffmpeg, and the timeout kills its process group.
const MEDIA_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Largest `tar -tv` / `zipinfo -l` listing read before an archive is refused (about 100k entries).
const LISTING_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// First and largest wait between two `try_wait` checks of a converter child.
const CONVERTER_POLL_FIRST: Duration = Duration::from_millis(5);
const CONVERTER_POLL_MAX: Duration = Duration::from_millis(200);
/// How long a missing-program result (or a failed encoder probe) stays cached before the next call
/// probes again. Same window as `sevenz::TOOL_MISSING_TTL`: caching the miss for the process life
/// left a converter installed later unusable until restart.
const MISSING_PROGRAM_TTL: Duration = Duration::from_secs(5);

/// A bounded provider slot prevents repeated menu clicks from starting an
/// unlimited number of `ImageMagick` decoders. Every return path releases it.
struct ConversionSlot;

impl ConversionSlot {
    #[allow(deprecated)] // `try_update` needs Rust 1.95; MSRV is 1.89.
    fn acquire() -> Result<Self, String> {
        ACTIVE_CONVERSIONS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |active| {
                (active < MAX_CONCURRENT_CONVERSIONS).then_some(active + 1)
            })
            .map_err(|_| "image conversion is busy; try again shortly".to_owned())?;
        Ok(Self)
    }
}

impl Drop for ConversionSlot {
    fn drop(&mut self) {
        ACTIVE_CONVERSIONS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Resolve an executable without a shell. An existing, non-executable file
/// named `magick` must not shadow a working `convert` installation.
fn available_converter() -> Option<PathBuf> {
    available_program("magick").or_else(|| available_program("convert"))
}

/// One cached probe: the `PATH` it ran under, its answer (`None` = missing or failed) and when it
/// was taken. Shared by program lookups and the ffmpeg encoder probe.
struct CachedProbe<T> {
    path_env: Option<OsString>,
    found: Option<T>,
    probed_at: Instant,
}

/// True when `cached` may answer at `now` for the current `path_env`: a found result while `PATH`
/// is unchanged, or a miss for at most [`MISSING_PROGRAM_TTL`]. A `PATH` change always re-probes.
fn probe_reusable<T>(cached: &CachedProbe<T>, path_env: Option<&OsStr>, now: Instant) -> bool {
    cached.path_env.as_deref() == path_env
        && (cached.found.is_some()
            || now.saturating_duration_since(cached.probed_at) < MISSING_PROGRAM_TTL)
}

/// Programs resolved per process. Menu construction asks for every provider on each open
/// (`ffmpeg` several times through `offered_tools`), and each miss used to re-read `PATH` and
/// `stat` every directory on the UI side. Found programs stay cached while `PATH` is unchanged;
/// misses expire after [`MISSING_PROGRAM_TTL`], so a converter installed later is picked up.
type ProgramCache = std::sync::Mutex<std::collections::HashMap<String, CachedProbe<PathBuf>>>;

fn program_cache() -> &'static ProgramCache {
    static CACHE: std::sync::OnceLock<ProgramCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn available_program(program: &str) -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH");
    {
        let cache = program_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = cache
            .get(program)
            .filter(|cached| probe_reusable(cached, path_env.as_deref(), Instant::now()))
        {
            return cached.found.clone();
        }
    }
    // Resolve outside the lock: the PATH sweep stats every directory on the UI thread,
    // so holding the cache mutex across it would block every other provider query.
    let found = path_env.as_deref().and_then(|paths| {
        std::env::split_paths(paths)
            .map(|directory| directory.join(program))
            .find(|candidate| {
                candidate.metadata().is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
            })
    });
    program_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            program.to_owned(),
            CachedProbe {
                path_env,
                found: found.clone(),
                probed_at: Instant::now(),
            },
        );
    found
}

fn wait_for_converter(command: Command) -> Result<ExitStatus, String> {
    wait_for_converter_with_timeout(command, CONVERSION_TIMEOUT)
}

/// Bumped by [`cancel_conversions`]; every job that started before a bump is killed.
static CANCEL_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Cancels every conversion or tool that is running now. Jobs started afterwards
/// are unaffected. Returns how many jobs were holding a slot when cancel was requested.
pub fn cancel_conversions() -> usize {
    CANCEL_EPOCH.fetch_add(1, Ordering::AcqRel);
    ACTIVE_CONVERSIONS.load(Ordering::Acquire)
}

/// Number of conversions or tools currently running.
#[must_use]
pub fn active_conversions() -> usize {
    ACTIVE_CONVERSIONS.load(Ordering::Acquire)
}

/// Kills a converter and every descendant in its process group. External
/// delegates (`ImageMagick` -> `gs`, ffmpeg) survive a direct child kill, so the
/// group is signalled through the external `kill` binary without libc/unsafe.
fn terminate_converter(child: &mut std::process::Child) {
    let pgid = child.id();
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pgid}")])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let _ = child.kill();
}

fn wait_for_converter_with_timeout(
    mut command: Command,
    timeout: Duration,
) -> Result<ExitStatus, String> {
    // Each converter leads its own process group so a timeout kills delegates too.
    command.process_group(0);
    let mut child = command
        .spawn()
        .map_err(|err| format!("run ImageMagick: {err}"))?;
    wait_child_with_timeout(&mut child, timeout)
}

/// Runs a listing tool under the same group, cancel and timeout rules as converters and
/// returns its stdout. The pipe is drained on a thread so a large listing cannot block the child.
pub(super) fn output_with_timeout(
    mut command: Command,
    timeout: Duration,
) -> Result<(ExitStatus, Vec<u8>), String> {
    command
        .process_group(0)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|err| format!("list archive: {err}"))?;
    let stdout = child.stdout.take().ok_or("archive listing has no stdout")?;
    let reader = thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut stdout = stdout;
        let mut buffer = Vec::new();
        // One byte past the cap tells an oversized listing apart from an exact fit.
        std::io::Read::read_to_end(
            &mut std::io::Read::take(&mut stdout, LISTING_MAX_BYTES + 1),
            &mut buffer,
        )?;
        // Keep draining past the cap: a child blocked on a full pipe would otherwise
        // only be reaped at the full timeout instead of exiting at once.
        std::io::copy(&mut stdout, &mut std::io::sink())?;
        Ok(buffer)
    });
    let status = wait_child_with_timeout(&mut child, timeout)?;
    let buffer = reader
        .join()
        .map_err(|_| "archive listing reader panicked".to_owned())?
        .map_err(|err| format!("read archive listing: {err}"))?;
    if u64::try_from(buffer.len()).unwrap_or(u64::MAX) > LISTING_MAX_BYTES {
        return Err("archive listing is too large: refused".to_owned());
    }
    Ok((status, buffer))
}

fn wait_child_with_timeout(
    child: &mut std::process::Child,
    timeout: Duration,
) -> Result<ExitStatus, String> {
    let started = Instant::now();
    let epoch = CANCEL_EPOCH.load(Ordering::Acquire);
    // Short first waits keep a quick tool's latency low; the wait doubles to a cap so a
    // 30-minute transcode wakes about five times a second instead of twenty.
    let mut wait = CONVERTER_POLL_FIRST;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if CANCEL_EPOCH.load(Ordering::Acquire) != epoch => {
                terminate_converter(child);
                let _ = child.wait();
                return Err("conversion cancelled".to_owned());
            }
            Ok(None) if started.elapsed() >= timeout => {
                terminate_converter(child);
                let _ = child.wait();
                return Err("image conversion timed out".to_owned());
            }
            Ok(None) => {
                thread::sleep(wait);
                wait = (wait * 2).min(CONVERTER_POLL_MAX);
            }
            Err(err) => {
                terminate_converter(child);
                let _ = child.wait();
                return Err(format!("wait for ImageMagick: {err}"));
            }
        }
    }
}

pub const FORMAT_CHOICES: [&str; 13] = [
    "png", "webp", "jpg", "gif", "bmp", "tiff", "ico", "avif", "heic", "pdf", "txt", "md", "docx",
];
const SOURCE_EXTENSIONS: &[&str] = &[
    "png", "webp", "jpg", "jpeg", "gif", "bmp", "tif", "tiff", "ico", "avif", "heic", "heif",
];

#[must_use]
pub fn image_source(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            SOURCE_EXTENSIONS
                .iter()
                .any(|known| value.eq_ignore_ascii_case(known))
        })
}

#[must_use]
pub fn offered_formats(path: &Path) -> Vec<&'static str> {
    if image_source(path) {
        return FORMAT_CHOICES[..9]
            .iter()
            .copied()
            .filter(|choice| {
                !path
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|ext| {
                        ext.eq_ignore_ascii_case(choice)
                            || (*choice == "jpg" && ext.eq_ignore_ascii_case("jpeg"))
                            || (*choice == "tiff" && ext.eq_ignore_ascii_case("tif"))
                    })
            })
            .collect();
    }
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if available_program("ffmpeg").is_some() {
        let media: Vec<&'static str> = media_targets(&extension)
            .into_iter()
            .filter(|target| codecs_available(target, media_codec_args(target)))
            .collect();
        if !media.is_empty() {
            return media;
        }
    }
    let has_pandoc = available_program("pandoc").is_some();
    let has_pdftotext = available_program("pdftotext").is_some();
    match extension.as_str() {
        "pdf" if has_pdftotext => vec!["txt"],
        "md" | "markdown" if has_pandoc => vec!["txt", "pdf", "docx"],
        "txt" => {
            let mut choices = vec!["md"];
            if has_pandoc {
                choices.push("pdf");
            }
            choices
        }
        "docx" if has_pandoc => vec!["txt", "md", "pdf"],
        _ => Vec::new(),
    }
}

/// `ImageMagick` writes numbered sibling files when a multi-frame input is
/// converted to a single-frame container (e.g. GIF -> JPG or PNG). Select only
/// frame zero for those outputs; otherwise the reserved temporary remains
/// empty and invisible numbered files accumulate in the desktop directory.
/// GIF, WebP and TIFF can preserve multiple frames in one output file.
fn source_argument(source: &Path, format: &str) -> OsString {
    let mut path = source.as_os_str().to_os_string();
    if !matches!(format, "gif" | "webp" | "tiff" | "tif") {
        path.push("[0]");
    }
    path
}

fn destination(source: &Path, format: &str, attempt: u32) -> Result<PathBuf, String> {
    let parent = source.parent().ok_or("source has no parent directory")?;
    let stem = source
        .file_stem()
        .ok_or("source has no file stem")?
        .to_string_lossy();
    let name = if attempt == 0 {
        format!("{stem}.{format}")
    } else {
        format!("{stem} (converted {}).{format}", attempt + 1)
    };
    Ok(parent.join(name))
}

/// The UI may show a non-authoritative prediction in this location until
/// the worker publishes. A concurrent writer can still claim it first; the
/// successful result path returned by `convert_file` remains authoritative.
pub fn predicted_destination(source: &Path, format: &str) -> Result<PathBuf, String> {
    if !offered_formats(source).contains(&format) {
        return Err("target format not offered for this file".to_owned());
    }
    for attempt in 0..1000 {
        let target = destination(source, format, attempt)?;
        if fs::symlink_metadata(&target).is_err() {
            return Ok(target);
        }
    }
    Err("no available converted filename".to_owned())
}

/// Convert beside the original. Caller MUST execute this off the UI thread.
/// Images are written into an exclusive temporary path and atomically renamed.
/// Existing destination names (including symlinks) are never replaced.
pub fn convert_image(source: &Path, format: &str) -> Result<PathBuf, String> {
    if !offered_formats(source).contains(&format) {
        return Err(format!(
            "unsupported conversion: {} -> {format}",
            source.display()
        ));
    }
    if !fs::symlink_metadata(source)
        .map_err(|e| format!("source metadata: {e}"))?
        .file_type()
        .is_file()
    {
        return Err("conversion requires a regular file, not a symlink or directory".into());
    }
    // ImageMagick reads a leading `-`, `@list` or a `coder:` prefix in its input argument as syntax;
    // only an absolute path makes every one of those literal.
    if !source.is_absolute() {
        return Err("conversion source must be an absolute path".into());
    }
    let executable =
        available_converter().ok_or("ImageMagick missing: install the 'imagemagick' package")?;
    let _slot = ConversionSlot::acquire()?;
    let directory = source.parent().ok_or("source has no parent directory")?;
    let mut reserved = None;
    for _ in 0..64 {
        let seq = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let name = format!("{TEMP_CONVERT_PREFIX}{}-{seq}.{format}", std::process::id());
        let temp = directory.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(_) => {
                reserved = Some(temp);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("create temporary conversion file: {err}")),
        }
    }
    let temp = reserved.ok_or("no unique temporary conversion path")?;
    let result = (|| {
        let mut cmd = Command::new(executable);
        cmd.args([
            "-limit", "memory", "256MiB", "-limit", "map", "512MiB", "-limit", "disk", "1GiB",
        ]);
        cmd.arg(source_argument(source, format));
        if format == "ico" {
            // The ICO writer rejects anything above 256x256; only shrink, never enlarge.
            cmd.args(["-resize", "256x256>"]);
        }
        if format == "jpg" || format == "bmp" {
            cmd.args(["-background", "white", "-alpha", "remove", "-alpha", "off"]);
        }
        // Explicit encoder prefix disambiguates temporary and final filenames.
        // Preserve non-UTF-8 Linux filenames: Path::display() would replace
        // invalid bytes and write to a different path.
        let mut output = OsString::from(format!("{format}:"));
        output.push(temp.as_os_str());
        cmd.arg(output);
        let status = wait_for_converter(cmd)?;
        if !status.success() {
            return Err(format!("ImageMagick {format} conversion failed: {status}"));
        }
        if fs::metadata(&temp)
            .map_err(|err| format!("conversion output: {err}"))?
            .len()
            == 0
        {
            return Err("converter produced an empty image".into());
        }
        for attempt in 0..1000 {
            let dest = destination(source, format, attempt)?;
            if fs::symlink_metadata(&dest).is_ok() {
                continue;
            }
            match rename_entry_no_replace(&temp, &dest) {
                Ok(()) => return Ok(dest),
                Err(err) => {
                    if fs::symlink_metadata(&dest).is_ok() {
                        continue;
                    }
                    return Err(format!("publish conversion: {err:?}"));
                }
            }
        }
        Err("too many files with this converted name".into())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

mod media;
mod tools;

use media::*;
pub use tools::*;
/// File conversion entry point. Image handling remains on the established
/// bounded `ImageMagick` provider; document formats use bounded external providers.
/// The caller must run this off the UI thread.
pub fn convert_file(source: &Path, format: &str) -> Result<PathBuf, String> {
    if image_source(source) {
        return convert_image(source, format);
    }
    if media_source(source) {
        return convert_media(source, format);
    }
    if !offered_formats(source).contains(&format) {
        return Err(format!(
            "unsupported document conversion: {} -> {format}",
            source.display()
        ));
    }
    let metadata = fs::symlink_metadata(source).map_err(|e| format!("source metadata: {e}"))?;
    if !metadata.file_type().is_file() {
        return Err("conversion source must be a regular file".to_owned());
    }
    // pandoc and pdftotext run without a memory rlimit (unsafe pre_exec is forbidden here), so a
    // zip-bomb DOCX balloons their RSS 8-20x; bound the input instead.
    if metadata.len() > MAX_DOCUMENT_SOURCE_BYTES {
        return Err(format!(
            "document is larger than the {} MiB conversion limit",
            MAX_DOCUMENT_SOURCE_BYTES >> 20
        ));
    }
    let _slot = ConversionSlot::acquire()?;
    let source_ext = source
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let provider = if source_ext == "pdf" {
        "pdftotext"
    } else {
        "pandoc"
    };
    let executable = if source_ext == "txt" && format == "md" {
        None
    } else {
        Some(available_program(provider).ok_or_else(|| {
            format!("missing converter {provider}; install pandoc / poppler-utils")
        })?)
    };
    let directory = source.parent().ok_or("conversion source has no parent")?;
    let mut reserved = None;
    for _ in 0..64 {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp = directory.join(format!(
            "{TEMP_CONVERT_PREFIX}{}-{sequence}.{format}",
            std::process::id()
        ));
        match OpenOptions::new().create_new(true).write(true).open(&temp) {
            Ok(_) => {
                reserved = Some(temp);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("create conversion temporary output: {err}")),
        }
    }
    let temp = reserved.ok_or("no unique conversion temporary output")?;
    let result = (|| {
        if source_ext == "txt" && format == "md" {
            fs::copy(source, &temp).map_err(|error| format!("copy text to Markdown: {error}"))?;
        } else {
            let mut command =
                Command::new(executable.as_ref().ok_or("missing converter executable")?);
            if source_ext == "pdf" {
                // pdftotext writes UTF-8 text directly to its final argument.
                command.arg("-enc").arg("UTF-8").arg(source).arg(&temp);
            } else {
                let input = if source_ext == "docx" {
                    "docx"
                } else {
                    "markdown"
                };
                command.arg("--from").arg(input).arg("--output").arg(&temp);
                if format != "pdf" {
                    let output = match format {
                        "txt" => "plain",
                        "md" => "markdown",
                        "docx" => "docx",
                        _ => format,
                    };
                    command.arg("--to").arg(output);
                }
                command.arg(source);
            }
            let status = wait_for_converter(command)?;
            if !status.success() {
                return Err(format!(
                    "{provider} {format} conversion failed ({status}); check document dependencies"
                ));
            }
        }
        // Empty text is valid for an empty source; PDF/DOCX cannot be empty.
        if format != "txt"
            && format != "md"
            && fs::metadata(&temp)
                .map_err(|err| format!("conversion output: {err}"))?
                .len()
                == 0
        {
            return Err("converter returned an empty document".to_owned());
        }
        for attempt in 0..1000 {
            let dest = destination(source, format, attempt)?;
            if fs::symlink_metadata(&dest).is_ok() {
                continue;
            }
            match rename_entry_no_replace(&temp, &dest) {
                Ok(()) => return Ok(dest),
                Err(_) if fs::symlink_metadata(&dest).is_ok() => {}
                Err(err) => return Err(format!("publish converted document: {err:?}")),
            }
        }
        Err("too many files with this converted name".to_owned())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod inline_tests;
