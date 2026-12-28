//! Keyboard focus routing for controller events.
//!
//! Owns the focus state machine, the focus-reveal scroll walk, and the test hook that drives
//! them. The `lib.rs` facade keeps the public API and calls the router through a typed seam.

use flamewm_render_core::layout::Viewport;
use flamewm_render_core::{ChangeMark, LayoutChange};
use flamewm_ui_document::focus::{FocusKey, FocusOrder, FocusOwner, action_for};

use crate::surface_runtime::LayoutMemo;
use crate::{UiActionEvent, UiActionPhase, UiControllerEvent, UiKeyPhase};

/// Text the X11 layer types for a key press, delivered as a `keyboard.input` action right after
/// that press. Focus activation consumes the press, so this text must not reach a field the
/// activation just focused.
const KEYBOARD_INPUT_ACTION: &str = "keyboard.input";

/// Turns controller events into the events a window handler receives while keyboard focus is on.
/// Keeps the focus owner and its cached traversal order across presses, plus whether the next
/// typed text belongs to a key press that focus consumed.
#[derive(Debug, Default)]
pub(crate) struct KeyboardRouter {
    text_of_activating_press: bool,
    /// Last layout used by the focus-reveal walk, reused while the document
    /// revisions and viewport are unchanged.
    layout_memo: LayoutMemo,
    /// Focus state kept across key presses instead of rebuilt from the document each time.
    focus: FocusOwner,
    /// Focusable order cached against the document change mark.
    order: FocusOrderCache,
}

/// Cached focus traversal order. Visibility mutations bump either the layout revision
/// (`set_visible`'s full path) or the geometry revision (isolated absolute box), never the
/// paint revision, so `Unchanged` and `Paint` both prove the order is still valid. That
/// matters because moving focus itself is paint-only: invalidating on it would rebuild the
/// order on every Tab. `Geometry` is treated conservatively because it may hide a subtree.
#[derive(Debug, Default)]
struct FocusOrderCache {
    mark: Option<ChangeMark>,
    order: FocusOrder,
}

impl FocusOrderCache {
    fn order(&mut self, document: &flamewm_render_core::RuntimeDocument) -> &FocusOrder {
        let valid = self.mark.is_some_and(|mark| {
            matches!(
                document.change_since(mark),
                LayoutChange::Unchanged | LayoutChange::Paint
            )
        });
        if !valid {
            self.order = FocusOrder::build(document.compiled(), |index| {
                document.is_effectively_visible(index)
            });
            self.mark = Some(document.change_mark());
        }
        &self.order
    }
}

/// Events produced by one routing pass. The common paths (pass-through, captured keys,
/// a single synthesized event) stay inline; only a full activation press/release pair
/// needs the heap-backed `Many`.
#[derive(Debug)]
pub(crate) enum RoutedEvents {
    Empty,
    One(UiControllerEvent),
    Many(Vec<UiControllerEvent>),
}

/// Owning iterator for [`RoutedEvents`], so delivery can consume the batch without
/// re-allocating a `Vec` for single-event paths.
#[derive(Debug)]
pub(crate) enum RoutedEventsIntoIter {
    Empty,
    One(Option<UiControllerEvent>),
    Many(std::vec::IntoIter<UiControllerEvent>),
}

impl Iterator for RoutedEventsIntoIter {
    type Item = UiControllerEvent;

    fn next(&mut self) -> Option<UiControllerEvent> {
        match self {
            Self::Empty => None,
            Self::One(event) => event.take(),
            Self::Many(events) => events.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Empty => (0, Some(0)),
            Self::One(event) => (
                usize::from(event.is_some()),
                Some(usize::from(event.is_some())),
            ),
            Self::Many(events) => events.size_hint(),
        }
    }
}

impl IntoIterator for RoutedEvents {
    type Item = UiControllerEvent;
    type IntoIter = RoutedEventsIntoIter;

    fn into_iter(self) -> Self::IntoIter {
        match self {
            Self::Empty => RoutedEventsIntoIter::Empty,
            Self::One(event) => RoutedEventsIntoIter::One(Some(event)),
            Self::Many(events) => RoutedEventsIntoIter::Many(events.into_iter()),
        }
    }
}

