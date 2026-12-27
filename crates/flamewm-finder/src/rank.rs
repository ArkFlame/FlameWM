//! Ranking of the file results on a worker thread. A keystroke only asks for a ranking; the scan of
//! the shared index runs here, so the window never waits on a large scan. Mirrors `preview`: each
//! request gets a generation, the worker abandons a scan whose generation is no longer the latest,
//! and the window accepts only the answer to the request it is waiting for.

use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

use crate::index::Shared;
use crate::search::{self, Query, Ranked};

/// What a ranking answers for: the canonical query key, the index revision it scans and the second
/// it orders by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    pub key: String,
    pub revision: u64,
    pub now: i64,
}

/// One ranking request.
struct Request {
    generation: u64,
    stamp: Stamp,
    query: Query,
    /// Matches of an earlier pass that the scan may be limited to (see `search::narrows`). Used only
    /// while the index still has `stamp.revision`: its positions name entries of that revision.
    pool: Option<Arc<Vec<usize>>>,
}

/// A finished ranking. `stamp.revision` is the revision the scan actually read.
pub struct Answer {
    pub generation: u64,
    pub stamp: Stamp,
    pub query: Query,
    pub ranked: Ranked,
}

/// What the worker reports for a request that was not superseded.
pub enum Reply {
    Ranked(Answer),
    /// The scan panicked. The generation lets the window release only the request that failed.
    Failed(u64),
}

/// Window side of the ranking worker. Each request gets a new generation; the worker abandons a scan
/// whose generation is no longer the latest, and the window accepts only the answer to the request it
/// is waiting for.
pub struct Loader {
    requests: Sender<Request>,
    latest: Arc<AtomicU64>,
    generation: u64,
    /// Stamp of the request in flight. `None` when no answer is awaited.
    pending: Option<Stamp>,
}

/// Worker side of the ranking worker.
pub struct Job {
    requests: Receiver<Request>,
    latest: Arc<AtomicU64>,
    index: Shared,
}

/// A connected loader and job over `index`. The job runs on its own thread via [`Job::run`].
#[must_use]
pub fn channel(index: Shared) -> (Loader, Job) {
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
            index,
        },
    )
}

impl Loader {
    /// Asks for the ranking of `query` as `stamp`, superseding the request in flight. A request
    /// identical to the one in flight is not issued again.
    pub fn request(&mut self, stamp: Stamp, query: Query, pool: Option<Arc<Vec<usize>>>) {
        if self.pending.as_ref() == Some(&stamp) {
            return;
        }
        self.supersede();
        self.pending = Some(stamp.clone());
        let sent = self.requests.send(Request {
            generation: self.generation,
            stamp,
            query,
            pool,
        });
        // A stopped worker answers nothing. Without this the wait would hold Enter for good.
        if sent.is_err() {
            self.pending = None;
        }
    }

    /// Stops waiting for the answer to `generation` because its scan failed. The rows on screen stay,
    /// and Enter acts on them again.
    pub fn abandon(&mut self, generation: u64) {
        self.accept(generation);
    }

    /// Drops the request in flight, if any: its scan stops at the next poll and its answer is refused.
    /// Call it when the results on screen already answer the current state.
    pub fn cancel(&mut self) {
        if self.pending.take().is_some() {
            self.supersede();
        }
    }

    /// True while the answer to the newest request is outstanding. The results on screen then belong
    /// to an older state, so Enter must not act on them.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Accepts an answer only when it answers the newest request. An answer is accepted once.
    pub fn accept(&mut self, generation: u64) -> bool {
        if generation == self.generation && self.pending.is_some() {
            self.pending = None;
            return true;
        }
        false
    }

    fn supersede(&mut self) {
        self.generation += 1;
        self.latest.store(self.generation, Ordering::Release);
    }
}

