//! `_NET_WM_STATE_ABOVE` / `_NET_WM_STATE_BELOW` as a stacking layer.
//!
//! The server stacking order stays authoritative. Raises (focus, map) may push an above-layer
//! frame under a normal one, so after any raise the frames are checked against the layer order
//! Below < Normal < Above and only the misplaced ones are restacked, preserving relative order.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StackLayer {
    Above,
    Below,
}

/// Rank of a frame in the desired bottom-to-top order: Below, then normal, then Above.
fn layer_rank(layer: Option<StackLayer>) -> u8 {
    match layer {
        Some(StackLayer::Below) => 0,
        None => 1,
        Some(StackLayer::Above) => 2,
    }
}

/// A root snapshot is reusable for EWMH publish only when no client frame was restacked
/// after it was read. Pure decision so the protocol count is testable without a display.
#[must_use]
pub(super) fn tree_reusable(no_frame_restack: bool) -> bool {
    no_frame_restack
}

/// True when a bottom-to-top list of `(frame, layer)` violates the layer order.
pub(super) fn layers_misplaced(stack: &[(Window, Option<StackLayer>)]) -> bool {
    stack
        .windows(2)
        .any(|pair| layer_rank(pair[0].1) > layer_rank(pair[1].1))
}

impl<C: Connection> Wm<'_, C> {
    /// Sets or clears `client`'s layer and restores the stacking order.
    pub(super) fn set_stack_layer(
        &mut self,
        client: Window,
        layer: Option<StackLayer>,
    ) -> Result<(), ReplyError> {
        let current = self.stack_layers.get(&client).copied();
        if current == layer {
            // Identical layer: no restack and no client-list republish.
            return Ok(());
        }
        match layer {
            Some(layer) => self.stack_layers.insert(client, layer),
            None => self.stack_layers.remove(&client),
        };
        // Publish the layer as `_NET_WM_STATE_ABOVE/BELOW` so clients and later rewrites agree.
        self.publish_window_state(client)?;
        // One root tree read serves both the layer check and the EWMH stacking list.
        // Only a corrective restack invalidates that snapshot.
        workspace_counters().query_tree.increment();
        let tree = self.conn.query_tree(self.screen().root)?.reply()?;
        let restacked = self.enforce_stack_layers_from_tree(&tree)?;
        self.publish_client_list_from_tree(tree_reusable(!restacked).then_some(&tree))
    }

    /// Restacks only the frames that sit outside their layer. Below frames go directly under the
    /// lowest normal or above frame (never under the desktop), Above frames go to the top.
    pub(super) fn enforce_stack_layers(&mut self) -> Result<(), ReplyError> {
        if self.stack_layers.is_empty() && !self.switcher.is_open() {
            return self.raise_reveal_strips();
        }
        workspace_counters().query_tree.increment();
        let tree = self.conn.query_tree(self.screen().root)?.reply()?;
        let restacked = self.enforce_stack_layers_from_tree(&tree)?;
        // A corrective restack invalidates the snapshot for `_NET_CLIENT_LIST_STACKING`;
        // publishing from the stale tree would keep the old order observable.
        self.publish_client_list_from_tree(tree_reusable(!restacked).then_some(&tree))
    }

    /// Enforce layers against one already-read root tree. Returns `true` when client frames
    /// were restacked, which makes the snapshot stale for `_NET_CLIENT_LIST_STACKING`.
    /// Reveal strips restacked at the end are never managed frames, so they do not invalidate
    /// the client order in `tree`.
    pub(super) fn enforce_stack_layers_from_tree(
        &mut self,
        tree: &x11rb::protocol::xproto::QueryTreeReply,
    ) -> Result<bool, ReplyError> {
        if self.stack_layers.is_empty() {
            self.raise_reveal_strips()?;
            self.lift_switcher_cards()?;
            return Ok(false);
        }
        let ordered: Vec<(Window, Option<StackLayer>)> = tree
            .children
            .iter()
            .filter_map(|frame| {
                let client = self.frame_to_client.get(frame)?;
                Some((*frame, self.stack_layers.get(client).copied()))
            })
            .collect();
        if !layers_misplaced(&ordered) {
            self.raise_reveal_strips()?;
            self.lift_switcher_cards()?;
            return Ok(false);
        }
        let anchor = ordered
            .iter()
            .find(|(_, layer)| *layer != Some(StackLayer::Below))
            .map(|(frame, _)| *frame);
        let mut restacked = false;
        for (frame, layer) in &ordered {
            match (layer, anchor) {
                (Some(StackLayer::Below), Some(anchor)) => {
                    // Forward order: each lands directly under the anchor, so earlier (lower)
                    // Below frames end up beneath later ones.
                    self.conn.configure_window(
                        *frame,
                        &ConfigureWindowAux::new()
                            .sibling(anchor)
                            .stack_mode(StackMode::BELOW),
                    )?;
                    restacked = true;
                }
                (Some(StackLayer::Above), _) => {
                    self.conn.configure_window(
                        *frame,
                        &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
                    )?;
                    restacked = true;
                }
                _ => {}
            }
        }
        self.raise_reveal_strips()?;
        self.lift_switcher_cards()?;
        Ok(restacked)
    }
}