impl KeyboardRouter {
    /// `captured` windows (an open text field, an armed recorder) keep every key. Focus activation
    /// becomes a press and release pair: archiver acts on press, Settings acts on release.
    pub(crate) fn route_events(
        &mut self,
        document: &mut flamewm_render_core::RuntimeDocument,
        event: UiControllerEvent,
        captured: bool,
        viewport: Viewport,
    ) -> RoutedEvents {
        if matches!(event, UiControllerEvent::Key(_)) {
            self.text_of_activating_press = false;
        }
        if self.text_of_activating_press && is_keyboard_text(&event) {
            self.text_of_activating_press = false;
            return RoutedEvents::Empty;
        }
        if captured {
            return RoutedEvents::One(event);
        }
        // `route_focus` only transforms Key+Press. Moving other events straight through
        // avoids cloning their action/text/drag payloads on every pointer event.
        if !matches!(&event, UiControllerEvent::Key(key) if key.phase == UiKeyPhase::Press) {
            return RoutedEvents::One(event);
        }
        // `route_focus` only ever returns the original key or a synthesized action, so the
        // event can be moved in: matching on the variant replaces the old clone-and-compare.
        match route_focus_with(
            document,
            event,
            &mut self.layout_memo,
            viewport,
            &mut self.focus,
            &mut self.order,
        ) {
            None => RoutedEvents::Empty,
            Some(UiControllerEvent::Action(press)) => {
                self.text_of_activating_press = true;
                let release = UiActionEvent {
                    phase: UiActionPhase::Release,
                    ..press.clone()
                };
                RoutedEvents::Many(vec![
                    UiControllerEvent::Action(press),
                    UiControllerEvent::Action(release),
                ])
            }
            Some(other) => RoutedEvents::One(other),
        }
    }

    /// Collecting wrapper kept for callers (tests) that expect a `Vec`.
    #[cfg(test)]
    pub(crate) fn route(
        &mut self,
        document: &mut flamewm_render_core::RuntimeDocument,
        event: UiControllerEvent,
        captured: bool,
        viewport: Viewport,
    ) -> Vec<UiControllerEvent> {
        self.route_events(document, event, captured, viewport)
            .into_iter()
            .collect()
    }
}

fn is_keyboard_text(event: &UiControllerEvent) -> bool {
    matches!(
        event,
        UiControllerEvent::Action(action)
            if action.action == KEYBOARD_INPUT_ACTION && action.text.is_some()
    )
}

/// Routes one controller event through the window's keyboard focus. The focused node lives on
/// the document, so the focus owner is rebuilt from it per key and the render path mirrors it
/// into `InteractionState::focus`. `None` means focus consumed the key (Tab traversal). Enter and
/// Space on a focused node return the synthesized press of its `data-action`. Any other event is
/// returned unchanged for the window's handler.
#[cfg(any(test, feature = "test-support"))]
fn route_focus(
    document: &mut flamewm_render_core::RuntimeDocument,
    event: UiControllerEvent,
    layout: &mut LayoutMemo,
    viewport: Viewport,
) -> Option<UiControllerEvent> {
    // Fresh state: the stateless entry points (tests, the focus probe) keep the exact
    // per-press behavior; the router's persistent path goes through `route_focus_with`.
    route_focus_with(
        document,
        event,
        layout,
        viewport,
        &mut FocusOwner::default(),
        &mut FocusOrderCache::default(),
    )
}

fn route_focus_with(
    document: &mut flamewm_render_core::RuntimeDocument,
    event: UiControllerEvent,
    layout: &mut LayoutMemo,
    viewport: Viewport,
    owner: &mut FocusOwner,
    order: &mut FocusOrderCache,
) -> Option<UiControllerEvent> {
    let UiControllerEvent::Key(key) = &event else {
        return Some(event);
    };
    if key.phase != UiKeyPhase::Press {
        return Some(event);
    }
    let traversal = matches!(key.key.as_str(), "Tab" | "ISO_Left_Tab");
    let shift = key.modifiers.iter().any(|modifier| modifier == "Shift");
    // The document stays the focus authority (pointer focus can move it between keys);
    // syncing is O(1) and keeps the persistent owner exact.
    owner.set(document.compiled(), document.focus());
    let routed = if traversal {
        owner.handle_key_in_order(&key.key, shift, order.order(document))
    } else {
        owner.handle_key_where(document.compiled(), &key.key, shift, |index| {
            document.is_effectively_visible(index)
        })
    };
    match routed {
        FocusKey::Moved => {
            document.set_focus(owner.focus());
            reveal_focus(document, layout, viewport);
            None
        }
        FocusKey::Ignored if traversal => None,
        FocusKey::Ignored => Some(event),
        FocusKey::Activate(index) => match action_for(document.compiled(), index) {
            Some(action) => Some(UiControllerEvent::Action(UiActionEvent {
                action: action.to_owned(),
                phase: UiActionPhase::Press,
                inside: true,
                button: 1,
                modifiers: 0,
                x: 0.0,
                y: 0.0,
                text: None,
            })),
            None => Some(event),
        },
    }
}

