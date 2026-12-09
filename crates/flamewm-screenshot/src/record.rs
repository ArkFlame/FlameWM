//! Screen recording pipeline: one fixed-rate capture worker hands raw RGBA frames to the
//! writer (ffmpeg stdin). The hand-off slot holds one frame. When the writer is busy the worker
//! skips the tick without capturing, so no capture work is spent on a frame the slot cannot
//! accept; missed ticks are skipped too, keeping memory bounded and frames never queued.

use crate::capture::{self, Image, Rect};
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

/// Produces one frame per call. Implemented by X11 capture and by synthetic sources in tests.
pub trait FrameSource {
    fn next_frame(&mut self) -> Result<Image, String>;
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Frames the worker actually grabbed.
    pub captured: u64,
    /// Frames the writer accepted.
    pub written: u64,
    /// Frames discarded because the writer was busy, plus ticks skipped because capture was late.
    pub dropped: u64,
}

pub fn frame_period(fps: u32) -> Duration {
    Duration::from_nanos(1_000_000_000 / u64::from(fps.max(1)))
}

/// Owns the hand-off slot permit from before capture until the frame is accepted. Dropping it
/// returns the permit, so a full channel, a disconnected writer, a source error or a panic can
/// never leak the slot. Only a successful send disarms it; the writer returns it on receipt.
struct PermitGuard {
    permits: Arc<AtomicUsize>,
    armed: bool,
}