/// One root child in bottom-to-top order. `card` marks an unmanaged switcher card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RootEntry {
    pub(super) window: Window,
    pub(super) card: bool,
}

/// An unmanaged window is a switcher card when it is typed `_NET_WM_WINDOW_TYPE_NOTIFICATION`
/// and asks for `_NET_WM_STATE_ABOVE`. The shell's overlay surfaces set both (see
/// `set_window_role` in flamewm-render-x11).
#[must_use]
pub(super) const fn is_switcher_card(notification: bool, above: bool) -> bool {
    notification && above
}

/// Cards that must be restacked to the top, in bottom-to-top order. Empty when every card
/// already sits above every other root child (the topmost non-card, such as a fullscreen frame).
#[must_use]
pub(super) fn cards_to_raise(stack: &[RootEntry]) -> Vec<Window> {
    let Some(top_other) = stack.iter().rposition(|entry| !entry.card) else {
        return Vec::new();
    };
    let misplaced = stack[..top_other].iter().any(|entry| entry.card);
    if !misplaced {
        return Vec::new();
    }
    stack
        .iter()
        .filter(|entry| entry.card)
        .map(|entry| entry.window)
        .collect()
}

/// Cap on the atoms requested for a window atom list, in 32-bit units. Normal clients set
/// at most a few `_NET_WM_WINDOW_TYPE` / `_NET_WM_STATE` atoms; a client-controlled
/// multi-MB property must not be fetched on every Alt+Tab walk or snapshot turn.
const MAX_WINDOW_TYPE_ATOMS: u32 = 64;

impl<C: Connection> Wm<'_, C> {
    /// Reads a window's atom list for `name` (`_NET_WM_WINDOW_TYPE`, `_NET_WM_STATE`).
    fn window_atom_list(&self, window: Window, property: Atom) -> Vec<Atom> {
        self.conn
            .get_property(
                false,
                window,
                property,
                AtomEnum::ANY,
                0,
                MAX_WINDOW_TYPE_ATOMS,
            )
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map_or_else(Vec::new, |reply| {
                reply.value32().map_or_else(Vec::new, Iterator::collect)
            })
    }

    /// True for an unmanaged root child that is a switcher card. Managed frames never are.
    fn is_switcher_card_window(&self, window: Window) -> bool {
        if self.frame_to_client.contains_key(&window) {
            return false;
        }
        let types = self.window_atom_list(window, self.atoms.net_wm_window_type);
        let state = self.window_atom_list(window, self.atoms.net_wm_state);
        is_switcher_card(
            types.contains(&self.atoms.net_wm_window_type_notification),
            state.contains(&self.atoms.net_wm_state_above),
        )
    }

    /// Re-lifts the switcher card after any restack while a session is open. Reads a fresh root
    /// tree: the caller's snapshot may predate the restack, and the strips raised last can sit
    /// above a card. Costs nothing while the switcher is closed.
    pub(super) fn lift_switcher_cards(&mut self) -> Result<(), ReplyError> {
        if !self.switcher.is_open() {
            return Ok(());
        }
        workspace_counters().query_tree.increment();
        let tree = self.conn.query_tree(self.screen().root)?.reply()?;
        self.raise_switcher_cards(&tree).map(|_| ())
    }

    /// While a switcher session is open, lifts the switcher card above fullscreen and other
    /// raised frames. `tree` is one root tree read the caller already made. Returns `true` when
    /// a card was restacked. Cards are unmanaged, so the EWMH client list stays valid.
    pub(super) fn raise_switcher_cards(
        &mut self,
        tree: &x11rb::protocol::xproto::QueryTreeReply,
    ) -> Result<bool, ReplyError> {
        if !self.switcher.is_open() {
            return Ok(false);
        }
        let stack: Vec<RootEntry> = tree
            .children
            .iter()
            .map(|&window| RootEntry {
                window,
                card: self.is_switcher_card_window(window),
            })
            .collect();
        let raise = cards_to_raise(&stack);
        for card in &raise {
            self.conn.configure_window(
                *card,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )?;
        }
        Ok(!raise.is_empty())
    }
}