/// Scrolls each `overflow-y: auto|scroll` ancestor of the focused node just enough to show it, so
/// Tab never lands on a clipped row (the Settings nav case). Same walk and `reveal_delta` rule as
/// render-x11 `reveal_focus`: browser `scrollIntoView` nearest alignment, WAI-ARIA focus visibility.
fn reveal_focus(
    document: &mut flamewm_render_core::RuntimeDocument,
    layout: &mut LayoutMemo,
    viewport: Viewport,
) {
    let Some(focus) = document.focus() else {
        return;
    };
    let layout = layout.layout_at(document, viewport);
    let Some(entry) = layout.boxes.get(focus as usize) else {
        return;
    };
    let mut node = entry.rect;
    let interaction = flamewm_render_core::InteractionState {
        focus: Some(focus),
        ..Default::default()
    };
    let mut ancestor = document.compiled().nodes[focus as usize].parent;
    while let Some(index) = ancestor {
        let style = document.runtime_style_cow(index, interaction);
        if matches!(
            style.overflow_y,
            flamewm_render_core::Overflow::Auto | flamewm_render_core::Overflow::Scroll
        ) {
            let view = layout.boxes[index as usize].rect;
            let (dx, dy) = flamewm_render_core::reveal_delta(view, node);
            if dx != 0.0 || dy != 0.0 {
                let before = document.scroll_offset(index);
                let metrics = layout.metrics_for(index, before);
                let after = document.apply_scroll_delta(
                    index,
                    flamewm_render_core::ScrollDelta { dx, dy },
                    (metrics.max_x, metrics.max_y),
                );
                node.x -= after.offset_x - before.offset_x;
                node.y -= after.offset_y - before.offset_y;
            }
        }
        ancestor = document.compiled().nodes[index as usize].parent;
    }
}

/// Where the control with a given action sits after Tab reveals it. `row` and `viewport` are
/// `[x, y, width, height]` in window space; `offset_y` is the nearest scroll ancestor's scroll.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug, PartialEq)]
pub struct FocusProbe {
    pub action: String,
    pub row: [f32; 4],
    pub viewport: [f32; 4],
    pub offset_y: f32,
}

/// Test hook: presses Tab on a real window document, as the event loop does, until the control
/// with `action` takes focus. Reports its painted rect against its nearest scrolling ancestor.
#[cfg(any(test, feature = "test-support"))]
pub fn tab_to_action_for_test(
    document: crate::UiDocument,
    extent: (f32, f32),
    action: &str,
    max_presses: usize,
) -> Option<FocusProbe> {
    let (mut runtime, _, _, _, _) = document.into_parts();
    // The retained extent the render path would lay out at; no mirror write.
    let viewport = Viewport::new(extent.0, extent.1, runtime.ui_scale());
    let mut layout_memo = LayoutMemo::default();
    for _ in 0..max_presses {
        let tab = UiControllerEvent::Key(crate::UiKeyEvent {
            phase: UiKeyPhase::Press,
            modifiers: Vec::new(),
            key: "Tab".to_owned(),
            text: None,
        });
        if route_focus(&mut runtime, tab, &mut layout_memo, viewport).is_some() {
            return None;
        }
        let focus = runtime.focus()?;
        if action_for(runtime.compiled(), focus) != Some(action) {
            continue;
        }
        let layout = layout_memo.layout_at(&runtime, viewport);
        let row = layout.boxes.get(focus as usize)?.rect;
        let mut ancestor = runtime.compiled().nodes[focus as usize].parent;
        while let Some(index) = ancestor {
            let style =
                runtime.runtime_style_cow(index, flamewm_render_core::InteractionState::default());
            if matches!(
                style.overflow_y,
                flamewm_render_core::Overflow::Auto | flamewm_render_core::Overflow::Scroll
            ) {
                let offset = runtime.scroll_offset(index);
                let view = layout.boxes[index as usize].rect;
                return Some(FocusProbe {
                    action: action.to_owned(),
                    row: [row.x, row.y - offset.offset_y, row.width, row.height],
                    viewport: [view.x, view.y, view.width, view.height],
                    offset_y: offset.offset_y,
                });
            }
            ancestor = runtime.compiled().nodes[index as usize].parent;
        }
        return None;
    }
    None
}

