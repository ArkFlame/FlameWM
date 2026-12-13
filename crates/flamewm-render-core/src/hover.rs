//! Pointer hover bookkeeping for the X11 event loop.
//!
//! Exactly one node is hovered at a time. A change owes its owners a leave for the node that
//! lost hover and an enter for the node that gained it. The leave is what lets a list owner
//! (Start menu, launcher) clear a highlight on the surface that painted it, so the stale row
//! never survives a pointer move, a layout change or a surface switch.

/// The notifications a hover change owes: `leave` loses hover, `enter` gains it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HoverChange {
    pub leave: Option<u32>,
    pub enter: Option<u32>,
}

impl HoverChange {
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.leave.is_none() && self.enter.is_none()
    }

    /// Folds a later change into one still undelivered change. The owner must see the leave of
    /// the node it last heard about, and the enter of the node the pointer is over now.
    #[must_use]
    pub fn then(self, later: HoverChange) -> HoverChange {
        if later.is_empty() {
            return self;
        }
        // The later leave names the node this change enters. Its enter was never delivered, so
        // the owner never heard of that node: both halves cancel, and the owner keeps the leave
        // of the node it last heard about.
        let folded = if self.enter.is_some() && later.leave == self.enter {
            HoverChange {
                leave: self.leave,
                enter: later.enter,
            }
        } else {
            HoverChange {
                leave: self.leave.or(later.leave),
                enter: later.enter,
            }
        };
        // Returning to the node the owner last heard about (3 -> 4 -> 3, or 3 -> none -> 3)
        // folds to leave and enter of that same node; undelivered, it owes nothing.
        if folded.leave == folded.enter {
            HoverChange::default()
        } else {
            folded
        }
    }
}

/// Transition from the hovered node `previous` to the hit-test result `next`.
/// The same node on both sides owes nothing, so a still pointer never re-notifies.
#[must_use]
pub fn hover_transition(previous: Option<u32>, next: Option<u32>) -> HoverChange {
    if previous == next {
        return HoverChange::default();
    }
    HoverChange {
        leave: previous,
        enter: next,
    }
}

#[cfg(test)]
mod tests {
    use super::{HoverChange, hover_transition};

    /// Applies one change to the hovered node and returns the node that is hovered afterwards.
    fn apply(hovered: Option<u32>, change: HoverChange) -> Option<u32> {
        if let Some(left) = change.leave {
            assert_eq!(hovered, Some(left), "leave names the node that is hovered");
        }
        if change.is_empty() {
            hovered
        } else {
            change.enter
        }
    }

    #[test]
    fn same_node_owes_nothing() {
        assert!(hover_transition(Some(3), Some(3)).is_empty());
        assert!(hover_transition(None, None).is_empty());
    }

    #[test]
    fn entering_a_node_from_nothing_only_enters() {
        assert_eq!(
            hover_transition(None, Some(7)),
            HoverChange {
                leave: None,
                enter: Some(7)
            }
        );
    }

    #[test]
    fn leaving_to_nothing_only_leaves() {
        assert_eq!(
            hover_transition(Some(7), None),
            HoverChange {
                leave: Some(7),
                enter: None
            }
        );
    }

    #[test]
    fn row_to_row_leaves_the_old_row_and_enters_the_new_one() {
        assert_eq!(
            hover_transition(Some(2), Some(5)),
            HoverChange {
                leave: Some(2),
                enter: Some(5)
            }
        );
    }

    #[test]
    fn exactly_one_node_is_hovered_after_every_step() {
        let hits = [Some(1), Some(2), None, Some(2), Some(9), Some(9)];
        let mut hovered = None;
        for hit in hits {
            let change = hover_transition(hovered, hit);
            hovered = apply(hovered, change);
            assert_eq!(hovered, hit, "hovered node follows the hit test");
        }
    }

    /// Regression: the layout moves under a pointer that does not move. Row 3 scrolls away and
    /// row 4 slides under the same pixel. The re-test must leave row 3 and enter row 4 at once,
    /// and a repeated re-test with the same hit must owe nothing, so it cannot loop.
    #[test]
    fn layout_change_under_stationary_pointer_moves_hover_once() {
        let mut hovered = Some(3);
        let change = hover_transition(hovered, Some(4));
        assert_eq!(
            change,
            HoverChange {
                leave: Some(3),
                enter: Some(4)
            }
        );
        hovered = apply(hovered, change);
        assert_eq!(hovered, Some(4));
        assert!(
            hover_transition(hovered, Some(4)).is_empty(),
            "second re-test is a no-op"
        );
    }

    /// Regression: a layout change leaves the pointer over empty space. The old row must be
    /// cleared even though no new row is entered.
    #[test]
    fn layout_change_onto_empty_space_clears_the_old_row() {
        let change = hover_transition(Some(3), None);
        assert_eq!(
            change,
            HoverChange {
                leave: Some(3),
                enter: None
            }
        );
    }

    /// Regression: an enter that was never delivered must not produce a leave when the pointer
    /// leaves that node before the owner hears of it.
    #[test]
    fn leave_of_an_undelivered_enter_is_cancelled() {
        let enter = hover_transition(None, Some(4));
        let leave = hover_transition(Some(4), None);
        assert!(enter.then(leave).is_empty());

        // Row 3 was delivered, then the pointer moved to 4 and off it before delivery: the owner
        // still needs the leave of 3 and nothing for 4.
        let first = hover_transition(Some(3), Some(4));
        assert_eq!(
            first.then(hover_transition(Some(4), None)),
            HoverChange {
                leave: Some(3),
                enter: None
            }
        );
    }

    #[test]
    fn pending_changes_fold_without_losing_the_leave() {
        // Two re-tests before delivery: 3 -> 4, then 4 -> 5. The owner heard nothing yet, so it
        // must receive the leave of 3 and the enter of 5 only.
        let first = hover_transition(Some(3), Some(4));
        let second = hover_transition(Some(4), Some(5));
        assert_eq!(
            first.then(second),
            HoverChange {
                leave: Some(3),
                enter: Some(5)
            }
        );
        assert!(
            HoverChange::default()
                .then(HoverChange::default())
                .is_empty()
        );
    }
}
