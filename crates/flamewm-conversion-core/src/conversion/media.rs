//! Audio and video conversion through bounded ffmpeg calls.

use std::os::unix::process::CommandExt;

use super::*;

pub(super) const AUDIO_SOURCES: [&str; 7] = ["mp3", "m4a", "wav", "flac", "ogg", "opus", "aiff"];
pub(super) const AUDIO_TARGETS: [&str; 8] =
    ["mp3", "m4a", "wav", "flac", "ogg", "opus", "aiff", "wma"];
pub(super) const VIDEO_SOURCES: [&str; 6] = ["mp4", "mov", "mkv", "webm", "avi", "wmv"];
pub(super) const VIDEO_TARGETS: [&str; 8] =
    ["mp4", "mov", "mkv", "webm", "avi", "wmv", "gif", "mp3"];
/// Subtitle cues convert between SRT and `WebVTT`; both are plain text.
pub(super) const SUBTITLE_FORMATS: [&str; 2] = ["srt", "vtt"];

pub(super) fn media_source(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    AUDIO_SOURCES.contains(&extension.as_str())
        || VIDEO_SOURCES.contains(&extension.as_str())
        || SUBTITLE_FORMATS.contains(&extension.as_str())
}

/// Targets for an audio or video source, never the source's own format. The
/// lists fit the eight wheel slots. GIF inputs stay on the image provider.
pub(super) fn media_targets(extension: &str) -> Vec<&'static str> {
    let targets: &[&'static str] = if AUDIO_SOURCES.contains(&extension) {
        &AUDIO_TARGETS
    } else if VIDEO_SOURCES.contains(&extension) {
        &VIDEO_TARGETS
    } else if SUBTITLE_FORMATS.contains(&extension) {
        &SUBTITLE_FORMATS
    } else {
        return Vec::new();
    };
    targets
        .iter()
        .copied()
        .filter(|target| *target != extension)
        .collect()
}

/// ffmpeg codec arguments per target. Audio targets drop video streams; the
/// output muxer comes from the temporary file's extension.
pub(super) fn media_codec_args(format: &str) -> &'static [&'static str] {
    match format {
        "mp3" => &["-vn", "-c:a", "libmp3lame", "-q:a", "2"],
        "m4a" => &["-vn", "-c:a", "aac", "-b:a", "192k"],
        "wav" => &["-vn", "-c:a", "pcm_s16le"],
        "flac" => &["-vn", "-c:a", "flac"],
        "ogg" => &["-vn", "-c:a", "libvorbis", "-q:a", "5"],
        "opus" => &["-vn", "-c:a", "libopus", "-b:a", "128k"],
        "aiff" => &["-vn", "-c:a", "pcm_s16be"],
        "wma" => &["-vn", "-c:a", "wmav2"],
        "mp4" | "mov" | "mkv" => &["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"],
        "webm" => &[
            "-c:v",
            "libvpx-vp9",
            "-b:v",
            "0",
            "-crf",
            "34",
            "-c:a",
            "libopus",
        ],
        "avi" => &["-c:v", "mpeg4", "-q:v", "4", "-c:a", "libmp3lame"],
        "wmv" => &["-c:v", "wmv2", "-c:a", "wmav2"],
        "gif" => &["-an", "-vf", "fps=12,scale=480:-2:flags=lanczos"],
        // Subtitle muxers are picked from the extension; cues need no codec.
        "srt" | "vtt" => &[],
        _ => &[],
    }
}

/// Reserve an exclusive, empty temporary output beside the source.
pub(super) fn reserve_temporary(directory: &Path, format: &str) -> Result<PathBuf, String> {
    for _ in 0..64 {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp = directory.join(format!(
            "{TEMP_CONVERT_PREFIX}{}-{sequence}.{format}",
            std::process::id()
        ));
        match OpenOptions::new().create_new(true).write(true).open(&temp) {
            Ok(_) => return Ok(temp),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("create conversion temporary output: {err}")),
        }
    }
    Err("no unique conversion temporary output".to_owned())
}

