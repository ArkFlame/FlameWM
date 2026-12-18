//! Quick-look text and metadata for the non-modal preview panel. Only the first bytes of a file
//! are read, so a preview costs the same for a 1 KB note and a 10 GB log.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

use crate::Entry;
use crate::thumbs::{self, ImageRender};

/// Lines shown in the preview.
pub const PREVIEW_LINES: usize = 60;
/// Characters kept per shown line.
pub const PREVIEW_COLS: usize = 160;
/// Bytes read from a file at most.
pub const READ_LIMIT: u64 = 16 * 1024;
/// Longest edge of a Quick Look image in pixels. A 512 square is 1 MiB of RGBA.
const IMAGE_EDGE: u32 = 512;
/// Bytes read between cancellation checks.
const READ_CHUNK: usize = 4 * 1024;

/// Preview content delivered to the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preview {
    Text(Vec<String>),
    /// A decoded image, already fitted inside the Quick Look image edge, kept by shared handle
    /// so the projection can rebind it without copying the pixels.
    Image {
        width: u32,
        height: u32,
        pixels: Arc<Vec<u8>>,
    },
    /// The first chunk contained a NUL byte; the panel shows metadata and "binary file".
    Binary,
    /// Nothing readable to show (a folder, a special file or an unreadable path).
    Unavailable,
}

/// Loads the preview, checking `cancelled` before opening and between chunks of the bounded read.
/// Returns the preview and the number of bytes read, which is the work done. Only regular files
/// are read, so a FIFO or device cannot stall the loader.
#[must_use]
pub fn load_with(path: &Path, cancelled: &dyn Fn() -> bool) -> (Preview, usize) {
    if cancelled() {
        return (Preview::Unavailable, 0);
    }
    if !fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        return (Preview::Unavailable, 0);
    }
    // Non-blocking open (Linux O_NONBLOCK, same value as `thumbs::open_source`): a path swapped for a
    // FIFO after the stat above must not park the single preview thread in `open`. The `is_file`
    // check on the handle below then rejects it.
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(0o4000)
        .open(path)
    else {
        return (Preview::Unavailable, 0);
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return (Preview::Unavailable, 0);
    }
    let mut reader = file.take(READ_LIMIT);
    let mut bytes = Vec::with_capacity(READ_LIMIT as usize);
    let mut chunk = [0_u8; READ_CHUNK];
    loop {
        if cancelled() {
            return (Preview::Unavailable, bytes.len());
        }
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => bytes.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return (Preview::Unavailable, bytes.len()),
        }
    }
    let read = bytes.len();
    let preview = if bytes.contains(&0) {
        Preview::Binary
    } else {
        Preview::Text(text_lines(&bytes))
    };
    (preview, read)
}

/// Lines of `bytes`, lossily decoded after the read is capped at [`READ_LIMIT`].
#[must_use]
pub fn text_lines(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .take(PREVIEW_LINES)
        .map(|line| line.chars().take(PREVIEW_COLS).collect())
        .collect()
}

/// One preview request: the generation it was issued under, and the entry to load.
type Request = (u64, Entry);
/// A finished load: the generation, the entry and the content.
pub type Answer = (u64, Entry, Preview);

/// Window side of the preview loader. Each request gets a new generation; the worker abandons a
/// load whose generation is no longer the latest, and the window ignores any answer that is not
/// for the entry it is waiting for. Opening the preview therefore never blocks the UI thread.
pub struct Loader {
    requests: Sender<Request>,
    latest: Arc<AtomicU64>,
    generation: u64,
    pending: Option<Entry>,
}

/// Worker side of the preview loader.
pub struct Job {
    requests: Receiver<Request>,
    latest: Arc<AtomicU64>,
}

impl std::fmt::Debug for Loader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Loader")
            .field("generation", &self.generation)
            .field("pending", &self.pending)
            .finish_non_exhaustive()
    }
}