#[cfg(test)]
mod stack_layer_tests {
    use super::*;

    #[test]
    fn ordered_layers_are_not_misplaced() {
        let stack = [
            (1, Some(StackLayer::Below)),
            (2, None),
            (3, None),
            (4, Some(StackLayer::Above)),
        ];
        assert!(!layers_misplaced(&stack));
    }

    #[test]
    fn normal_above_an_above_frame_is_misplaced() {
        let stack = [(1, Some(StackLayer::Above)), (2, None)];
        assert!(layers_misplaced(&stack));
    }

    #[test]
    fn above_below_a_normal_frame_is_misplaced_and_below_above_normal_is_not() {
        assert!(layers_misplaced(&[(1, None), (2, Some(StackLayer::Below))]));
        assert!(!layers_misplaced(&[
            (1, Some(StackLayer::Below)),
            (2, None)
        ]));
    }

    #[test]
    fn empty_and_single_stacks_are_never_misplaced() {
        assert!(!layers_misplaced(&[]));
        assert!(!layers_misplaced(&[(1, Some(StackLayer::Above))]));
    }

    #[test]
    fn one_tree_read_is_reused_unless_a_frame_was_restacked() {
        assert!(tree_reusable(true));
        assert!(!tree_reusable(false));
    }

    fn entry(window: Window, card: bool) -> RootEntry {
        RootEntry { window, card }
    }

    #[test]
    fn switcher_card_needs_notification_type_and_above_state() {
        assert!(is_switcher_card(true, true));
        assert!(!is_switcher_card(true, false));
        assert!(!is_switcher_card(false, true));
    }

    #[test]
    fn card_below_a_fullscreen_frame_is_raised() {
        let stack = [entry(1, true), entry(2, false)];
        assert_eq!(cards_to_raise(&stack), vec![1]);
    }

    #[test]
    fn card_under_a_fullscreen_frame_after_a_below_restack_is_raised() {
        // Stack after an enforce pass: Below frame, card, normal frame, fullscreen frame on top.
        let stack = [
            entry(1, false),
            entry(2, true),
            entry(3, false),
            entry(4, false),
        ];
        assert_eq!(cards_to_raise(&stack), vec![2]);
    }

    #[test]
    fn card_already_above_the_fullscreen_frame_is_left_alone() {
        assert_eq!(
            cards_to_raise(&[entry(2, false), entry(1, true)]),
            [] as [u32; 0]
        );
    }

    #[test]
    fn card_under_a_later_non_card_root_child_is_raised() {
        let stack = [entry(1, true), entry(2, false), entry(3, false)];
        assert_eq!(cards_to_raise(&stack), vec![1]);
    }

    #[test]
    fn several_cards_keep_their_relative_order() {
        let stack = [entry(1, true), entry(2, true), entry(3, false)];
        assert_eq!(cards_to_raise(&stack), vec![1, 2]);
    }

    #[test]
    fn no_card_or_no_other_window_raises_nothing() {
        assert_eq!(cards_to_raise(&[]), [] as [u32; 0]);
        assert_eq!(cards_to_raise(&[entry(1, true)]), [] as [u32; 0]);
        assert_eq!(
            cards_to_raise(&[entry(1, false), entry(2, false)]),
            [] as [u32; 0]
        );
    }
}
