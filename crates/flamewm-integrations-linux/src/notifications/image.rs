//! Notification image hint validation, decoding and icon downscaling.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Weak, mpsc};

use dbus::arg::{ArgType, Iter};

use super::*;

/// Image hint caps, checked from the `(iiibiiay)` header before any pixel bytes are read.
/// Rejects non-8-bit or non RGB/RGBA data, edges over `MAX_IMAGE_EDGE`, a rowstride or byte
/// count that does not match the declared size, and payloads over `MAX_IMAGE_BYTES`.
#[must_use]
pub fn image_data_within_caps(
    width: i32,
    height: i32,
    rowstride: i32,
    bits_per_sample: i32,
    channels: i32,
    byte_len: usize,
) -> bool {
    if !(1..=MAX_IMAGE_EDGE).contains(&width) || !(1..=MAX_IMAGE_EDGE).contains(&height) {
        return false;
    }
    if bits_per_sample != 8 || !matches!(channels, 3 | 4) {
        return false;
    }
    let (Ok(width), Ok(height), Ok(stride)) = (
        usize::try_from(width),
        usize::try_from(height),
        usize::try_from(rowstride),
    ) else {
        return false;
    };
    let min_stride = width * usize::try_from(channels).unwrap_or(4);
    stride >= min_stride && byte_len <= MAX_IMAGE_BYTES && byte_len == stride.saturating_mul(height)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RawImage<B> {
    width: u32,
    height: u32,
    channels: usize,
    stride: usize,
    bytes: B,
}

impl<'a> RawImage<&'a [u8]> {
    /// Validates the header and borrows the fixed byte array without materializing its items.
    pub(super) fn read(value: &mut Iter<'a>) -> Option<Self> {
        if value.signature() != "(iiibiiay)" {
            return None;
        }
        let mut fields = value.recurse(ArgType::Struct)?;
        let width = fields.read::<i32>().ok()?;
        let height = fields.read::<i32>().ok()?;
        let stride = fields.read::<i32>().ok()?;
        let _alpha = fields.read::<bool>().ok()?;
        let bits = fields.read::<i32>().ok()?;
        let channels = fields.read::<i32>().ok()?;
        let bytes = fields.get::<&[u8]>()?;
        image_data_within_caps(width, height, stride, bits, channels, bytes.len()).then_some(Self {
            width: width as u32,
            height: height as u32,
            channels: channels as usize,
            stride: stride as usize,
            bytes,
        })
    }
}

impl<B: AsRef<[u8]>> RawImage<B> {
    pub(super) fn decode(self) -> Option<NotificationImage> {
        downscale_to_icon(
            self.width,
            self.height,
            self.channels,
            self.stride,
            self.bytes.as_ref(),
        )
    }
}

const MAX_IMAGE_JOBS: usize = 8;
const MAX_IMAGE_JOBS_PER_SENDER: usize = 2;
/// A job still outstanding this long after its submission is given up for polling purposes: it no
/// longer keeps the reactor on the ramped image poll, so a hung or queued-behind-hung decode cannot
/// hold a wake forever. It still counts against the job limits, and its result is still
/// applied if it arrives later.
const IMAGE_JOB_GIVE_UP: Duration = Duration::from_secs(2);

/// Re-check interval for the newest outstanding job, given how long ago it was submitted. Ramps
/// from `IMAGE_POLL_FAST` to `IMAGE_POLL_MEDIUM` to `IMAGE_POLL_SLOW` (see `notifications.rs`).
fn image_poll_interval(age: Duration) -> Duration {
    if age < IMAGE_POLL_FAST_UNTIL {
        IMAGE_POLL_FAST
    } else if age < IMAGE_POLL_MEDIUM_UNTIL {
        IMAGE_POLL_MEDIUM
    } else {
        IMAGE_POLL_SLOW
    }
}

struct ImageJob {
    id: u32,
    ticket: Weak<()>,
    sender: Option<String>,
    /// `image-data` already downscaled to icon size on the submitting thread: the nearest-neighbour
    /// sample reads only about 48 x 48 source pixels, far less than copying the raw bytes (up to 1 MiB)
    /// across the channel.
    image: Option<NotificationImage>,
    path: Option<String>,
}

struct ImageResult {
    id: u32,
    ticket: Weak<()>,
    sender: Option<String>,
    image: Option<NotificationImage>,
}

/// Read end of the decode wake pipe. The reactor registration that receives it owns it, so the
/// descriptor stays open exactly as long as that registration: the reactor never polls a closed or
/// reused fd. Dropping it closes the fd, which the registration does only when it returns `Remove`.
pub struct ImageWake(UnixStream);

impl ImageWake {
    /// The descriptor to register with the reactor.
    #[must_use]
    pub fn fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }

    /// Reads every pending wake byte until `WouldBlock`. Returns false when the pipe is dead
    /// (EOF or a hard error), so the caller unregisters it instead of spinning on it.
    pub fn drain(&mut self) -> bool {
        let mut buf = [0_u8; 64];
        loop {
            match self.0.read(&mut buf) {
                Ok(0) => return false,
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => return true,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
    }
}

#[derive(Default)]
pub(super) struct ImageWorker {
    channels: Option<(mpsc::SyncSender<ImageJob>, mpsc::Receiver<ImageResult>)>,
    // Includes results not yet consumed; keys disappear when the last job finishes.
    pending: BTreeMap<Option<String>, usize>,
    // Submission time of each outstanding job, oldest first. The worker is one FIFO thread, so
    // results arrive in this order and each consumed result pops the front. Empty exactly when
    // `pending` is empty.
    submitted: VecDeque<Instant>,
    // Wake pair. The decode thread writes one byte after each finished result is sent, so the
    // reactor reads the fd instead of polling. Created once per worker, not per thread: a respawned
    // thread writes to a clone of the same writer. The reader leaves the worker once, via `take_wake`.
    wake_reader: Option<UnixStream>,
    wake_writer: Option<UnixStream>,
}

impl ImageWorker {
    /// Builds the worker with its wake pair already open, so the shell can register the reader
    /// at startup, before the first decode is submitted.
    pub(super) fn new() -> Self {
        let mut worker = Self::default();
        worker.ensure_wake();
        worker
    }

    /// Opens the wake pair if it is missing. Both ends are nonblocking; `UnixStream::pair` and
    /// `try_clone` set close-on-exec on Linux. A failed pair leaves the ramped poll as the fallback.
    fn ensure_wake(&mut self) {
        // The writer marks a created pair; the reader may already have been handed out.
        if self.wake_writer.is_some() {
            return;
        }
        let Ok((reader, writer)) = UnixStream::pair() else {
            return;
        };
        if reader.set_nonblocking(true).is_err() || writer.set_nonblocking(true).is_err() {
            return;
        }
        self.wake_reader = Some(reader);
        self.wake_writer = Some(writer);
    }

    /// Hands out the read end once, for the caller to register with the reactor. `None` after the
    /// first call, or when the pair could not be created.
    pub(super) fn take_wake(&mut self) -> Option<ImageWake> {
        self.wake_reader.take().map(ImageWake)
    }

    /// True while the newest outstanding job is younger than `IMAGE_JOB_GIVE_UP`. Once it is older,
    /// every outstanding job is stuck or queued behind a stuck decode, so nothing polls for it.
    pub(super) fn has_work(&self) -> bool {
        self.submitted
            .back()
            .is_some_and(|at| at.elapsed() < IMAGE_JOB_GIVE_UP)
    }

    /// Next instant the consumer should re-check for results, or `None` once `has_work` is false.
    /// The wake is ramped by the newest job's age and never later than its give-up instant, so the
    /// 2 s bound still ends polling on the same wake that observes it.
    pub(super) fn next_poll(&self, now: Instant) -> Option<Instant> {
        if !self.has_work() {
            return None;
        }
        let newest = *self.submitted.back()?;
        let interval = image_poll_interval(now.saturating_duration_since(newest));
        Some((now + interval).min(newest + IMAGE_JOB_GIVE_UP))
    }

    pub(super) fn submit(
        &mut self,
        id: u32,
        sender: Option<&str>,
        raw: Option<RawImage<&[u8]>>,
        path: Option<&str>,
    ) -> Option<Arc<()>> {
        if (raw.is_none() && path.is_none())
            || self.pending.values().sum::<usize>() >= MAX_IMAGE_JOBS
        {
            return None;
        }
        let sender = sender.map(str::to_owned);
        if self.pending.get(&sender).copied().unwrap_or(0) >= MAX_IMAGE_JOBS_PER_SENDER {
            return None;
        }
        // Retries a pair that failed at construction; a healthy worker keeps its pair across respawns.
        self.ensure_wake();
        if self.channels.is_none() {
            let (jobs, work) = mpsc::sync_channel::<ImageJob>(MAX_IMAGE_JOBS);
            let (finished, results) = mpsc::sync_channel(MAX_IMAGE_JOBS);
            // The thread owns a clone of the write end; the worker keeps the reader.
            let mut wake = self
                .wake_writer
                .as_ref()
                .and_then(|writer| writer.try_clone().ok());
            let _worker = std::thread::Builder::new()
                .name("flamewm-notification-image".to_owned())
                .spawn(move || {
                    while let Ok(job) = work.recv() {
                        let image = if job.ticket.strong_count() == 0 {
                            None
                        } else {
                            job.image
                                .or_else(|| job.path.as_deref().and_then(image_path_hint))
                        };
                        if finished
                            .send(ImageResult {
                                id: job.id,
                                ticket: job.ticket,
                                sender: job.sender,
                                image,
                            })
                            .is_err()
                        {
                            break;
                        }
                        // Sent before the byte, so the reader that wakes on it finds the result.
                        // WouldBlock means the pipe already holds a wake: the error is ignored and
                        // the worker never blocks.
                        if let Some(stream) = wake.as_mut() {
                            let _ = stream.write(&[1]);
                        }
                    }
                })
                .ok()?;
            self.channels = Some((jobs, results));
        }

        let ticket = Arc::new(());
        let image = raw.and_then(RawImage::decode);
        self.channels
            .as_ref()?
            .0
            .try_send(ImageJob {
                id,
                ticket: Arc::downgrade(&ticket),
                sender: sender.clone(),
                image,
                path: path.map(str::to_owned),
            })
            .ok()?;
        *self.pending.entry(sender).or_default() += 1;
        self.submitted.push_back(Instant::now());
        Some(ticket)
    }

    pub(super) fn apply_ready(
        &mut self,
        notifications: &mut BTreeMap<u32, Notification>,
        updates: &mut VecDeque<NotificationUiUpdate>,
    ) {
        let Some((_, results)) = &self.channels else {
            return;
        };
        loop {
            let result = match results.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.channels = None;
                    self.pending.clear();
                    self.submitted.clear();
                    break;
                }
            };
            self.submitted.pop_front();
            if let Some(count) = self.pending.get_mut(&result.sender) {
                *count -= 1;
                if *count == 0 {
                    self.pending.remove(&result.sender);
                }
            }
            let Some(active) = notifications.get_mut(&result.id) else {
                continue;
            };
            if active
                .image_ticket
                .as_ref()
                .is_none_or(|ticket| result.ticket.as_ptr() != Arc::as_ptr(ticket))
            {
                continue;
            }
            active.image_ticket = None;
            if let Some(image) = result.image {
                active.view.image = Some(image);
                let view = active.view.clone();
                push_update(updates, notifications, NotificationUiUpdate::Upsert(view));
            }
        }
    }
}

