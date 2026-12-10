//! Quick-look content for the preview overlay. Only the first bytes of a text file are read, so a
//! preview costs the same for a 1 KB note and a 10 GB log.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

use crate::index::Entry;

/// Lines shown in the preview.
pub const PREVIEW_LINES: usize = 60;
const READ_LIMIT: u64 = 16 * 1024;
/// Bytes read between cancellation checks.
const READ_CHUNK: usize = 4 * 1024;
/// `O_NONBLOCK` on Linux: opening a FIFO or device returns at once instead of waiting for a peer.
const O_NONBLOCK: i32 = 0o4000;
const TEXT_EXTENSIONS: [&str; 24] = [
    "txt", "md", "log", "csv", "json", "toml", "yaml", "yml", "xml", "html", "css", "js", "jsx",
    "ts", "tsx", "rs", "py", "go", "sh", "sql", "conf", "ini", "env", "rst",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preview {
    Text(Vec<String>),
    /// Nothing readable to show; the overlay shows the type mark and the name.
    Unavailable,
}

fn is_text(entry: &Entry) -> bool {
    !entry.is_dir
        && entry
            .extension()
            .is_some_and(|ext| TEXT_EXTENSIONS.contains(&ext))
}

/// Loads the preview, checking `cancelled` before opening and between chunks of the bounded read.
/// Returns the preview and the number of bytes read, which is the work done. The open is
/// non-blocking and only regular files are read, so a FIFO named `notes.txt` cannot stall the loader.
#[must_use]
pub fn load_with(entry: &Entry, cancelled: &dyn Fn() -> bool) -> (Preview, usize) {
    if !is_text(entry) || cancelled() {
        return (Preview::Unavailable, 0);
    }
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(Path::new(&*entry.path))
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
    let preview = text_lines(&bytes).map_or(Preview::Unavailable, Preview::Text);
    (preview, read)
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
            let superseded = || latest.load(Ordering::Acquire) != generation;
            let (preview, _) = load_with(&entry, &superseded);
            if superseded() {
                continue;
            }
            deliver((generation, entry, preview));
        }
    }
}

/// Lines of `bytes` when it is text without NUL bytes. A read that ended inside a multi-byte
/// character keeps the valid prefix; invalid bytes in the middle reject the file.
#[must_use]
pub fn text_lines(bytes: &[u8]) -> Option<Vec<String>> {
    if bytes.contains(&0) {
        return None;
    }
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            // Keep the valid prefix; the read may have ended inside a character.
            if error.error_len().is_some() {
                return None;
            }
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?
        }
    };
    Some(
        text.lines()
            .take(PREVIEW_LINES)
            .map(|line| line.chars().take(160).collect())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_text_extensions_case_insensitively() {
        assert!(is_text(&Entry::new("Notes.MD".into(), false, 0, 0)));
        assert!(!is_text(&Entry::new("image.png".into(), false, 0, 0)));
        assert!(!is_text(&Entry::new(".md".into(), false, 0, 0)));
    }

    #[test]
    fn text_lines_limits_lines_and_rejects_binary() {
        let body: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let lines = text_lines(body.as_bytes()).unwrap();
        assert_eq!(lines.len(), PREVIEW_LINES);
        assert_eq!(lines[0], "line 0");
        assert!(text_lines(b"ab\0cd").is_none());
    }

    #[test]
    fn text_lines_keeps_valid_prefix_of_cut_utf8() {
        let mut bytes = "héllo".as_bytes().to_vec();
        bytes.truncate(2);
        assert_eq!(text_lines(&bytes), Some(vec!["h".to_owned()]));
    }

    #[test]
    fn load_reads_text_and_skips_directories() {
        let dir = std::env::temp_dir().join(format!("finder-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("todo.txt");
        std::fs::write(&file, "first\nsecond\n").unwrap();
        assert_eq!(
            load_with(&crate::index::stat(&file).unwrap(), &|| false).0,
            Preview::Text(vec!["first".to_owned(), "second".to_owned()])
        );
        let folder = Entry::new(dir.to_string_lossy().into_owned(), true, 0, 0);
        assert_eq!(load_with(&folder, &|| false).0, Preview::Unavailable);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch_file(tag: &str, body: &[u8]) -> (std::path::PathBuf, Entry) {
        let dir = std::env::temp_dir().join(format!("finder-preview-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("big.txt");
        std::fs::write(&file, body).unwrap();
        let entry = crate::index::stat(&file).unwrap();
        (dir, entry)
    }

    #[test]
    fn read_work_is_bounded_by_the_limit() {
        let (dir, entry) = scratch_file("bounded", &vec![b'a'; 100 * 1024]);
        let (_, read) = load_with(&entry, &|| false);
        assert_eq!(read, READ_LIMIT as usize);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cancellation_stops_the_read_between_chunks() {
        let (dir, entry) = scratch_file("cancel", &vec![b'a'; 100 * 1024]);
        // Checks: before open, then before each chunk. The fourth check cancels after two chunks.
        let checks = std::cell::Cell::new(0_u32);
        let cancelled = || {
            checks.set(checks.get() + 1);
            checks.get() > 3
        };
        let (preview, read) = load_with(&entry, &cancelled);
        assert_eq!(preview, Preview::Unavailable);
        assert_eq!(read, 2 * READ_CHUNK);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn loader_supersedes_older_requests_and_skips_duplicates() {
        let (mut loader, job) = channel();
        let a = Entry::new("/tmp/a.txt".into(), false, 1, 1);
        let b = Entry::new("/tmp/b.txt".into(), false, 1, 1);
        assert!(loader.request(Some(&a)));
        assert!(
            !loader.request(Some(&a)),
            "same pending entry is not reissued"
        );
        assert!(loader.request(Some(&b)));
        assert!(!loader.accept(1, &a), "a superseded generation is ignored");
        assert!(loader.accept(2, &b));
        assert!(!loader.accept(2, &b), "an answer is accepted once");
        drop(job);
    }

    #[test]
    fn job_loads_only_the_newest_coalesced_request() {
        let (dir, entry) = scratch_file("coalesce", b"alpha\n");
        let (mut loader, job) = channel();
        let stale = Entry::new("/nonexistent/stale.txt".into(), false, 0, 0);
        loader.request(Some(&stale));
        loader.request(Some(&entry));
        drop(loader);
        let mut answers = Vec::new();
        job.run(|answer| answers.push(answer));
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].1, entry);
        assert_eq!(answers[0].2, Preview::Text(vec!["alpha".to_owned()]));
        let _ = std::fs::remove_dir_all(dir);
    }
}
