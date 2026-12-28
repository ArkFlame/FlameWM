//! Shared keyboard focus owner for compiled UI documents.
//!
//! One owner per document: it holds the focused node index, writes it into
//! [`InteractionState::focus`] so `:focus-visible` styles apply, and turns
//! Tab / Shift+Tab / Enter / Space into traversal or an activation request.
//! Focusable nodes are element nodes with a non-empty `data-action`: buttons,
//! inputs and list rows all carry one. Traversal is document order with wrap-around.

use crate::{CompiledDocument, CompiledNode, InteractionState, NodeKind};

/// Whether `node` takes keyboard focus.
#[must_use]
pub fn is_focusable(node: &CompiledNode) -> bool {
    node.kind == NodeKind::Element && !node.action.is_empty()
}

/// Next focusable node after `current` in document order (before it when `reverse`).
/// With no current focus, Tab picks the first node and Shift+Tab the last.
#[must_use]
pub fn next_focusable(
    document: &CompiledDocument,
    current: Option<u32>,
    reverse: bool,
) -> Option<u32> {
    next_focusable_where(document, current, reverse, |_| true)
}

/// [`next_focusable`] that also skips nodes `visible` rejects (hidden or collapsed controls).
#[must_use]
pub fn next_focusable_where(
    document: &CompiledDocument,
    current: Option<u32>,
    reverse: bool,
    visible: impl Fn(u32) -> bool,
) -> Option<u32> {
    let count = document.nodes.len();
    if count == 0 {
        return None;
    }
    let focusable = |index: usize| is_focusable(&document.nodes[index]) && visible(index as u32);
    match current
        .map(|index| index as usize)
        .filter(|index| *index < count)
    {
        None => {
            if reverse {
                (0..count)
                    .rev()
                    .find(|&index| focusable(index))
                    .map(|index| index as u32)
            } else {
                (0..count)
                    .find(|&index| focusable(index))
                    .map(|index| index as u32)
            }
        }
        Some(current) => {
            // Walk the remaining `count - 1` positions without allocating: a boxed iterator per
            // Tab press is pure overhead in the key path.
            let mut index = current;
            for _ in 1..count {
                // Bounded wrap instead of a `% count` division per candidate; `index` is always
                // below `count`, so the two forms are equal.
                index = if reverse {
                    if index == 0 { count - 1 } else { index - 1 }
                } else if index + 1 == count {
                    0
                } else {
                    index + 1
                };
                if focusable(index) {
                    return Some(index as u32);
                }
            }
            // Traversal wraps, so with no other taker the current node keeps focus (a lone button
            // stays focused on Tab). A current node that is not focusable or not visible gives None.
            focusable(current).then_some(current as u32)
        }
    }
}

/// Document-order list of the nodes that can currently take focus, with a node-index to
/// position map so Tab is O(1) once the order is built. The owner of the document revision
/// that produced it decides when to rebuild; this type only answers traversal.
#[derive(Clone, Debug, Default)]
pub struct FocusOrder {
    indices: Vec<u32>,
    /// `rank[index]` is `indices` position + 1 for a node in the order, or 0 otherwise.
    rank: Vec<u32>,
}

impl FocusOrder {
    /// Collect every focusable node `visible` accepts, in document order.
    #[must_use]
    pub fn build(document: &CompiledDocument, visible: impl Fn(u32) -> bool) -> Self {
        let mut indices = Vec::new();
        let mut rank = vec![0; document.nodes.len()];
        for (index, node) in document.nodes.iter().enumerate() {
            let index = index as u32;
            if is_focusable(node) && visible(index) {
                rank[index as usize] = indices.len() as u32 + 1;
                indices.push(index);
            }
        }
        Self { indices, rank }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.indices.len()
    }

    /// Whether `index` is in this order, i.e. it was focusable and visible when the order was built.
    #[must_use]
    pub fn contains(&self, index: u32) -> bool {
        self.rank.get(index as usize).is_some_and(|&rank| rank != 0)
    }

