//! Bounded worker messages and fail-closed resource facts.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

struct State<T, U> {
    latest: Option<T>,
    urgent: VecDeque<U>,
    release_all: bool,
    dropped: u64,
    closed: bool,
}

struct Inner<T, U> {
    state: Mutex<State<T, U>>,
    wake: Condvar,
    senders: AtomicUsize,
}

/// A cloneable producer with a single latest slot and bounded urgent lane.
pub struct Mailbox<T, U> {
    inner: Arc<Inner<T, U>>,
}

/// A receiving handle that does not keep producers alive.
pub struct Receiver<T, U> {
    inner: Arc<Inner<T, U>>,
}

/// Messages drained at a wakeup, with urgent releases processed first.
pub struct Wakeup<T, U> {
    /// Individual urgent releases in posting order.
    pub urgent: Vec<U>,
    /// Release every outstanding resource instead of individual releases.
    pub release_all: bool,
    /// The newest unread ordinary message.
    pub latest: Option<T>,
    /// Whether no further messages can be posted.
    pub closed: bool,
}

impl<T, U> Mailbox<T, U> {
    /// Creates an open mailbox with one producer.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    latest: None,
                    urgent: VecDeque::new(),
                    release_all: false,
                    dropped: 0,
                    closed: false,
                }),
                wake: Condvar::new(),
                senders: AtomicUsize::new(1),
            }),
        }
    }

    /// Creates a receiver that remains usable after the last producer drops.
    pub fn receiver(&self) -> Receiver<T, U> {
        Receiver {
            inner: Arc::clone(&self.inner),
        }
    }

    /// Replaces an unread ordinary message and counts the replacement.
    pub fn post_latest(&self, value: T) {
        if let Ok(mut state) = self.inner.state.lock() {
            if !state.closed {
                let previous = state.latest.replace(value);
                if previous.is_some() {
                    state.dropped = state.dropped.saturating_add(1);
                }
                drop(state);
                self.inner.wake.notify_one();
                drop(previous);
            }
        } else {
            self.inner.wake.notify_all();
        }
    }

    /// Queues a release, collapsing overflow into a release-all request.
    pub fn post_urgent(&self, value: U) {
        if let Ok(mut state) = self.inner.state.lock() {
            if !state.closed && !state.release_all {
                if state.urgent.len() < 8 {
                    state.urgent.push_back(value);
                    drop(state);
                    self.inner.wake.notify_one();
                } else {
                    state.release_all = true;
                    let previous = std::mem::take(&mut state.urgent);
                    drop(state);
                    self.inner.wake.notify_one();
                    drop(previous);
                }
            }
        } else {
            self.inner.wake.notify_all();
        }
    }

    /// Returns the number of unread ordinary messages replaced so far.
    pub fn drop_count(&self) -> u64 {
        self.inner.state.lock().map_or(0, |state| state.dropped)
    }

    /// Waits for and drains available messages or a timeout.
    pub fn wait(&self, timeout: Duration) -> Wakeup<T, U> {
        wait(&self.inner, timeout)
    }

    /// Closes the mailbox and wakes all receivers.
    pub fn close(&self) {
        close(&self.inner);
    }
}

impl<T, U> Default for Mailbox<T, U> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, U> Clone for Mailbox<T, U> {
    fn clone(&self) -> Self {
        self.inner.senders.fetch_add(1, Ordering::Relaxed);
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T, U> Drop for Mailbox<T, U> {
    fn drop(&mut self) {
        if self.inner.senders.fetch_sub(1, Ordering::AcqRel) == 1 {
            close(&self.inner);
        }
    }
}

impl<T, U> Receiver<T, U> {
    /// Waits for and drains available messages or a timeout.
    pub fn wait(&self, timeout: Duration) -> Wakeup<T, U> {
        wait(&self.inner, timeout)
    }
}

fn close<T, U>(inner: &Inner<T, U>) {
    if let Ok(mut state) = inner.state.lock() {
        state.closed = true;
    }
    inner.wake.notify_all();
}

fn wait<T, U>(inner: &Inner<T, U>, timeout: Duration) -> Wakeup<T, U> {
    let state = inner.state.lock().map_err(|_| ()).and_then(|state| {
        inner
            .wake
            .wait_timeout_while(state, timeout, |state| {
                !state.closed
                    && state.latest.is_none()
                    && state.urgent.is_empty()
                    && !state.release_all
            })
            .map(|(state, _)| state)
            .map_err(|_| ())
    });
    match state {
        Ok(mut state) => {
            let latest = state.latest.take();
            let wakeup = Wakeup {
                urgent: state.urgent.drain(..).collect(),
                release_all: std::mem::take(&mut state.release_all),
                latest: if state.closed { None } else { latest },
                closed: state.closed,
            };
            drop(state);
            wakeup
        }
        Err(_) => {
            inner.wake.notify_all();
            Wakeup {
                urgent: Vec::new(),
                release_all: true,
                latest: None,
                closed: true,
            }
        }
    }
}

/// Supplies resource facts; defaults deny control when evidence is unavailable.
pub trait FactSource {
    /// Returns verified unit facts, or no eligible units by default.
    fn unit_facts(&mut self, _now_ms: u64) -> Vec<crate::resource_sampler::UnitFacts> {
        Vec::new()
    }

    /// Reports whether recovery is ready; defaults to false.
    fn recovery_ready(&self) -> bool {
        false
    }

    /// Reports whether conflicts require yielding; defaults to true.
    fn conflict_yield(&self) -> bool {
        true
    }
}