/// A connected loader and job. The job runs on its own thread via [`Job::run`].
#[must_use]
pub fn channel() -> (Loader, Job) {
    let (requests, receiver) = mpsc::channel();
    let latest = Arc::new(AtomicU64::new(0));
    (
        Loader {
            requests,
            latest: Arc::clone(&latest),
            generation: 0,
            pending: None,
        },
        Job {
            requests: receiver,
            latest,
        },
    )
}

impl Default for Loader {
    /// A loader whose requests go nowhere; used until the window connects its worker.
    fn default() -> Self {
        channel().0
    }
}

impl Loader {
    /// Asks for the preview of `entry`; `None` clears it. Supersedes any earlier request, and an
    /// identical pending request is not issued again. Returns whether the request changed anything.
    pub fn request(&mut self, entry: Option<&Entry>) -> bool {
        if self.pending.as_ref() == entry {
            return false;
        }
        self.generation += 1;
        self.latest.store(self.generation, Ordering::Release);
        self.pending = entry.cloned();
        if let Some(entry) = entry {
            // A dropped job only means no preview will arrive; the window keeps running.
            let _ = self.requests.send((self.generation, entry.clone()));
        }
        true
    }

    /// Accepts a finished load only when it answers the newest request for `entry`.
    pub fn accept(&mut self, generation: u64, entry: &Entry) -> bool {
        if generation == self.generation && self.pending.as_ref() == Some(entry) {
            self.pending = None;
            return true;
        }
        false
    }
}

impl Job {
    /// Serves requests until the window drops its loader. Queued requests are coalesced: only the
    /// newest is loaded. `deliver` receives each finished load that is still the latest.
    pub fn run(self, mut deliver: impl FnMut(Answer)) {
        while let Ok((mut generation, mut entry)) = self.requests.recv() {
            while let Ok((next, next_entry)) = self.requests.try_recv() {
                generation = next;
                entry = next_entry;
            }
            let latest = &self.latest;
            let mut superseded = || latest.load(Ordering::Acquire) != generation;
            let path = entry.path.clone();
            // An image entry gets a bounded, cancellable decode first; a non-image or a failed
            // decode keeps the existing text/binary/metadata preview so the panel never blanks.
            let image = thumbs::render_image_while(&path, IMAGE_EDGE, &mut superseded);
            let preview = match image {
                ImageRender::Ready(image) => Preview::Image {
                    width: image.width,
                    height: image.height,
                    pixels: Arc::new(image.pixels),
                },
                // Closed or superseded while decoding: no text retry.
                ImageRender::Cancelled => Preview::Unavailable,
                ImageRender::None => load_with(&path, &superseded).0,
            };
            if superseded() {
                continue;
            }
            deliver((generation, entry, preview));
        }
    }
}

/// Panel state owned by the window model: open flag, target entry, shown content and loader.
#[derive(Debug, Default)]
pub struct PreviewState {
    pub open: bool,
    pub target: Option<Entry>,
    pub content: Option<(Entry, Preview)>,
    pub loader: Loader,
}

impl PreviewState {
    /// Closes the panel and cancels any in-flight read with a new generation.
    pub fn close(&mut self) {
        self.open = false;
        self.target = None;
        self.content = None;
        self.loader.request(None);
    }

    /// Shows `entry`. A directory opens metadata-only; a file clears the previous content at once
    /// and asks the worker for its bounded text.
    pub fn show(&mut self, entry: Entry) {
        self.open = true;
        self.content = None;
        self.target = Some(entry.clone());
        if entry.directory {
            self.loader.request(None);
            self.content = Some((entry, Preview::Unavailable));
        } else {
            self.loader.request(Some(&entry));
        }
    }

    /// Keeps the panel in step with the current selection: reload on a new entry, clear on loss.
    pub fn sync(&mut self, selected: Option<Entry>) {
        if !self.open {
            return;
        }
        let Some(entry) = selected else {
            self.close();
            return;
        };
        if self
            .target
            .as_ref()
            .is_some_and(|target| target.path == entry.path)
        {
            self.target = Some(entry);
        } else {
            self.show(entry);
        }
    }