    /// Next node after `current` in this order, wrapping (before it when `reverse`).
    /// Mirrors [`next_focusable_where`] for a `current` the order contains. A `current` that
    /// is focusable but filtered out (hidden) falls back to the document-order insertion
    /// point, so the traversal matches the uncached scan exactly.
    #[must_use]
    pub fn next(&self, current: Option<u32>, reverse: bool) -> Option<u32> {
        let count = self.indices.len();
        if count == 0 {
            return None;
        }
        let Some(index) = current else {
            return Some(if reverse {
                self.indices[count - 1]
            } else {
                self.indices[0]
            });
        };
        let position = self.rank.get(index as usize).copied().unwrap_or(0);
        if position != 0 {
            // A lone node wraps onto itself, matching the scan's fallback to `current`.
            let position = position as usize - 1;
            let next = if reverse {
                if position == 0 {
                    count - 1
                } else {
                    position - 1
                }
            } else if position + 1 == count {
                0
            } else {
                position + 1
            };
            return Some(self.indices[next]);
        }
        // `current` is not in the order (focused but hidden): the order is sorted, so the
        // nearest candidate before/after its document position is one binary search away.
        if reverse {
            let before = self.indices.partition_point(|&candidate| candidate < index);
            Some(if before == 0 {
                self.indices[count - 1]
            } else {
                self.indices[before - 1]
            })
        } else {
            let after = self
                .indices
                .partition_point(|&candidate| candidate <= index);
            Some(if after == count {
                self.indices[0]
            } else {
                self.indices[after]
            })
        }
    }
}

/// Result of routing one key press through the focus owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusKey {
    /// The key is not a focus key; the caller keeps handling it.
    Ignored,
    /// Focus moved (or was cleared); repaint.
    Moved,
    /// Enter or Space on the focused node; the caller dispatches its `data-action`.
    Activate(u32),
}

/// Keyboard focus owner for one document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FocusOwner {
    focus: Option<u32>,
}

impl FocusOwner {
    #[must_use]
    pub fn focus(&self) -> Option<u32> {
        self.focus
    }

    /// Focus `index` when it is a focusable node, otherwise clear focus.
    pub fn set(&mut self, document: &CompiledDocument, index: Option<u32>) -> bool {
        let next =
            index.filter(|&index| document.nodes.get(index as usize).is_some_and(is_focusable));
        let changed = next != self.focus;
        self.focus = next;
        changed
    }

    /// Copy the focus into the interaction state used by the layout and paint path.
    pub fn apply(&self, interaction: &mut InteractionState) {
        interaction.focus = self.focus;
    }

    /// Route one key press. `key` uses the X11 keysym names the UI event layer delivers.
    pub fn handle_key(&mut self, document: &CompiledDocument, key: &str, shift: bool) -> FocusKey {
        self.handle_key_where(document, key, shift, |_| true)
    }

    /// [`Self::handle_key`] with a visibility filter: Tab never lands on a node `visible` rejects,
    /// and Enter / Space never activate a focused node it rejects.
    pub fn handle_key_where(
        &mut self,
        document: &CompiledDocument,
        key: &str,
        shift: bool,
        visible: impl Fn(u32) -> bool,
    ) -> FocusKey {
        match key {
            "Tab" | "ISO_Left_Tab" => {
                self.move_to(next_focusable_where(document, self.focus, shift, &visible))
            }
            // Same rule as `handle_key_in_order`: only a focusable, visible node activates. A focus
            // set from outside (`set_focus_node`) on a node without an action must stay inert.
            _ => self.handle_non_traversal(key, |index| {
                document.nodes.get(index as usize).is_some_and(is_focusable) && visible(index)
            }),
        }
    }

    /// [`Self::handle_key`] over a prebuilt [`FocusOrder`], so Tab does not rescan the
    /// document on every press. Traversal semantics are identical to
    /// [`Self::handle_key_where`] with the same visible set.
    pub fn handle_key_in_order(&mut self, key: &str, shift: bool, order: &FocusOrder) -> FocusKey {
        match key {
            "Tab" | "ISO_Left_Tab" => self.move_to(order.next(self.focus, shift)),
            _ => self.handle_non_traversal(key, |index| order.contains(index)),
        }
    }

    fn move_to(&mut self, next: Option<u32>) -> FocusKey {
        let changed = next != self.focus;
        self.focus = next;
        if changed {
            FocusKey::Moved
        } else {
            FocusKey::Ignored
        }
    }

    /// Enter and Space activate only a focus `live` accepts. A node focused and then hidden or
    /// collapsed keeps the focus value but must not fire its action.
    fn handle_non_traversal(&mut self, key: &str, live: impl Fn(u32) -> bool) -> FocusKey {
        match key {
            "Return" | "Enter" | "KP_Enter" | "space" | "Space" | " " => match self.focus {
                Some(index) if live(index) => FocusKey::Activate(index),
                _ => FocusKey::Ignored,
            },
            _ => FocusKey::Ignored,
        }
    }
}

