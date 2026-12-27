//! Cooperative cancellation shared between the UI and worker jobs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

#[derive(Debug, Default)]
struct Inner {
    flag: AtomicBool,
    /// Tokens that must cancel when this one does. Dead entries are pruned on `link`.
    children: Mutex<Vec<Weak<Inner>>>,
}

#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<Inner>);

impl Cancel {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the flag, then cancels every linked child. Children are reached by a direct call
    /// rather than by their waiters polling the parent.
    pub fn cancel(&self) {
        self.0.flag.store(true, Ordering::Release);
        // Drain under the lock but cancel outside it: a child's cancel takes its own lock.
        let children = std::mem::take(
            &mut *self
                .0
                .children
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for child in children.iter().filter_map(Weak::upgrade) {
            Self(child).cancel();
        }
    }

    /// Cancels `child` when this token is cancelled, or at once if it already is. The flag is
    /// checked under the same lock `cancel` drains with, so a link cannot miss a cancel.
    pub fn link(&self, child: &Cancel) {
        let mut children = self
            .0
            .children
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.is_cancelled() {
            drop(children);
            child.cancel();
            return;
        }
        children.retain(|c| c.strong_count() > 0);
        children.push(Arc::downgrade(&child.0));
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.flag.load(Ordering::Acquire)
    }
}