impl Job {
    /// Serves requests until the window drops its loader. Queued requests are coalesced: only the
    /// newest is ranked. `deliver` receives a reply for each request that is still the latest.
    pub fn run(self, mut deliver: impl FnMut(Reply)) {
        while let Ok(mut request) = self.requests.recv() {
            while let Ok(next) = self.requests.try_recv() {
                request = next;
            }
            if let Some(reply) = self.serve(request) {
                deliver(reply);
            }
        }
    }

    /// Ranks one request. A panicking scan becomes [`Reply::Failed`], so the window stops waiting for
    /// it and the worker serves the next request. Under `panic = "abort"` (release) the process ends
    /// before this catches anything.
    fn serve(&self, request: Request) -> Option<Reply> {
        let generation = request.generation;
        match panic::catch_unwind(AssertUnwindSafe(|| self.scan(request))) {
            Ok(answer) => answer.map(Reply::Ranked),
            Err(_) => Some(Reply::Failed(generation)),
        }
    }

    /// Ranks one request over the shared index. The read lock is held only for the scan: it is
    /// released when this returns, before `deliver` runs, so the window never waits on the lock.
    fn scan(&self, request: Request) -> Option<Answer> {
        let latest = &self.latest;
        let generation = request.generation;
        let superseded = || latest.load(Ordering::Acquire) != generation;
        let view = self.index.read();
        let revision = view.revision;
        // A pool names positions of the revision it came from. A changed index is scanned in full.
        let pool = match &request.pool {
            Some(matches) if revision == request.stamp.revision => Some(matches.as_slice()),
            _ => None,
        };
        let ranked =
            search::rank_pool(&view, &request.query, request.stamp.now, pool, &superseded)?;
        drop(view);
        if superseded() {
            return None;
        }
        // The answer names the revision the scan read, which may be newer than the one requested.
        let stamp = Stamp {
            revision,
            ..request.stamp
        };
        Some(Answer {
            generation,
            stamp,
            query: request.query,
            ranked,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{Entry, Index};

    const NOW: i64 = 1_000_000_000;

    fn stamp(key: &str, revision: u64) -> Stamp {
        Stamp {
            key: key.to_owned(),
            revision,
            now: NOW,
        }
    }

    /// A shared index of two files whose names contain "notes".
    fn shared_notes() -> Shared {
        let shared = Shared::default();
        *shared.write() = Index::new(
            vec![
                Entry::new("/h/notes-a.txt".into(), false, 1, NOW),
                Entry::new("/h/notes-b.txt".into(), false, 1, NOW),
            ],
            false,
        );
        shared
    }

    #[test]
    fn identical_request_is_not_issued_again() {
        let (mut loader, job) = channel(Shared::default());
        let query = Query::parse("notes", "/h");
        loader.request(stamp("notes", 0), query.clone(), None);
        loader.request(stamp("notes", 0), query, None);
        assert!(job.requests.try_recv().is_ok());
        assert!(job.requests.try_recv().is_err());
    }

    #[test]
    fn newer_request_supersedes_and_each_answer_is_accepted_once() {
        let (mut loader, job) = channel(Shared::default());
        let query = Query::parse("notes", "/h");
        loader.request(stamp("n", 0), query.clone(), None);
        loader.request(stamp("notes", 0), query, None);
        assert!(!loader.accept(1), "a superseded generation is refused");
        assert!(loader.accept(2));
        assert!(!loader.accept(2), "an answer is accepted once");
        drop(job);
    }

    #[test]
    fn cancel_refuses_the_answer_in_flight() {
        let (mut loader, job) = channel(Shared::default());
        loader.request(stamp("notes", 0), Query::parse("notes", "/h"), None);
        assert!(loader.is_pending());
        loader.cancel();
        assert!(!loader.is_pending());
        assert!(!loader.accept(1), "a cancelled answer is refused");
        drop(job);
    }

    #[test]
    fn cancel_without_a_request_changes_nothing() {
        let (mut loader, job) = channel(Shared::default());
        loader.request(stamp("notes", 0), Query::parse("notes", "/h"), None);
        let _ = job.requests.try_recv();
        assert!(loader.accept(1));
        loader.cancel();
        loader.request(stamp("notes", 0), Query::parse("notes", "/h"), None);
        assert!(loader.accept(2), "the generation did not move on cancel");
        drop(job);
    }

    #[test]
    fn job_ranks_only_the_newest_coalesced_request() {
        let (mut loader, job) = channel(shared_notes());
        loader.request(stamp("zzz", 0), Query::parse("zzz", "/h"), None);
        loader.request(stamp("notes", 0), Query::parse("notes", "/h"), None);
        drop(loader);
        let mut answers = Vec::new();
        job.run(|reply| match reply {
            Reply::Ranked(answer) => answers.push(answer),
            Reply::Failed(generation) => panic!("scan {generation} failed"),
        });
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].stamp.key, "notes");
        assert_eq!(answers[0].ranked.hits.total, 2);
    }

    #[test]
    fn scan_of_a_superseded_generation_delivers_nothing() {
        let (mut loader, job) = channel(shared_notes());
        loader.request(stamp("notes", 0), Query::parse("notes", "/h"), None);
        loader.request(stamp("notes-a", 0), Query::parse("notes-a", "/h"), None);
        let older = job.requests.try_recv().expect("first request queued");
        assert!(job.scan(older).is_none());
        let newest = job.requests.try_recv().expect("second request queued");
        let answer = job.scan(newest).expect("the latest request is ranked");
        assert_eq!(answer.ranked.hits.total, 1);
    }

    #[test]
    fn pool_from_another_revision_is_not_used() {
        let shared = shared_notes();
        let revision = shared.read().revision;
        let (mut loader, job) = channel(shared);
        // The pool names position 0 only. No index revision is `u64::MAX` (revisions come from a
        // counter that counts up from 1), so this pool is stale and the scan must cover every entry.
        let stale = Some(Arc::new(vec![0]));
        loader.request(stamp("notes", u64::MAX), Query::parse("notes", "/h"), stale);
        let request = job.requests.try_recv().expect("request queued");
        let answer = job.scan(request).expect("the latest request is ranked");
        assert_eq!(answer.ranked.matches.len(), 2);
        assert_eq!(
            answer.stamp.revision, revision,
            "the answer names the revision it read"
        );
    }

    #[test]
    fn stopped_worker_releases_the_wait() {
        let (mut loader, job) = channel(Shared::default());
        drop(job);
        loader.request(stamp("notes", 0), Query::parse("notes", "/h"), None);
        assert!(
            !loader.is_pending(),
            "no worker can answer, so Enter is not held"
        );
    }

    /// The debug check on repeated pool positions panics inside the scan, which must come back as a
    /// failed reply instead of killing the worker. Release builds do not run that check.
    #[cfg(debug_assertions)]
    #[test]
    fn panicking_scan_is_reported_and_releases_the_wait() {
        let shared = shared_notes();
        let revision = shared.read().revision;
        let (mut loader, job) = channel(shared);
        let repeated = Some(Arc::new(vec![0, 0]));
        loader.request(
            stamp("notes", revision),
            Query::parse("notes", "/h"),
            repeated,
        );
        let request = job.requests.try_recv().expect("request queued");
        let Some(Reply::Failed(generation)) = job.serve(request) else {
            panic!("a panicking scan must be reported as failed");
        };
        assert!(loader.is_pending());
        loader.abandon(generation);
        assert!(
            !loader.is_pending(),
            "the wait for the failed scan is released"
        );
        assert!(
            !loader.accept(generation),
            "a failed answer is never accepted"
        );
        // The worker keeps serving: the next request ranks normally.
        loader.request(stamp("notes", revision), Query::parse("notes", "/h"), None);
        let request = job.requests.try_recv().expect("request queued");
        assert!(matches!(job.serve(request), Some(Reply::Ranked(_))));
    }
}