impl PermitGuard {
    /// `None` means the writer still owns the slot, so this tick must be skipped.
    fn take(permits: &Arc<AtomicUsize>) -> Option<Self> {
        permits
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .ok()
            .map(|_| Self {
                permits: Arc::clone(permits),
                armed: true,
            })
    }

    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for PermitGuard {
    fn drop(&mut self) {
        if self.armed {
            self.permits.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Records for `duration` (or until `stop` is set) at `fps`. `make_source` runs on the worker
/// thread, so a source may own a non-`Send` resource such as an X connection.
pub fn run<S, F>(
    make_source: F,
    sink: &mut dyn Write,
    fps: u32,
    duration: Duration,
    stop: &AtomicBool,
) -> Result<Stats, String>
where
    S: FrameSource,
    F: FnOnce() -> Result<S, String> + Send,
{
    let period = frame_period(fps);
    let (tx, rx) = mpsc::sync_channel::<Image>(1);
    // One permit represents the free hand-off slot. The worker claims it before capturing and
    // the writer returns it after taking the frame, so capture is never spent on a frame that
    // the slot cannot accept.
    let permits = Arc::new(AtomicUsize::new(1));
    thread::scope(|scope| {
        let worker_permits = Arc::clone(&permits);
        let worker = scope.spawn(move || -> Result<(u64, u64), String> {
            let mut source = make_source()?;
            let start = Instant::now();
            let deadline = start + duration;
            let mut next = start;
            let (mut captured, mut dropped) = (0u64, 0u64);
            loop {
                if Instant::now() >= deadline || stop.load(Ordering::Relaxed) {
                    break;
                }
                if let Some(guard) = PermitGuard::take(&worker_permits) {
                    let frame = source.next_frame()?;
                    captured += 1;
                    // The held permit guarantees the slot is free, so try_send cannot be Full.
                    match tx.try_send(frame) {
                        Ok(()) => guard.disarm(),
                        Err(TrySendError::Full(_)) => dropped += 1,
                        Err(TrySendError::Disconnected(_)) => break,
                    }
                } else {
                    // The writer still owns the slot: drop this tick without capture work.
                    dropped += 1;
                }
                next += period;
                let now = Instant::now();
                if next > now {
                    thread::sleep(next - now);
                } else {
                    // Capture ran late: skip the ticks already missed instead of bursting to catch up.
                    while next <= now {
                        next += period;
                        dropped += 1;
                    }
                }
            }
            Ok((captured, dropped))
        });

        let mut written = 0u64;
        let mut write_error = None;
        for frame in rx {
            // The slot is free as soon as the writer takes the frame; hand the permit back
            // before writing so one frame can be captured while this one is being encoded.
            permits.fetch_add(1, Ordering::SeqCst);
            if let Err(e) = sink.write_all(&frame.rgba) {
                write_error = Some(format!("encoder write failed: {e}"));
                break;
            }
            written += 1;
        }
        let worker_result = worker
            .join()
            .map_err(|_| "capture worker panicked".to_owned())?;
        if let Some(error) = write_error {
            return Err(error);
        }
        let (captured, dropped) = worker_result?;
        Ok(Stats {
            captured,
            written,
            dropped,
        })
    })
}

/// Grabs `rect` from the X11 root window on the worker's own connection.
pub struct X11Frames {
    grabber: capture::Grabber,
    rect: Rect,
}

impl FrameSource for X11Frames {
    fn next_frame(&mut self) -> Result<Image, String> {
        self.grabber.grab(self.rect)
    }
}

/// Opens the worker's own X connection when the worker starts.
pub fn x11_frames(rect: Rect) -> impl FnOnce() -> Result<X11Frames, String> + Send {
    move || {
        Ok(X11Frames {
            grabber: capture::connect_grabber()?,
            rect,
        })
    }
}

/// Backend for a recording. Chosen once from a probe frame so every frame of one recording uses
/// the same geometry and no per-frame fallback can mix two coordinate systems.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    X11,
    Screencopy,
}

/// A screencopy frame fits the requested rectangle only when the rectangle lies inside the
/// probed output. Otherwise the X11 root stays the source (with its documented Wayland limit).
#[must_use]
pub fn choose_source(probe: Option<&Image>, rect: Rect) -> SourceKind {
    let fits = probe.is_some_and(|image| {
        rect.w > 0
            && rect.h > 0
            && rect.x >= 0
            && rect.y >= 0
            && i64::from(rect.x) + i64::from(rect.w) <= i64::from(image.width)
            && i64::from(rect.y) + i64::from(rect.h) <= i64::from(image.height)
    });
    if fits {
        SourceKind::Screencopy
    } else {
        SourceKind::X11
    }
}

/// Crops one compositor frame to the recording rectangle, rejecting geometry drift so frames
/// from two different outputs are never fed to one encoder.
fn crop_frame(image: Image, size: (u32, u32), rect: Rect) -> Result<Image, String> {
    if (image.width, image.height) != size {
        return Err("screencopy output geometry changed during recording".into());
    }
    image.crop(rect)
}

/// Repeated full-output screencopy for a recording. One Wayland connection is bound once on
/// the worker thread and reused for every frame.
pub struct ScreencopyFrames {
    rect: Rect,
    size: (u32, u32),
    session: crate::wayland::Screencopy,
}

impl FrameSource for ScreencopyFrames {
    fn next_frame(&mut self) -> Result<Image, String> {
        let image = self
            .session
            .capture()?
            .ok_or("Wayland screencopy became unavailable during recording")?;
        crop_frame(image, self.size, self.rect)
    }
}

/// Either backend, resolved on the capture worker.
pub enum Source {
    X11(X11Frames),
    Screencopy(ScreencopyFrames),
}

impl FrameSource for Source {
    fn next_frame(&mut self) -> Result<Image, String> {
        match self {
            Self::X11(source) => source.next_frame(),
            Self::Screencopy(source) => source.next_frame(),
        }
    }
}

/// Builds the chosen source on the worker thread.
pub fn frames(
    kind: SourceKind,
    rect: Rect,
    size: (u32, u32),
) -> impl FnOnce() -> Result<Source, String> + Send {
    move || {
        Ok(match kind {
            SourceKind::X11 => Source::X11(x11_frames(rect)()?),
            SourceKind::Screencopy => Source::Screencopy(ScreencopyFrames {
                rect,
                size,
                session: crate::wayland::Screencopy::connect()?
                    .ok_or("Wayland screencopy unavailable")?,
            }),
        })
    }
}

/// No `ffmpeg -version` preflight: the real spawn is the availability check. Recording
/// degrades with a message; screenshots never need it.
pub fn ffmpeg_available() -> bool {
    true
}

/// Exact user-facing diagnostic for a missing ffmpeg binary, preserved from the preflight.
pub fn ffmpeg_missing_message() -> &'static str {
    "screen recording needs ffmpeg on PATH (not found); screenshots work without it"
}

/// Maps a real `ffmpeg` spawn failure to that same diagnostic and fallback.
pub fn ffmpeg_spawn_error(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => ffmpeg_missing_message().to_owned(),
        _ => format!("ffmpeg unavailable: {error}"),
    }
}

/// ffmpeg arguments that read raw RGBA from stdin and encode to `ext`. The caller appends the output path.
pub fn encoder_args(
    ext: &str,
    fps: u32,
    size: (u32, u32),
    audio: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut args: Vec<String> = [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
    ]
    .map(str::to_owned)
    .to_vec();
    args.extend([
        "-video_size".into(),
        format!("{}x{}", size.0, size.1),
        "-framerate".into(),
        fps.to_string(),
        "-i".into(),
        "-".into(),
    ]);
    match audio {
        Some(source) => args.extend(["-f", "pulse", "-i", source, "-shortest"].map(str::to_owned)),
        None => args.push("-an".into()),
    }
    match ext {
        "mp4" => args.extend(
            [
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "20",
                "-pix_fmt",
                "yuv420p",
            ]
            .map(str::to_owned),
        ),
        "webm" => args.extend(
            [
                "-c:v",
                "libvpx-vp9",
                "-deadline",
                "realtime",
                "-cpu-used",
                "8",
            ]
            .map(str::to_owned),
        ),
        "gif" => args.extend(
            [
                "-filter_complex",
                "[0:v]split[a][b];[a]palettegen[p];[b][p]paletteuse",
            ]
            .map(str::to_owned),
        ),
        other => return Err(format!("unsupported recording format: {other}")),
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frame `n` has its counter in the first byte, so writer order is observable.
    struct Counter {
        next: u8,
        pause: Duration,
    }

    impl FrameSource for Counter {
        fn next_frame(&mut self) -> Result<Image, String> {
            thread::sleep(self.pause);
            let value = self.next;
            self.next = self.next.wrapping_add(1);
            Ok(Image {
                width: 1,
                height: 1,
                rgba: vec![value, 0, 0, 255],
            })
        }
    }

    fn counter(pause: Duration) -> impl FnOnce() -> Result<Counter, String> {
        move || Ok(Counter { next: 0, pause })
    }

    /// Writer that records frame counters and can be made slow.
    struct Recorder {
        seen: Vec<u8>,
        pause: Duration,
    }

    impl Write for Recorder {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            thread::sleep(self.pause);
            self.seen.push(buf[0]);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn frame_period_is_fixed_and_never_zero() {
        assert_eq!(frame_period(30), Duration::from_nanos(33_333_333));
        assert_eq!(frame_period(0), Duration::from_secs(1));
    }

    #[test]
    fn recording_uses_screencopy_only_for_a_rect_inside_the_probed_output() {
        let probe = Image {
            width: 100,
            height: 50,
            rgba: Vec::new(),
        };
        let inside = Rect {
            x: 10,
            y: 5,
            w: 20,
            h: 10,
        };
        assert_eq!(choose_source(Some(&probe), inside), SourceKind::Screencopy);
        assert_eq!(choose_source(None, inside), SourceKind::X11);
        assert_eq!(
            choose_source(
                Some(&probe),
                Rect {
                    x: 90,
                    y: 5,
                    w: 20,
                    h: 10
                }
            ),
            SourceKind::X11
        );
        assert_eq!(
            choose_source(
                Some(&probe),
                Rect {
                    x: -1,
                    y: 5,
                    w: 2,
                    h: 2
                }
            ),
            SourceKind::X11
        );
        assert_eq!(
            choose_source(
                Some(&probe),
                Rect {
                    x: 1,
                    y: 1,
                    w: 0,
                    h: 2
                }
            ),
            SourceKind::X11
        );
    }

    #[test]
    fn screencopy_frames_crop_the_probe_geometry_and_reject_drift() {
        let frame = Image {
            width: 3,
            height: 3,
            rgba: (0..9u8).flat_map(|v| [v, v, v, 255]).collect(),
        };
        let rect = Rect {
            x: 1,
            y: 1,
            w: 2,
            h: 2,
        };
        let cropped = crop_frame(frame.clone(), (3, 3), rect).expect("crop");
        assert_eq!((cropped.width, cropped.height), (2, 2));
        assert_eq!(&cropped.rgba[..4], &[4, 4, 4, 255]);
        let error = match crop_frame(frame, (4, 3), rect) {
            Ok(_) => panic!("geometry drift must be rejected"),
            Err(error) => error,
        };
        assert!(error.contains("geometry changed"), "{error}");
    }

    #[test]
    fn fast_writer_receives_every_frame_in_capture_order() {
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(false);
        let stats = run(
            counter(Duration::from_millis(5)),
            &mut sink,
            100,
            Duration::from_millis(150),
            &stop,
        )
        .expect("recording");
        assert!(stats.written >= 5, "{stats:?}");
        assert_eq!(stats.captured, stats.written, "{stats:?}");
        assert_eq!(stats.written as usize, sink.seen.len());
        assert!(
            sink.seen.windows(2).all(|w| w[1] == w[0].wrapping_add(1)),
            "out of order: {:?}",
            sink.seen
        );
    }

    #[test]
    fn slow_writer_drops_ticks_without_wasting_captures() {
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::from_millis(40),
        };
        let stop = AtomicBool::new(false);
        let stats = run(
            counter(Duration::ZERO),
            &mut sink,
            200,
            Duration::from_millis(400),
            &stop,
        )
        .expect("recording");
        assert!(stats.dropped > 0, "{stats:?}");
        assert!(stats.dropped > stats.captured, "{stats:?}");
        // A capture only happens when the slot is free, so none is grabbed just to be discarded.
        assert_eq!(stats.captured, stats.written, "{stats:?}");
        assert!(
            stats.written < 80,
            "400 ms at 200 fps is 80 ticks: {stats:?}"
        );
        assert!(
            sink.seen.windows(2).all(|w| w[1] == w[0].wrapping_add(1)),
            "captures must be contiguous when none are wasted: {:?}",
            sink.seen
        );
    }

    #[test]
    fn no_capture_is_attempted_while_the_slot_is_full() {
        // The wall has room for 20 captures; 300 ms at 200 fps is 60 ticks, all of which the
        // old capture-then-send loop would spend even though the slow writer rejects most.
        struct Limited {
            left: std::cell::Cell<u8>,
        }
        impl FrameSource for Limited {
            fn next_frame(&mut self) -> Result<Image, String> {
                let left = self.left.get();
                assert!(left > 0, "capture attempted while the writer slot was full");
                self.left.set(left - 1);
                Ok(Image {
                    width: 1,
                    height: 1,
                    rgba: vec![left, 0, 0, 255],
                })
            }
        }
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::from_millis(30),
        };
        let stop = AtomicBool::new(false);
        let stats = run(
            || {
                Ok(Limited {
                    left: std::cell::Cell::new(20),
                })
            },
            &mut sink,
            200,
            Duration::from_millis(300),
            &stop,
        )
        .expect("recording");
        assert!(stats.captured <= 20, "{stats:?}");
        assert!(stats.dropped > 0, "{stats:?}");
        assert_eq!(stats.captured, stats.written, "{stats:?}");
    }

    #[test]
    fn final_frame_is_flushed_when_recording_ends() {
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(false);
        let stats = run(
            counter(Duration::ZERO),
            &mut sink,
            50,
            Duration::from_millis(100),
            &stop,
        )
        .expect("recording");
        assert!(stats.written >= 3, "{stats:?}");
        assert_eq!(stats.captured, stats.written, "{stats:?}");
        assert_eq!(stats.written as usize, sink.seen.len());
    }

    #[test]
    fn stop_flag_ends_recording_before_the_first_frame() {
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(true);
        let stats = run(
            counter(Duration::ZERO),
            &mut sink,
            30,
            Duration::from_secs(10),
            &stop,
        )
        .expect("stop");
        assert_eq!(stats, Stats::default());
        assert_eq!(sink.seen, []);
    }

    #[test]
    fn duration_bounds_the_recording() {
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        run(
            counter(Duration::ZERO),
            &mut sink,
            60,
            Duration::from_millis(100),
            &stop,
        )
        .expect("recording");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn source_failure_is_reported_not_swallowed() {
        struct Broken;
        impl FrameSource for Broken {
            fn next_frame(&mut self) -> Result<Image, String> {
                Err("capture rectangle offscreen".into())
            }
        }
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(false);
        let error = run(|| Ok(Broken), &mut sink, 30, Duration::from_secs(5), &stop).unwrap_err();
        assert_eq!(error, "capture rectangle offscreen");
    }

    #[test]
    fn factory_failure_is_reported() {
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(false);
        let error = run(
            || Err::<Counter, _>("no X connection".to_owned()),
            &mut sink,
            30,
            Duration::from_secs(5),
            &stop,
        )
        .unwrap_err();
        assert_eq!(error, "no X connection");
    }

    #[test]
    fn writer_failure_stops_capture_promptly() {
        struct Full;
        impl Write for Full {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("pipe closed"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let error = run(
            counter(Duration::from_millis(2)),
            &mut Full,
            100,
            Duration::from_secs(30),
            &stop,
        )
        .unwrap_err();
        assert!(error.contains("pipe closed"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn mp4_webm_and_gif_use_their_codecs() {
        let mp4 = encoder_args("mp4", 30, (1920, 1080), None)
            .unwrap()
            .join(" ");
        assert!(
            mp4.contains("-video_size 1920x1080")
                && mp4.contains("libx264")
                && mp4.contains("yuv420p")
        );
        assert!(
            mp4.ends_with("-an -c:v libx264 -preset ultrafast -crf 20 -pix_fmt yuv420p"),
            "{mp4}"
        );
        let webm = encoder_args("webm", 30, (640, 480), None)
            .unwrap()
            .join(" ");
        assert!(webm.contains("libvpx-vp9") && webm.contains("realtime"));
        let gif = encoder_args("gif", 15, (640, 480), None).unwrap().join(" ");
        assert!(gif.contains("palettegen") && gif.contains("-framerate 15"));
        assert!(!gif.contains("libx264"));
    }

    #[test]
    fn audio_source_is_opt_in_and_stops_with_video() {
        let off = encoder_args("mp4", 30, (64, 64), None).unwrap();
        assert!(off.contains(&"-an".to_owned()));
        let on = encoder_args("mp4", 30, (64, 64), Some("alsa_output.monitor")).unwrap();
        assert!(!on.contains(&"-an".to_owned()));
        assert!(on.windows(2).any(|w| w == ["-i", "alsa_output.monitor"]));
        assert!(on.contains(&"-shortest".to_owned()));
    }

    #[test]
    fn unknown_format_is_rejected_before_encoding() {
        assert!(encoder_args("avi", 30, (64, 64), None).is_err());
    }

    #[test]
    fn permit_guard_restores_on_full_disconnect_and_panic() {
        let permits = Arc::new(AtomicUsize::new(1));
        // Disconnected-style early break: the guard drops while still armed.
        {
            let Some(_guard) = PermitGuard::take(&permits) else {
                panic!("free slot expected");
            };
            assert_eq!(permits.load(Ordering::SeqCst), 0);
        }
        assert_eq!(permits.load(Ordering::SeqCst), 1);
        // Full-style path uses the same restore.
        {
            let Some(_guard) = PermitGuard::take(&permits) else {
                panic!("free slot expected");
            };
        }
        assert_eq!(permits.load(Ordering::SeqCst), 1);
        // Successful send leaves the slot with the writer until it receives the frame.
        {
            let Some(guard) = PermitGuard::take(&permits) else {
                panic!("free slot expected");
            };
            guard.disarm();
        }
        assert_eq!(permits.load(Ordering::SeqCst), 0);
        // A panic in next_frame unwinds through the armed guard and restores the slot.
        permits.store(1, Ordering::SeqCst);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Some(_guard) = PermitGuard::take(&permits) else {
                panic!("free slot expected");
            };
            panic!("capture failed");
        }));
        assert!(result.is_err());
        assert_eq!(permits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn missing_ffmpeg_spawn_error_keeps_the_exact_degrade_message() {
        let missing = std::io::Error::new(std::io::ErrorKind::NotFound, "ffmpeg");
        assert_eq!(
            ffmpeg_spawn_error(&missing),
            "screen recording needs ffmpeg on PATH (not found); screenshots work without it"
        );
        // No preflight process: the real spawn alone decides availability.
        assert!(ffmpeg_available());
        let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "ffmpeg");
        assert!(ffmpeg_spawn_error(&denied).starts_with("ffmpeg unavailable:"));
    }
}
