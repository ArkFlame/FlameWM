//! Ownership of feedback captured for one rendered submission.
//!
//! The caller captures only feedback belonging to the rendered scene, holds this value
//! across fence waits, and moves it into the compositor when that same frame is queued.
//! Dropping a replaced or failed submission drops its feedback rather than attributing it
//! to a later frame.

#![allow(dead_code)]

pub(crate) struct SubmissionFeedback<T> {
    feedback: T,
}

impl<T> SubmissionFeedback<T> {
    pub(crate) fn new(feedback: T) -> Self {
        Self { feedback }
    }

    pub(crate) fn into_inner(self) -> T {
        self.feedback
    }
}