#[cfg(test)]
mod tests {
    use flamewm_render_core::{
        Color, ColorValue, CompiledDocument, CompiledNode, InteractionState, NodeKind,
        RuntimeDocument, Style,
    };

    use super::{KEYBOARD_INPUT_ACTION, KeyboardRouter, LayoutMemo};
    use crate::surface_runtime::document_viewport;
    use crate::{UiActionEvent, UiActionPhase, UiControllerEvent, UiKeyEvent, UiKeyPhase};

    /// Routes one event with a fresh layout memo; memo reuse itself is covered
    /// by the validity-key tests in `surface_runtime`.
    fn route_focus(
        document: &mut RuntimeDocument,
        event: UiControllerEvent,
    ) -> Option<UiControllerEvent> {
        let viewport = document_viewport(document);
        super::route_focus(document, event, &mut LayoutMemo::default(), viewport)
    }

    /// Three-argument router seam for tests: reads the document-only viewport.
    impl KeyboardRouter {
        fn route_test(
            &mut self,
            document: &mut RuntimeDocument,
            event: UiControllerEvent,
            captured: bool,
        ) -> Vec<UiControllerEvent> {
            let viewport = document_viewport(document);
            self.route(document, event, captured, viewport)
        }
    }

    fn button(action: &'static str) -> CompiledNode {
        CompiledNode {
            action: std::borrow::Cow::Borrowed(action),
            ..crate::test_support::compiled_node("", NodeKind::Element)
        }
    }

