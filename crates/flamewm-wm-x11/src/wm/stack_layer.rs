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

/// One restack step: place `frame` directly under `sibling`, or raise `frame` to the top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LayerMove {
    Under { frame: Window, sibling: Window },
    Top { frame: Window },
}

/// Restack plan for a misplaced bottom-to-top `(frame, layer)` list. The anchor is the lowest
/// non-Below frame. Below frames above it go directly under it first, in bottom-to-top order,
/// while the anchor still holds its place. Above frames are raised to the top afterwards, in
/// bottom-to-top order. Below frames already under the anchor get no move.
#[must_use]
pub(super) fn layer_moves(stack: &[(Window, Option<StackLayer>)]) -> Vec<LayerMove> {
    let Some(anchor_index) = stack
        .iter()
        .position(|(_, layer)| *layer != Some(StackLayer::Below))
    else {
        return Vec::new();
    };
    let anchor = stack[anchor_index].0;
    let unders = stack[anchor_index + 1..]
        .iter()
        .filter(|(_, layer)| *layer == Some(StackLayer::Below))
        .map(|(frame, _)| LayerMove::Under {
            frame: *frame,
            sibling: anchor,
        });
    let tops = stack
        .iter()
        .filter(|(_, layer)| *layer == Some(StackLayer::Above))
        .map(|(frame, _)| LayerMove::Top { frame: *frame });
    unders.chain(tops).collect()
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
        let tree = self.query_root_tree()?;
        let restacked = self.enforce_stack_layers_from_tree(&tree)?;
        self.publish_client_list_from_tree(tree_reusable(!restacked).then_some(&tree))
    }

    /// Restacks only the frames that sit outside their layer. Below frames go directly under the
    /// lowest normal or above frame (never under the desktop), Above frames go to the top.
    pub(super) fn enforce_stack_layers(&mut self) -> Result<(), ReplyError> {
        if self.stack_layers.is_empty() && !self.switcher.is_open() {
            return self.raise_reveal_strips();
        }
        let tree = self.query_root_tree()?;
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
        let moves = layer_moves(&ordered);
        for mv in &moves {
            let (frame, aux) = match *mv {
                LayerMove::Under { frame, sibling } => (
                    frame,
                    ConfigureWindowAux::new()
                        .sibling(sibling)
                        .stack_mode(StackMode::BELOW),
                ),
                LayerMove::Top { frame } => (
                    frame,
                    ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
                ),
            };
            self.conn.configure_window(frame, &aux)?;
        }
        self.raise_reveal_strips()?;
        self.lift_switcher_cards()?;
        Ok(!moves.is_empty())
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
    /// Marks the switcher cards among `windows` (`_NET_WM_WINDOW_TYPE`, `_NET_WM_STATE`).
    /// Managed frames are never cards and are not asked. Every request is sent before the first
    /// reply is read, so the whole root child list costs one round trip, not two per window.
    fn root_entries(&self, windows: &[Window]) -> Vec<RootEntry> {
        let request = |window: Window, property: Atom| {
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
        };
        let pending: Vec<_> = windows
            .iter()
            .map(|&window| {
                let cookies = (!self.frame_to_client.contains_key(&window)).then(|| {
                    (
                        request(window, self.atoms.net_wm_window_type),
                        request(window, self.atoms.net_wm_state),
                    )
                });
                (window, cookies)
            })
            .collect();
        pending
            .into_iter()
            .map(|(window, cookies)| {
                let card = cookies.is_some_and(|(types, state)| {
                    let types = types.and_then(|cookie| cookie.reply().ok());
                    let state = state.and_then(|cookie| cookie.reply().ok());
                    is_switcher_card(
                        types.is_some_and(|reply| {
                            reply.value32().is_some_and(|mut atoms| {
                                atoms.any(|atom| atom == self.atoms.net_wm_window_type_notification)
                            })
                        }),
                        state.is_some_and(|reply| {
                            reply.value32().is_some_and(|mut atoms| {
                                atoms.any(|atom| atom == self.atoms.net_wm_state_above)
                            })
                        }),
                    )
                });
                RootEntry { window, card }
            })
            .collect()
    }

    /// Re-lifts the switcher card after any restack while a session is open. Reads a fresh root
    /// tree: the caller's snapshot may predate the restack, and the strips raised last can sit
    /// above a card. Costs nothing while the switcher is closed.
    pub(super) fn lift_switcher_cards(&mut self) -> Result<(), ReplyError> {
        if !self.switcher.is_open() {
            return Ok(());
        }
        let tree = self.query_root_tree()?;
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
        let raise = cards_to_raise(&self.root_entries(&tree.children));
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

    /// Applies `moves` to a bottom-to-top list of frames and returns the resulting order.
    fn apply_moves(mut order: Vec<Window>, moves: &[LayerMove]) -> Vec<Window> {
        for mv in moves {
            match *mv {
                LayerMove::Under { frame, sibling } => {
                    order.retain(|w| *w != frame);
                    let at = order
                        .iter()
                        .position(|w| *w == sibling)
                        .expect("sibling is in the stack");
                    order.insert(at, frame);
                }
                LayerMove::Top { frame } => {
                    order.retain(|w| *w != frame);
                    order.push(frame);
                }
            }
        }
        order
    }

    #[test]
    fn below_frame_above_a_bottom_above_frame_ends_under_the_normal_frame() {
        // Bottom to top: Above(1), Normal(2), Below(3). The Below frame must not stay above 2.
        let stack = [
            (1, Some(StackLayer::Above)),
            (2, None),
            (3, Some(StackLayer::Below)),
        ];
        let moves = layer_moves(&stack);
        assert_eq!(
            moves,
            vec![
                LayerMove::Under {
                    frame: 3,
                    sibling: 1
                },
                LayerMove::Top { frame: 1 },
            ]
        );
        assert_eq!(apply_moves(vec![1, 2, 3], &moves), vec![3, 2, 1]);
    }

    #[test]
    fn several_below_frames_above_the_anchor_keep_their_order() {
        let stack = [
            (1, Some(StackLayer::Above)),
            (2, Some(StackLayer::Below)),
            (3, Some(StackLayer::Below)),
            (4, None),
        ];
        let moves = layer_moves(&stack);
        assert_eq!(apply_moves(vec![1, 2, 3, 4], &moves), vec![2, 3, 4, 1]);
    }

    #[test]
    fn below_frames_already_under_the_anchor_get_no_move() {
        let stack = [
            (2, Some(StackLayer::Below)),
            (1, None),
            (3, Some(StackLayer::Below)),
        ];
        assert_eq!(
            layer_moves(&stack),
            vec![LayerMove::Under {
                frame: 3,
                sibling: 1
            }]
        );
        assert_eq!(
            layer_moves(&[(1, Some(StackLayer::Below)), (2, None)]).len(),
            0
        );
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