#[cfg(test)]
mod worker_tests {
    use super::*;

    #[test]
    fn worker_decodes_and_bounds_outstanding_jobs_per_sender() {
        let mut worker = ImageWorker::default();
        let raw = RawImage {
            width: 1,
            height: 1,
            stride: 4,
            channels: 4,
            bytes: &[1, 2, 3, 255][..],
        };
        let ticket = worker.submit(1, Some(":1.10"), Some(raw), None).unwrap();
        let second = worker.submit(2, Some(":1.10"), Some(raw), None).unwrap();
        assert!(worker.submit(3, Some(":1.10"), Some(raw), None).is_none());
        let other = worker.submit(4, Some(":1.11"), Some(raw), None).unwrap();

        let (_, results) = worker.channels.as_ref().unwrap();
        let result = results.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(result.id, 1);
        assert_eq!(&result.image.unwrap().rgba[..], &[1u8, 2, 3, 255]);
        assert_eq!(result.ticket.as_ptr(), Arc::as_ptr(&ticket));
        drop((second, other));
    }

    #[test]
    fn stale_result_does_not_replace_the_current_image_or_leave_sender_state() {
        let (jobs, _) = mpsc::sync_channel(1);
        let (finished, results) = mpsc::channel();
        let mut worker = ImageWorker {
            channels: Some((jobs, results)),
            pending: BTreeMap::from([(None, 2)]),
            submitted: VecDeque::from([Instant::now(), Instant::now()]),
            ..ImageWorker::default()
        };
        let stale = Arc::new(());
        let current = Arc::new(());
        let mut notifications = BTreeMap::from([(
            1,
            Notification {
                view: NotificationView {
                    id: 1,
                    app_name: String::new(),
                    app_key: None,
                    summary: String::new(),
                    body: String::new(),
                    urgency: NotificationUrgency::Normal,
                    progress: None,
                    actions: Vec::new(),
                    default_action: false,
                    icon_name: None,
                    image: None,
                },
                sender: None,
                image_ticket: Some(Arc::clone(&current)),
                expires_at: None,
                resident: false,
                received_at_ms: 0,
            },
        )]);
        let mut updates = VecDeque::new();
        let result = |ticket: &Arc<()>| ImageResult {
            id: 1,
            sender: None,
            ticket: Arc::downgrade(ticket),
            image: Some(NotificationImage {
                width: 1,
                height: 1,
                rgba: vec![1, 2, 3, 255].into(),
            }),
        };
        finished.send(result(&stale)).ok().unwrap();
        worker.apply_ready(&mut notifications, &mut updates);
        assert_eq!(updates.len(), 0);
        assert!(worker.has_work());

        finished.send(result(&current)).ok().unwrap();
        worker.apply_ready(&mut notifications, &mut updates);
        assert!(!worker.has_work());
        assert!(
            matches!(updates.front(), Some(NotificationUiUpdate::Upsert(view)) if view.image.is_some())
        );
    }
}