    /// 0 root, 1 button `ar.prev`, 2 label, 3 button `ar.next`.
    fn window_document() -> RuntimeDocument {
        RuntimeDocument::new(CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes: vec![button(""), button("ar.prev"), button(""), button("ar.next")],
        })
        .expect("fixture validates")
    }

    fn key(
        name: &str,
        phase: UiKeyPhase,
        modifiers: &[&str],
        text: Option<&str>,
    ) -> UiControllerEvent {
        UiControllerEvent::Key(UiKeyEvent {
            phase,
            modifiers: modifiers.iter().map(|m| (*m).to_owned()).collect(),
            key: name.to_owned(),
            text: text.map(str::to_owned),
        })
    }

    fn press(action: &str) -> UiControllerEvent {
        UiControllerEvent::Action(UiActionEvent {
            action: action.to_owned(),
            phase: UiActionPhase::Press,
            inside: true,
            button: 1,
            modifiers: 0,
            x: 0.0,
            y: 0.0,
            text: None,
        })
    }

    /// 0 root, 1 `overflow-y: scroll` 40px list, 2..=6 twenty-pixel rows with actions.
    fn scroll_list_document() -> RuntimeDocument {
        let list = flamewm_render_core::Style {
            width: flamewm_render_core::Length::Px(100.0),
            height: flamewm_render_core::Length::Px(40.0),
            overflow_y: flamewm_render_core::Overflow::Scroll,
            ..Default::default()
        };
        let mut nodes = vec![
            crate::test_support::compiled_node("", NodeKind::Element),
            CompiledNode {
                style: std::sync::Arc::new(list),
                ..crate::test_support::compiled_node("", NodeKind::Element)
            },
        ];
        for index in 2..=6u32 {
            let row = flamewm_render_core::Style {
                width: flamewm_render_core::Length::Px(100.0),
                height: flamewm_render_core::Length::Px(20.0),
                ..Default::default()
            };
            nodes.push(CompiledNode {
                style: std::sync::Arc::new(row),
                action: std::borrow::Cow::Owned(format!("row.{index}")),
                ..crate::test_support::compiled_node("", NodeKind::Element)
            });
        }
        nodes[0].first_child = Some(1);
        nodes[1].parent = Some(0);
        nodes[1].first_child = Some(2);
        for (index, node) in nodes.iter_mut().enumerate().take(7).skip(2) {
            node.parent = Some(1);
            node.next_sibling = (index < 6).then_some(index as u32 + 1);
        }
        RuntimeDocument::new(CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes,
        })
        .expect("fixture validates")
    }

    #[test]
    fn tab_into_clipped_row_scrolls_its_scroll_container() {
        let mut document = scroll_list_document();
        document.set_focus(Some(5));
        assert_eq!(
            route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None)),
            None
        );
        assert_eq!(document.focus(), Some(6));
        assert!(document.scroll_offset(1).offset_y > 0.0);
    }

    #[test]
    fn tab_walks_focusable_controls_in_order_and_writes_document_focus() {
        let mut document = window_document();
        assert_eq!(
            route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None)),
            None
        );
        assert_eq!(document.focus(), Some(1));
        assert_eq!(
            route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None)),
            None
        );
        assert_eq!(document.focus(), Some(3));
        assert_eq!(
            route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None)),
            None
        );
        assert_eq!(document.focus(), Some(1), "wraps to the first control");
        assert_eq!(
            route_focus(
                &mut document,
                key("ISO_Left_Tab", UiKeyPhase::Press, &["Shift"], None)
            ),
            None
        );
        assert_eq!(document.focus(), Some(3), "Shift+Tab wraps backwards");
    }

    #[test]
    fn enter_and_space_activate_the_focused_control_only() {
        let mut document = window_document();
        assert_eq!(
            route_focus(&mut document, key("Return", UiKeyPhase::Press, &[], None)),
            Some(key("Return", UiKeyPhase::Press, &[], None)),
            "nothing focused: Enter goes to the window"
        );
        route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None));
        route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None));
        assert_eq!(
            route_focus(&mut document, key("Return", UiKeyPhase::Press, &[], None)),
            Some(press("ar.next"))
        );
        assert_eq!(
            route_focus(
                &mut document,
                key("Space", UiKeyPhase::Press, &[], Some(" "))
            ),
            Some(press("ar.next")),
            "X11 canonical Space name activates"
        );
        assert_eq!(document.focus(), Some(3), "activation keeps focus in place");
    }

    fn release(action: &str) -> UiControllerEvent {
        let UiControllerEvent::Action(press) = press(action) else {
            unreachable!("press helper builds an action");
        };
        UiControllerEvent::Action(UiActionEvent {
            phase: UiActionPhase::Release,
            ..press
        })
    }

    fn typed(text: &str) -> UiControllerEvent {
        UiControllerEvent::Action(UiActionEvent {
            action: KEYBOARD_INPUT_ACTION.to_owned(),
            phase: UiActionPhase::Release,
            inside: true,
            button: 0,
            modifiers: 0,
            x: 0.0,
            y: 0.0,
            text: Some(text.to_owned()),
        })
    }

    #[test]
    fn activation_delivers_press_then_release_to_the_focused_control() {
        let mut document = window_document();
        let mut router = KeyboardRouter::default();
        route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None));
        route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None));
        assert_eq!(
            router.route_test(
                &mut document,
                key("Space", UiKeyPhase::Press, &[], Some(" ")),
                false
            ),
            vec![press("ar.next"), release("ar.next")],
            "press first (archiver acts on press), then release (Settings acts on release)"
        );
        let space_release = key("Space", UiKeyPhase::Release, &[], Some(" "));
        assert_eq!(
            router.route_test(&mut document, space_release.clone(), false),
            vec![space_release]
        );
    }

    #[test]
    fn text_typed_by_the_activating_press_never_reaches_the_focused_field() {
        // X11 emits the press's text right after the press. Enter's "\r" would end the search
        // field the activation just focused, and Space's " " would type into it.
        let mut document = window_document();
        let mut router = KeyboardRouter::default();
        route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None));
        assert_ne!(
            router.route_test(
                &mut document,
                key("Return", UiKeyPhase::Press, &[], Some("\r")),
                false
            ),
            Vec::new()
        );
        assert_eq!(
            router.route_test(&mut document, typed("\r"), false),
            Vec::new(),
            "activating text dropped"
        );
        assert_eq!(
            router.route_test(&mut document, typed("x"), false),
            vec![typed("x")],
            "later text flows"
        );
        assert_ne!(
            router.route_test(
                &mut document,
                key("Escape", UiKeyPhase::Press, &[], None),
                false
            ),
            Vec::new()
        );
        assert_eq!(
            router.route_test(&mut document, typed("y"), false),
            vec![typed("y")]
        );
    }

    #[test]
    fn captured_window_keeps_tab_space_and_enter_for_its_own_owner() {
        let mut document = window_document();
        route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None));
        assert_eq!(document.focus(), Some(1));
        for event in [
            key("Tab", UiKeyPhase::Press, &[], None),
            key("ISO_Left_Tab", UiKeyPhase::Press, &["Shift"], None),
            key("Return", UiKeyPhase::Press, &[], Some("\r")),
            key("Space", UiKeyPhase::Press, &[], Some(" ")),
        ] {
            assert_eq!(
                KeyboardRouter::default().route_test(&mut document, event.clone(), true),
                vec![event]
            );
        }
        assert_eq!(
            document.focus(),
            Some(1),
            "captured keys never move focus or activate"
        );
    }

    #[test]
    fn uncaptured_window_routes_tab_and_escape_as_before() {
        let mut document = window_document();
        assert_eq!(
            KeyboardRouter::default()
                .route_test(
                    &mut document,
                    key("Tab", UiKeyPhase::Press, &[], None),
                    false
                )
                .len(),
            0
        );
        assert_eq!(document.focus(), Some(1));
        let escape = key("Escape", UiKeyPhase::Press, &[], None);
        assert_eq!(
            KeyboardRouter::default().route_test(&mut document, escape.clone(), false),
            vec![escape]
        );
        assert_eq!(document.focus(), Some(1));
    }

    #[test]
    fn non_focus_keys_and_releases_pass_through_unchanged() {
        let mut document = window_document();
        route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None));
        let escape = key("Escape", UiKeyPhase::Press, &[], None);
        assert_eq!(route_focus(&mut document, escape.clone()), Some(escape));
        let release = key("Tab", UiKeyPhase::Release, &[], None);
        assert_eq!(route_focus(&mut document, release.clone()), Some(release));
        assert_eq!(document.focus(), Some(1), "neither key moves focus");
    }

    #[test]
    fn non_press_events_pass_through_without_touching_focus() {
        let mut document = window_document();
        route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None));
        let focus = document.focus();
        let events = [
            key("Tab", UiKeyPhase::Release, &[], Some("\r")),
            press("open.menu"),
            UiControllerEvent::Resized {
                width: 42,
                height: 24,
            },
            UiControllerEvent::Visibility { obscured: true },
            UiControllerEvent::FocusLost,
        ];
        for event in events {
            let expected = event.clone();
            assert_eq!(
                KeyboardRouter::default().route_test(&mut document, event, false),
                vec![expected]
            );
        }
        assert_eq!(document.focus(), focus, "pass-through must not move focus");
    }

    #[test]
    fn window_without_focusable_controls_consumes_tab_and_keeps_no_focus() {
        let mut document = RuntimeDocument::new(CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes: vec![button("")],
        })
        .expect("fixture validates");
        assert_eq!(
            route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None)),
            None
        );
        assert_eq!(document.focus(), None);
    }

    /// Focusable control with the shared ring as its `:focus-visible` style, as the compiler emits.
    fn ringed_button(id: &str, action: &'static str) -> CompiledNode {
        CompiledNode {
            action: std::borrow::Cow::Borrowed(action),
            focus_style: Some(std::sync::Arc::new(Style {
                border_width: 1.0,
                border_color: ColorValue::Literal(RING),
                ..Style::default()
            })),
            ..crate::test_support::compiled_node(id, NodeKind::Element)
        }
    }

    const RING: Color = Color {
        r: 0x3d,
        g: 0xae,
        b: 0xe9,
        a: 0xff,
    };

    /// The style the render path resolves for `index` at the document's current focus.
    fn painted_style(document: &RuntimeDocument, index: u32) -> Style {
        let interaction = InteractionState {
            focus: document.focus(),
            ..InteractionState::default()
        };
        interaction
            .style_for(index, &document.compiled().nodes[index as usize])
            .clone()
    }

    #[test]
    fn tab_paints_the_focus_ring_on_the_focused_control_and_skips_hidden_ones() {
        let mut document = RuntimeDocument::new(CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes: vec![
                crate::test_support::compiled_node("root", NodeKind::Element),
                ringed_button("first", "ar.first"),
                ringed_button("hidden", "ar.hidden"),
                ringed_button("last", "ar.last"),
            ],
        })
        .expect("fixture validates");
        document
            .set_visible("hidden", false)
            .expect("hidden node exists");
        assert_eq!(
            painted_style(&document, 1).border_width,
            0.0,
            "no ring before Tab"
        );

        route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None));
        assert_eq!(document.focus(), Some(1));
        let ring = painted_style(&document, 1);
        assert_eq!(
            (ring.border_width, ring.border_color),
            (1.0, ColorValue::Literal(RING))
        );

        route_focus(&mut document, key("Tab", UiKeyPhase::Press, &[], None));
        assert_eq!(document.focus(), Some(3), "the hidden control is skipped");
        assert_eq!(painted_style(&document, 3).border_width, 1.0);
        assert_eq!(
            painted_style(&document, 1).border_width,
            0.0,
            "the ring moves off the old control"
        );
    }
}