/// The `data-action` of `index`, when it is focusable.
#[must_use]
pub fn action_for(document: &CompiledDocument, index: u32) -> Option<&str> {
    document
        .nodes
        .get(index as usize)
        .filter(|node| is_focusable(node))
        .map(|node| node.action.as_ref())
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::sync::Arc;

    use crate::{CompiledDocument, CompiledNode, InteractionState, NodeKind, Style};

    use super::{
        FocusKey, FocusOrder, FocusOwner, action_for, next_focusable, next_focusable_where,
    };

    fn node(kind: NodeKind, action: &'static str) -> CompiledNode {
        CompiledNode {
            kind,
            parent: None,
            first_child: None,
            next_sibling: None,
            id: Cow::Borrowed(""),
            action: Cow::Borrowed(action),
            text: Cow::Borrowed(""),
            image: None,
            style: Arc::new(Style::default()),
            hover_style: None,
            active_style: None,
            focus_style: None,
        }
    }

    /// 0 root (no action), 1 button, 2 text, 3 row, 4 button.
    fn document() -> CompiledDocument {
        CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes: vec![
                node(NodeKind::Element, ""),
                node(NodeKind::Element, "open"),
                node(NodeKind::Text, "ignored"),
                node(NodeKind::Element, "row"),
                node(NodeKind::Element, "close"),
            ],
        }
    }

    #[test]
    fn tab_walks_focusables_in_document_order_and_wraps() {
        let doc = document();
        assert_eq!(next_focusable(&doc, None, false), Some(1));
        assert_eq!(next_focusable(&doc, Some(1), false), Some(3));
        assert_eq!(next_focusable(&doc, Some(3), false), Some(4));
        assert_eq!(next_focusable(&doc, Some(4), false), Some(1));
    }

    #[test]
    fn shift_tab_walks_backwards_and_wraps() {
        let doc = document();
        assert_eq!(next_focusable(&doc, None, true), Some(4));
        assert_eq!(next_focusable(&doc, Some(4), true), Some(3));
        assert_eq!(next_focusable(&doc, Some(1), true), Some(4));
    }

    #[test]
    fn tab_skips_hidden_controls() {
        let doc = document();
        let hidden_three = |index: u32| index != 3;
        assert_eq!(
            next_focusable_where(&doc, Some(1), false, hidden_three),
            Some(4)
        );
        assert_eq!(
            next_focusable_where(&doc, Some(4), true, hidden_three),
            Some(1)
        );
        let mut owner = FocusOwner::default();
        assert_eq!(
            owner.handle_key_where(&doc, "Tab", false, hidden_three),
            FocusKey::Moved
        );
        assert_eq!(owner.focus(), Some(1));
        assert_eq!(
            owner.handle_key_where(&doc, "Tab", false, hidden_three),
            FocusKey::Moved
        );
        assert_eq!(owner.focus(), Some(4), "the hidden node at 3 is skipped");
    }

    #[test]
    fn a_lone_focusable_node_keeps_focus_on_tab() {
        let doc = CompiledDocument {
            nodes: vec![node(NodeKind::Element, ""), node(NodeKind::Element, "only")],
            ..document()
        };
        assert_eq!(next_focusable(&doc, Some(1), false), Some(1));
        assert_eq!(next_focusable(&doc, Some(1), true), Some(1));
        let order = FocusOrder::build(&doc, |_| true);
        assert_eq!(order.next(Some(1), false), Some(1));
        assert_eq!(order.next(Some(1), true), Some(1));

        let mut owner = FocusOwner::default();
        assert!(owner.set(&doc, Some(1)));
        assert_eq!(owner.handle_key(&doc, "Tab", false), FocusKey::Ignored);
        assert_eq!(owner.handle_key(&doc, "Tab", true), FocusKey::Ignored);
        assert_eq!(
            owner.handle_key_in_order("Tab", false, &order),
            FocusKey::Ignored
        );
        assert_eq!(owner.focus(), Some(1));
        assert_eq!(
            owner.handle_key(&doc, "space", false),
            FocusKey::Activate(1)
        );
    }

    #[test]
    fn a_hidden_lone_focus_is_cleared_by_tab() {
        let doc = CompiledDocument {
            nodes: vec![node(NodeKind::Element, ""), node(NodeKind::Element, "only")],
            ..document()
        };
        let none_visible = |_: u32| false;
        assert_eq!(
            next_focusable_where(&doc, Some(1), false, none_visible),
            None
        );
        let mut owner = FocusOwner::default();
        assert!(owner.set(&doc, Some(1)));
        assert_eq!(
            owner.handle_key_where(&doc, "Tab", false, none_visible),
            FocusKey::Moved
        );
        assert_eq!(owner.focus(), None);
        let empty = FocusOrder::build(&doc, none_visible);
        assert_eq!(empty.next(Some(1), false), None);
    }

    #[test]
    fn document_without_focusables_has_no_focus() {
        let doc = CompiledDocument {
            nodes: vec![node(NodeKind::Element, "")],
            ..document()
        };
        assert_eq!(next_focusable(&doc, None, false), None);
        assert_eq!(
            next_focusable(
                &CompiledDocument {
                    nodes: vec![],
                    ..document()
                },
                None,
                false
            ),
            None
        );
    }

    #[test]
    fn owner_moves_activates_and_writes_interaction_focus() {
        let doc = document();
        let mut owner = FocusOwner::default();
        assert_eq!(owner.handle_key(&doc, "Return", false), FocusKey::Ignored);
        assert_eq!(owner.handle_key(&doc, "Tab", false), FocusKey::Moved);
        assert_eq!(owner.focus(), Some(1));
        assert_eq!(
            owner.handle_key(&doc, "space", false),
            FocusKey::Activate(1)
        );
        // X11 canonical name for the Space keysym (events.rs canonical_key_name).
        assert_eq!(
            owner.handle_key(&doc, "Space", false),
            FocusKey::Activate(1)
        );
        assert_eq!(owner.handle_key(&doc, "Tab", true), FocusKey::Moved);
        assert_eq!(owner.focus(), Some(4));
        assert_eq!(action_for(&doc, 4), Some("close"));
        let mut interaction = InteractionState::default();
        owner.apply(&mut interaction);
        assert_eq!(interaction.focus, Some(4));
        assert_eq!(owner.handle_key(&doc, "Left", false), FocusKey::Ignored);
    }

    #[test]
    fn set_rejects_non_focusable_targets() {
        let doc = document();
        let mut owner = FocusOwner::default();
        assert!(!owner.set(&doc, Some(0)));
        assert!(!owner.set(&doc, Some(2)));
        assert!(!owner.set(&doc, Some(99)));
        assert!(owner.set(&doc, Some(3)));
        assert!(!owner.set(&doc, Some(3)));
        assert_eq!(owner.focus(), Some(3));
    }

    #[test]
    fn enter_does_not_activate_a_focus_that_became_hidden() {
        let doc = document();
        let hidden_one = |index: u32| index != 1;
        let mut owner = FocusOwner::default();
        assert_eq!(owner.handle_key(&doc, "Tab", false), FocusKey::Moved);
        assert_eq!(owner.focus(), Some(1));
        assert_eq!(
            owner.handle_key_where(&doc, "Return", false, hidden_one),
            FocusKey::Ignored
        );
        assert_eq!(
            owner.handle_key_where(&doc, "Return", false, |_| true),
            FocusKey::Activate(1)
        );

        let order = FocusOrder::build(&doc, hidden_one);
        assert!(!order.contains(1));
        assert!(order.contains(4));
        let mut owner = FocusOwner::default();
        assert!(owner.set(&doc, Some(1)));
        assert_eq!(
            owner.handle_key_in_order("space", false, &order),
            FocusKey::Ignored
        );
        assert_eq!(
            owner.handle_key_in_order("space", false, &FocusOrder::build(&doc, |_| true)),
            FocusKey::Activate(1)
        );
    }

    #[test]
    fn enter_on_a_focus_without_an_action_is_inert_on_both_paths() {
        let doc = document();
        // Node 0 is the root element and node 2 is text: neither takes focus, but a focus value can
        // still be set from outside. Both key routes must agree that Enter and Space do nothing.
        for stale in [0, 2] {
            let mut owner = FocusOwner { focus: Some(stale) };
            assert_eq!(owner.handle_key(&doc, "Return", false), FocusKey::Ignored);
            assert_eq!(owner.handle_key(&doc, "space", false), FocusKey::Ignored);
            assert_eq!(
                owner.handle_key_in_order("Return", false, &FocusOrder::build(&doc, |_| true)),
                FocusKey::Ignored
            );
            assert_eq!(
                owner.focus(),
                Some(stale),
                "an inert key keeps the focus value"
            );
        }
    }
}