#[cfg(test)]
mod poll_interval_tests {
    use super::*;

    #[test]
    fn image_poll_interval_ramps_at_exact_boundaries() {
        assert_eq!(image_poll_interval(Duration::ZERO), IMAGE_POLL_FAST);
        assert_eq!(
            image_poll_interval(
                IMAGE_POLL_FAST_UNTIL
                    .checked_sub(Duration::from_nanos(1))
                    .expect("fast poll boundary exceeds 1ns")
            ),
            IMAGE_POLL_FAST
        );
        assert_eq!(
            image_poll_interval(IMAGE_POLL_FAST_UNTIL),
            IMAGE_POLL_MEDIUM
        );
        assert_eq!(
            image_poll_interval(
                IMAGE_POLL_MEDIUM_UNTIL
                    .checked_sub(Duration::from_nanos(1))
                    .expect("medium poll boundary exceeds 1ns")
            ),
            IMAGE_POLL_MEDIUM
        );
        assert_eq!(
            image_poll_interval(IMAGE_POLL_MEDIUM_UNTIL),
            IMAGE_POLL_SLOW
        );
        assert_eq!(image_poll_interval(IMAGE_JOB_GIVE_UP), IMAGE_POLL_SLOW);
    }
}

#[cfg(test)]
mod path_symlink_tests {
    use super::*;

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
            }
        }
        !crc
    }

    fn chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
        out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }

    /// Stored-deflate 1x1 opaque RGBA PNG.
    fn one_pixel_png() -> Vec<u8> {
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::none());
        std::io::Write::write_all(&mut encoder, &[0, 0x80, 0x80, 0x80, 0xff]).unwrap();
        let idat = encoder.finish().unwrap();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        chunk(&mut out, *b"IHDR", &ihdr);
        chunk(&mut out, *b"IDAT", &idat);
        chunk(&mut out, *b"IEND", &[]);
        out
    }

    #[test]
    fn symlinked_png_decodes_while_fifo_dir_and_dangling_links_are_refused() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-nf-image-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let target = dir.join("target.png");
        std::fs::write(&target, one_pixel_png()).unwrap();
        let link = dir.join("linked.png");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let image =
            image_path_hint(link.to_str().unwrap()).expect("symlink to regular png decodes");
        assert_eq!((image.width, image.height), (1, 1));

        let fifo = dir.join("fifo-target.png");
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            fifo.as_path(),
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        )
        .unwrap();
        let fifo_link = dir.join("fifo-link.png");
        std::os::unix::fs::symlink(&fifo, &fifo_link).unwrap();
        assert!(
            image_path_hint(fifo_link.to_str().unwrap()).is_none(),
            "a symlink to a FIFO is refused without blocking"
        );

        let subdir = dir.join("dir-target.png");
        std::fs::create_dir_all(&subdir).unwrap();
        let dir_link = dir.join("dir-link.png");
        std::os::unix::fs::symlink(&subdir, &dir_link).unwrap();
        assert!(
            image_path_hint(dir_link.to_str().unwrap()).is_none(),
            "a symlink to a directory is refused"
        );

        let dangling = dir.join("dangling.png");
        std::os::unix::fs::symlink(dir.join("nowhere.png"), &dangling).unwrap();
        assert!(
            image_path_hint(dangling.to_str().unwrap()).is_none(),
            "an unresolvable link fails closed"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Nearest-neighbour downscale of a validated buffer so that neither edge exceeds
/// `NOTIFICATION_ICON_EDGE`. Output is always RGBA with alpha 255 when the source has none.
#[must_use]
pub fn downscale_to_icon(
    width: u32,
    height: u32,
    channels: usize,
    rowstride: usize,
    data: &[u8],
) -> Option<NotificationImage> {
    if width == 0 || height == 0 || !(3..=4).contains(&channels) {
        return None;
    }
    let step = width.max(height).div_ceil(NOTIFICATION_ICON_EDGE).max(1);
    let out_width = width.div_ceil(step);
    let out_height = height.div_ceil(step);
    let mut rgba = Vec::with_capacity((out_width * out_height * 4) as usize);
    for out_y in 0..out_height {
        let src_y = (out_y * step) as usize;
        for out_x in 0..out_width {
            let offset = src_y * rowstride + (out_x * step) as usize * channels;
            let pixel = data.get(offset..offset + channels)?;
            rgba.extend_from_slice(&[
                pixel[0],
                pixel[1],
                pixel[2],
                if channels == 4 { pixel[3] } else { 255 },
            ]);
        }
    }
    Some(NotificationImage {
        width: out_width,
        height: out_height,
        rgba: rgba.into(),
    })
}

/// Decodes an absolute PNG `image-path` (plain path or `file://` URI) into a toast icon. The file
/// must be a regular file within `MAX_IMAGE_PATH_BYTES`, and its IHDR edges must fit
/// `MAX_IMAGE_EDGE`, before pixels are decoded. The result is downscaled once, as `image-data` is.
/// Anything else returns `None`, and the named-icon fallback applies.
pub(super) fn image_path_hint(reference: &str) -> Option<NotificationImage> {
    let reference = reference.trim();
    let path = match reference.strip_prefix("file://") {
        Some(rest) => percent_decode(rest)?,
        None => reference.to_owned(),
    };
    if !path.starts_with('/') || !path.to_ascii_lowercase().ends_with(".png") {
        return None;
    }
    // Symlinks are resolved first, so a legitimately linked icon still decodes. An unresolvable
    // path (missing, dangling, looping) or a resolved target that is not a regular file is refused.
    // O_NONBLOCK stops a FIFO swapped in after this check from blocking the worker in open(2),
    // and O_NOFOLLOW refuses a symlink swapped in at the resolved final component. The file type
    // is then checked again on the opened descriptor, so the checked object is the one that is read.
    let canonical = std::fs::canonicalize(&path).ok()?;
    if !std::fs::metadata(&canonical).ok()?.is_file() {
        return None;
    }
    let fd = rustix::fs::open(
        canonical.as_path(),
        rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::NONBLOCK
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .ok()?;
    let mut file = std::fs::File::from(fd);
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_IMAGE_PATH_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(MAX_IMAGE_PATH_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if u64::try_from(bytes.len()).ok()? > MAX_IMAGE_PATH_BYTES {
        return None;
    }
    // Edge gate (not the icon area gate). Non-PNG bytes have no header here and fail to decode.
    let (width, height) = flamewm_image_core::png::header_size(&bytes)?;
    if width == 0 || height == 0 || i64::from(width.max(height)) > i64::from(MAX_IMAGE_EDGE) {
        return None;
    }
    let decoded = flamewm_image_core::png::decode(&bytes).ok()?;
    let stride = usize::try_from(decoded.width).ok()?.checked_mul(4)?;
    downscale_to_icon(decoded.width, decoded.height, 4, stride, &decoded.pixels)
}

/// Decodes `%XX` escapes of a `file://` URI path. Malformed escapes or non-UTF-8 results are
/// rejected.
pub(super) fn percent_decode(text: &str) -> Option<String> {
    String::from_utf8(flamewm_api::uri::percent_decode_bytes(text.as_bytes())?).ok()
}