    /// Accepts a worker answer only for the entry currently targeted and the newest request.
    pub fn accept(&mut self, generation: u64, entry: Entry, content: Preview) {
        let targeted = self
            .target
            .as_ref()
            .is_some_and(|target| target.path == entry.path);
        if !(self.open && targeted) {
            return;
        }
        if self.loader.accept(generation, &entry) {
            self.content = Some((entry, content));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_file(tag: &str, body: &[u8]) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("explorer-preview-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.txt");
        std::fs::write(&file, body).unwrap();
        (dir, file)
    }

    #[test]
    fn bounds_lines_and_characters() {
        let body: String = (0..100)
            .map(|i| format!("{i} {}\n", "x".repeat(200)))
            .collect();
        let lines = text_lines(body.as_bytes());
        assert_eq!(lines.len(), PREVIEW_LINES);
        assert!(
            lines
                .iter()
                .all(|line| line.chars().count() <= PREVIEW_COLS)
        );
        assert_eq!(lines[0].chars().count(), PREVIEW_COLS);
    }

    #[test]
    fn binary_detection_rejects_nul() {
        let (dir, file) = scratch_file("binary", b"ab\0cd");
        let (preview, _) = load_with(&file, &|| false);
        assert_eq!(preview, Preview::Binary);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_utf8_is_decoded_lossily() {
        let (dir, file) = scratch_file("lossy", &[0xff, b'a', b'\n', b'b', 0xfe]);
        let (preview, _) = load_with(&file, &|| false);
        assert_eq!(
            preview,
            Preview::Text(vec!["\u{FFFD}a".to_owned(), "b\u{FFFD}".to_owned()])
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn read_work_is_bounded_by_the_limit() {
        let (dir, file) = scratch_file("bounded", &vec![b'a'; 100 * 1024]);
        let (_, read) = load_with(&file, &|| false);
        assert_eq!(read, READ_LIMIT as usize);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stale_generation_is_rejected() {
        let a = Entry::new(
            std::path::PathBuf::from("/tmp/a.txt"),
            "a.txt".into(),
            false,
            false,
            1,
            None,
        );
        let b = Entry::new(
            std::path::PathBuf::from("/tmp/b.txt"),
            "b.txt".into(),
            false,
            false,
            1,
            None,
        );
        let (mut loader, _job) = channel();
        assert!(loader.request(Some(&a)));
        let old_generation = loader.generation;
        assert!(loader.request(Some(&b)));
        assert!(!loader.accept(old_generation, &a));
        let new_generation = loader.generation;
        assert!(loader.accept(new_generation, &b));
    }

    #[test]
    fn directory_and_special_file_are_refused() {
        let dir =
            std::env::temp_dir().join(format!("explorer-preview-refused-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load_with(&dir, &|| false).0, Preview::Unavailable);
        let special = Path::new("/dev/null");
        if special.exists() {
            assert_eq!(load_with(special, &|| false).0, Preview::Unavailable);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cancellation_stops_before_opening() {
        let (dir, file) = scratch_file("cancel", &vec![b'a'; 100 * 1024]);
        let (preview, read) = load_with(&file, &|| true);
        assert_eq!(preview, Preview::Unavailable);
        assert_eq!(read, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sync_clears_content_before_a_new_answer() {
        let a = Entry::new(
            std::path::PathBuf::from("/tmp/a.txt"),
            "a.txt".into(),
            false,
            false,
            1,
            None,
        );
        let b = Entry::new(
            std::path::PathBuf::from("/tmp/b.txt"),
            "b.txt".into(),
            false,
            false,
            1,
            None,
        );
        let mut state = PreviewState::default();
        state.show(a.clone());
        state.content = Some((a.clone(), Preview::Text(vec!["old".into()])));
        state.sync(Some(b.clone()));
        assert!(state.open);
        assert_eq!(state.target.as_ref().map(|e| &e.path), Some(&b.path));
        assert!(state.content.is_none());
        state.sync(None);
        assert!(!state.open);
        assert!(state.content.is_none());
    }
}