/// Audio and video conversion through the optional ffmpeg provider. Missing
/// ffmpeg removes these offers rather than failing at click time. Caller
/// MUST run this off the UI thread.
pub(super) fn convert_media(source: &Path, format: &str) -> Result<PathBuf, String> {
    if !offered_formats(source).contains(&format) {
        return Err(format!(
            "unsupported media conversion: {} -> {format}",
            source.display()
        ));
    }
    if !fs::symlink_metadata(source)
        .map_err(|e| format!("source metadata: {e}"))?
        .file_type()
        .is_file()
    {
        return Err("conversion source must be a regular file".to_owned());
    }
    let executable = available_program("ffmpeg")
        .ok_or("missing converter ffmpeg; install the 'ffmpeg' package")?;
    let _slot = ConversionSlot::acquire()?;
    let directory = source.parent().ok_or("conversion source has no parent")?;
    let temp = reserve_temporary(directory, format)?;
    let result = (|| {
        let mut command = Command::new(executable);
        command
            .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(ffmpeg_file(source))
            .args(media_codec_args(format))
            .arg(ffmpeg_file(&temp));
        let status = wait_for_converter_with_timeout(command, MEDIA_TIMEOUT)?;
        if !status.success() {
            return Err(format!("ffmpeg {format} conversion failed: {status}"));
        }
        if fs::metadata(&temp)
            .map_err(|err| format!("conversion output: {err}"))?
            .len()
            == 0
        {
            return Err("ffmpeg produced an empty file".to_owned());
        }
        publish_no_replace(&temp, |attempt| destination(source, format, attempt))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Upper bound on the background ffmpeg encoder query. A hung ffmpeg only occupies
/// the probe worker; menu construction never waits for it (see [`ffmpeg_encoders`]).
const FFMPEG_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Keeps at most [`FFMPEG_PROBE_MAX_BYTES`] of a probe's output so a talkative or malformed probe
/// cannot grow memory without bound. The rest is drained, so the probe never blocks on a full pipe.
fn read_probe_output(mut stdout: impl std::io::Read) -> Vec<u8> {
    let mut buffer = Vec::new();
    let _ = std::io::Read::read_to_end(
        &mut std::io::Read::take(&mut stdout, FFMPEG_PROBE_MAX_BYTES),
        &mut buffer,
    );
    let _ = std::io::copy(&mut stdout, &mut std::io::sink());
    buffer
}

/// Waits briefly for the probe reader, then detaches it if a pipe-holding
/// descendant keeps it blocked, rather than pinning the calling thread.
fn join_reader_bounded(reader: thread::JoinHandle<Vec<u8>>, timeout: Duration) -> Option<Vec<u8>> {
    let started = Instant::now();
    let mut wait = CONVERTER_POLL_FIRST;
    while !reader.is_finished() {
        if started.elapsed() >= timeout {
            return None;
        }
        thread::sleep(wait);
        wait = (wait * 2).min(CONVERTER_POLL_MAX);
    }
    reader.join().ok()
}

const FFMPEG_PROBE_MAX_BYTES: u64 = 64 * 1024;
const FFMPEG_READER_JOIN_TIMEOUT: Duration = Duration::from_millis(200);

/// Encoder names ffmpeg reports. A successful probe is reused while `PATH` is unchanged; a failed
/// or timed-out probe is retried after `MISSING_PROGRAM_TTL`, so a transient hang does not hide
/// every audio and video offer until restart. The mutex is only held for cache bookkeeping, never
/// across the probe process.
static FFMPEG_ENCODERS: std::sync::Mutex<EncoderProbe> = std::sync::Mutex::new(EncoderProbe {
    cached: None,
    in_flight: false,
});

struct EncoderProbe {
    cached: Option<CachedProbe<std::sync::Arc<EncoderSet>>>,
    /// True while the single background probe worker runs; prevents a thread per menu build.
    in_flight: bool,
}

/// Extra time a timed-out probe stays cached.
const FFMPEG_HUNG_HOLD_OFF: Duration = Duration::from_secs(60);

type EncoderSet = std::collections::HashSet<String>;

/// Non-blocking answer to "which encoders does ffmpeg have?".
pub(super) enum EncoderAnswer {
    /// The probe has finished: the encoders, or `None` when ffmpeg is missing, cannot run or timed out.
    Known(Option<std::sync::Arc<EncoderSet>>),
    /// The background probe has not finished yet. Callers offer the conversion optimistically; the
    /// conversion itself reports a missing encoder if ffmpeg lacks it.
    Pending,
}

/// Answers from the cache, or starts the one background probe and reports `Pending`. Menu
/// construction runs on the UI thread, so the process spawn and its polling never happen here.
pub(super) fn ffmpeg_encoders() -> EncoderAnswer {
    let path_env = std::env::var_os("PATH");
    let mut probe = FFMPEG_ENCODERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(cached) = probe
        .cached
        .as_ref()
        .filter(|cached| probe_reusable(cached, path_env.as_deref(), Instant::now()))
    {
        return EncoderAnswer::Known(cached.found.clone());
    }
    if !probe.in_flight {
        probe.in_flight = true;
        let spawned = thread::Builder::new()
            .name("flamewm-ffmpeg-probe".to_owned())
            .spawn(move || {
                let _in_flight = ProbeInFlight;
                let started = Instant::now();
                let found = probe_ffmpeg_encoders().map(std::sync::Arc::new);
                // A hung ffmpeg would stall the worker again after the short miss window.
                let hold_off = if found.is_none() && started.elapsed() >= FFMPEG_PROBE_TIMEOUT {
                    FFMPEG_HUNG_HOLD_OFF
                } else {
                    Duration::ZERO
                };
                let mut probe = FFMPEG_ENCODERS
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                probe.cached = Some(CachedProbe {
                    path_env,
                    found,
                    probed_at: Instant::now() + hold_off,
                });
            });
        if spawned.is_err() {
            // No worker exists to clear the flag, so the next call may try again.
            probe.in_flight = false;
        }
    }
    EncoderAnswer::Pending
}

/// Clears `in_flight` when the probe worker ends, including by panic, so one failed run cannot
/// pin every later menu build to `Pending`.
struct ProbeInFlight;

impl Drop for ProbeInFlight {
    fn drop(&mut self) {
        let mut probe = FFMPEG_ENCODERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        probe.in_flight = false;
    }
}

/// One bounded `ffmpeg -encoders` run. `None` when ffmpeg is missing, cannot spawn, times out,
/// or exits non-zero.
fn probe_ffmpeg_encoders() -> Option<EncoderSet> {
    let executable = available_program("ffmpeg")?;
    let mut command = Command::new(executable);
    command
        .args(["-hide_banner", "-encoders"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .process_group(0);
    let mut child = command.spawn().ok()?;
    let stdout = child.stdout.take();
    let reader = thread::spawn(move || stdout.map_or_else(Vec::new, read_probe_output));
    let started = Instant::now();
    let mut wait = CONVERTER_POLL_FIRST;
    let status = loop {
        match poll_group_leader(&mut child) {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() >= FFMPEG_PROBE_TIMEOUT => {
                terminate_converter(&mut child);
                reap_killed(&mut child);
                break None;
            }
            Ok(None) => {
                thread::sleep(wait);
                wait = (wait * 2).min(CONVERTER_POLL_MAX);
            }
            Err(_) => {
                terminate_converter(&mut child);
                reap_killed(&mut child);
                break None;
            }
        }
    };
    // A reader still blocked after the group kill means a pipe is held open. The list is unknown,
    // so nothing is cached: an empty set would hide every media offer until PATH changes.
    let output = join_reader_bounded(reader, FFMPEG_READER_JOIN_TIMEOUT)?;
    // A failed run prints no usable list; caching it would hide media offers until PATH changes.
    if !status.is_some_and(|status| status.success()) {
        return None;
    }
    let text = String::from_utf8_lossy(&output);
    Some(
        text.lines()
            .filter_map(|line| line.split_whitespace().nth(1))
            .map(str::to_owned)
            .collect(),
    )
}

/// True when every encoder named by `arguments` (plus the output muxer
/// `format` when it needs one) is present. `copy` names no encoder.
pub(super) fn codecs_available(format: &str, arguments: &[&str]) -> bool {
    let encoders = match ffmpeg_encoders() {
        EncoderAnswer::Known(Some(encoders)) => encoders,
        EncoderAnswer::Known(None) => return false,
        // Optimistic until the probe lands; a missing encoder then fails the conversion, not the menu.
        EncoderAnswer::Pending => return true,
    };
    if !arguments
        .windows(2)
        .filter(|pair| pair[0] == "-c:a" || pair[0] == "-c:v")
        .map(|pair| pair[1])
        .filter(|name| *name != "copy")
        .all(|name| encoders.contains(name))
    {
        return false;
    }
    // `copy` names no encoder; only these muxers need their own encoder probe.
    !matches!(format, "gif" | "png") || encoders.contains(format)
}

/// ffmpeg reads `name:rest` as a protocol and `pipe:`/`concat:` as demuxers; the `file:` prefix
/// makes any path (`Meeting 10:30.mp3`) a plain file. The path bytes are kept as is.
pub(super) fn ffmpeg_file(path: &Path) -> OsString {
    let mut argument = OsString::from("file:");
    argument.push(path);
    argument
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_output_read_is_bounded() {
        let oversized = vec![b'x'; (FFMPEG_PROBE_MAX_BYTES as usize) * 2];
        let output = read_probe_output(std::io::Cursor::new(oversized));
        assert_eq!(output.len(), FFMPEG_PROBE_MAX_BYTES as usize);
    }

    #[test]
    fn probe_output_is_drained_past_the_cap() {
        // Past the cap the writer must still be read to its end, or ffmpeg blocks on a full pipe.
        let mut source = std::io::Cursor::new(vec![b'x'; (FFMPEG_PROBE_MAX_BYTES as usize) * 2]);
        let output = read_probe_output(&mut source);
        assert_eq!(output.len(), FFMPEG_PROBE_MAX_BYTES as usize);
        assert_eq!(source.position(), FFMPEG_PROBE_MAX_BYTES * 2);
    }

    #[test]
    fn blocked_probe_reader_is_detached_after_bounded_wait() {
        let reader = thread::spawn(|| {
            thread::sleep(Duration::from_millis(200));
            Vec::new()
        });
        let started = Instant::now();
        assert!(join_reader_bounded(reader, Duration::from_millis(10)).is_none());
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
