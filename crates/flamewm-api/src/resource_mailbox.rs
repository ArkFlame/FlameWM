//! Bounded worker messages and fail-closed resource facts.

use std::collections::VecDeque;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use rustix::event::EventfdFlags;

struct State<T, U> {
    latest: Option<T>,
    urgent: VecDeque<U>,
    release_all: bool,
    closed: bool,
}

struct Inner<T, U> {
    state: Mutex<State<T, U>>,
    wake: Condvar,
    /// Counter that is readable while a message is pending, so a `poll(2)` wait set can include the
    /// mailbox. `None` when the kernel refuses an eventfd; waits then rely on the condition variable.
    readiness: Option<OwnedFd>,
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
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    latest: None,
                    urgent: VecDeque::new(),
                    release_all: false,
                    closed: false,
                }),
                wake: Condvar::new(),
                readiness: rustix::event::eventfd(
                    0,
                    EventfdFlags::NONBLOCK | EventfdFlags::CLOEXEC,
                )
                .ok(),
                senders: AtomicUsize::new(1),
            }),
        }
    }

    /// Creates a receiver that remains usable after the last producer drops.
    #[must_use]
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
                drop(state);
                self.inner.wake.notify_one();
                signal(&self.inner);
                drop(previous);
            }
        } else {
            self.inner.wake.notify_all();
            signal(&self.inner);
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
                    signal(&self.inner);
                } else {
                    state.release_all = true;
                    let previous = std::mem::take(&mut state.urgent);
                    drop(state);
                    self.inner.wake.notify_one();
                    signal(&self.inner);
                    drop(previous);
                }
            }
        } else {
            self.inner.wake.notify_all();
            signal(&self.inner);
        }
    }

    /// Waits for and drains available messages or a timeout.
    #[must_use]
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
    #[must_use]
    pub fn wait(&self, timeout: Duration) -> Wakeup<T, U> {
        wait(&self.inner, timeout)
    }

    /// Descriptor that becomes readable while a message is pending, for a `poll(2)` wait set. Drain
    /// with [`Receiver::wait`] (a zero timeout is enough) after it fires. `None` when no eventfd could
    /// be created; such a receiver can only be waited on through [`Receiver::wait`].
    #[must_use]
    pub fn readiness_fd(&self) -> Option<BorrowedFd<'_>> {
        self.inner.readiness.as_ref().map(AsFd::as_fd)
    }
}

fn close<T, U>(inner: &Inner<T, U>) {
    if let Ok(mut state) = inner.state.lock() {
        state.closed = true;
    }
    inner.wake.notify_all();
    signal(inner);
}

/// Raises the readiness counter. A counter at its maximum refuses the write, and then the descriptor
/// is already readable, so the refusal needs no handling.
fn signal<T, U>(inner: &Inner<T, U>) {
    if let Some(readiness) = inner.readiness.as_ref() {
        let _ = rustix::io::write(readiness, &1u64.to_ne_bytes());
    }
}

/// Clears the readiness counter. Called before draining, so a message posted after the clear either
/// is drained by this wait or raises the counter again; an extra wakeup is harmless, a lost one is not.
fn clear_signal<T, U>(inner: &Inner<T, U>) {
    if let Some(readiness) = inner.readiness.as_ref() {
        let mut counter = [0u8; 8];
        let _ = rustix::io::read(readiness, &mut counter[..]);
    }
}

fn wait<T, U>(inner: &Inner<T, U>, timeout: Duration) -> Wakeup<T, U> {
    clear_signal(inner);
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
    if let Ok(mut state) = state {
        let latest = state.latest.take();
        let wakeup = Wakeup {
            urgent: state.urgent.drain(..).collect(),
            release_all: std::mem::take(&mut state.release_all),
            latest: if state.closed { None } else { latest },
            closed: state.closed,
        };
        drop(state);
        wakeup
    } else {
        inner.wake.notify_all();
        Wakeup {
            urgent: Vec::new(),
            release_all: true,
            latest: None,
            closed: true,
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

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    /// Whether `fd` is readable right now, without waiting.
    fn readable_now(fd: BorrowedFd<'_>) -> bool {
        let zero = Timespec::try_from(Duration::ZERO).expect("zero timeout");
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        poll(&mut fds, Some(&zero)).is_ok_and(|ready| ready > 0)
    }

    #[test]
    fn pending_message_raises_readiness_until_drained() {
        let mailbox: Mailbox<u8, ()> = Mailbox::new();
        let receiver = mailbox.receiver();
        let fd = receiver.readiness_fd().expect("eventfd is available");
        assert!(!readable_now(fd));
        mailbox.post_latest(7);
        assert!(readable_now(fd));
        assert_eq!(receiver.wait(Duration::ZERO).latest, Some(7));
        assert!(!readable_now(fd));
    }

    #[test]
    fn urgent_release_and_close_raise_readiness() {
        let mailbox: Mailbox<u8, u8> = Mailbox::new();
        let receiver = mailbox.receiver();
        let fd = receiver.readiness_fd().expect("eventfd is available");
        mailbox.post_urgent(3);
        assert!(readable_now(fd));
        assert_eq!(receiver.wait(Duration::ZERO).urgent, vec![3]);
        assert!(!readable_now(fd));
        mailbox.close();
        assert!(readable_now(fd));
        assert!(receiver.wait(Duration::ZERO).closed);
    }
}
