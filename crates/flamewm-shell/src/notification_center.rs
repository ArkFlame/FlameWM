//! Notification center projection: history groups to template nodes, and center action parsing.
//!
//! Pure functions only. The notification host owns the surface and the provider, and applies
//! the nodes produced here to `ui/shell/notification-center.html`.

use std::time::{Duration, Instant};

use flamewm_integrations_linux::notification_history::{NotificationHistory, MAX_MUTED_APPS};
use flamewm_integrations_linux::notifications::{NotificationAction, NotificationUrgency};

/// Width of a row's progress track in px: the row content width at the 380 px centre.
///
/// `380` (`.tray-popup.notification-center-popup` width, `notification-center.html`)
/// `- 2*1` (`.tray-popup` border, `flamewm.css`)
/// `- 2*13` (`.tray-popup` padding, `flamewm.css`)
/// `- 2*12` (`.nc-group` padding `10px var(--sp-4)`, `--sp-4`)
/// `- 28` (`.nc-item` padding-right)
/// `= 300`.
pub const CENTER_METER_WIDTH: f32 = 300.0;

/// Action the panel status cluster dispatches to toggle the center.
pub const OPEN_ACTION: &str = "notification.center.open";

/// Action the render layer sends the grabbed surface for a root press outside it. The press is
/// only observed, never consumed, so it still reaches the window beneath.
pub const OUTSIDE_RELEASE_ACTION: &str = "surface.outside.release";

/// Window in which the opener release that follows an outside-press close is the same click. The
/// window is stamped at the press (the outside release is observed on the raw press), so it must
/// outlast a deliberate hold of the bell: a 300 ms hold otherwise reopened the centre it just
/// closed. Trade-off: a bell click within this window after an outside close is swallowed too.
pub const CLOSE_LATCH_TTL: Duration = Duration::from_secs(1);

/// True when a release on the bell opens the centre. Only non-secondary buttons do: a secondary
/// release belongs to the tray context menu (the shared "Disable icon" row).
#[must_use]
pub fn opens_center_on_release(action: &str, button: u32) -> bool {
    action == OPEN_ACTION
        && flamewm_ui_x11::PointerButton::from_raw_x(button)
            != flamewm_ui_x11::PointerButton::Secondary
}

/// True when an outside-press release closes the open center. Matches the quick popups' rule.
#[must_use]
pub fn outside_press_closes(action: &str, inside: bool, open: bool) -> bool {
    open && !inside && action == OUTSIDE_RELEASE_ACTION
}

/// Consumes the opener release that is the same click as an outside-press close, so the bell
/// does not reopen the center it just dismissed. The latch is single-use and expires.
#[must_use]
pub fn latch_consumes_open(closed_at: &mut Option<Instant>, now: Instant) -> bool {
    let Some(at) = closed_at.take() else {
        return false;
    };
    now.saturating_duration_since(at) <= CLOSE_LATCH_TTL
}

/// True for the Escape key release, which closes the open center whichever surface had focus.
#[must_use]
pub fn is_escape_key(action: &str, text: Option<&str>) -> bool {
    action == "keyboard.input" && text == Some("\u{1b}")
}
/// Fixed template slots. Extra groups and items are counted, not shown.
pub const MAX_GROUP_SLOTS: usize = 5;
/// Rows of the muted-applications list the template provides (ids `nc-muted-1` to `-64`). The
/// history keeps at most this many mutes, so every muted source has a row.
pub const MAX_MUTED_SLOTS: usize = MAX_MUTED_APPS;
pub const MAX_ITEM_SLOTS: usize = 3;
/// Action buttons per item row. Clients may send more; the extra actions are not offered here.
pub const MAX_ITEM_ACTION_SLOTS: usize = 2;
const MAX_TEXT_CHARS: usize = 160;

/// A user command from the center surface. Indices are zero-based slots in the last projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Clear,
    ToggleDnd,
    ToggleGroupMute(usize),
    /// Unmutes the muted-applications row at this zero-based slot.
    UnmuteApp(usize),
    DismissItem {
        group: usize,
        item: usize,
    },
    InvokeItemAction {
        group: usize,
        item: usize,
        action: usize,
    },
    /// Keyboard Enter on a row: invokes the row's `default` action when it has one.
    InvokeItemDefault {
        group: usize,
        item: usize,
    },
}

impl Command {
    /// Parses a template `data-action` value. Slot numbers in actions are one-based.
    ///
    /// Walks the segments with one iterator instead of collecting a `Vec` per press: this runs
    /// on every button release, and an action never needs more than five borrowed segments.
    #[must_use]
    pub fn parse(action: &str) -> Option<Self> {
        match action {
            "notification.center.clear" => return Some(Self::Clear),
            "notification.center.dnd" => return Some(Self::ToggleDnd),
            _ => {}
        }
        let mut parts = action.strip_prefix("notification.center.")?.split('.');
        match parts.next()? {
            "muted" => {
                let app = slot(parts.next()?, MAX_MUTED_SLOTS)?;
                (parts.next()? == "unmute" && parts.next().is_none())
                    .then_some(Self::UnmuteApp(app))
            }
            "group" => {
                let group = slot(parts.next()?, MAX_GROUP_SLOTS)?;
                (parts.next()? == "mute" && parts.next().is_none())
                    .then_some(Self::ToggleGroupMute(group))
            }
            "item" => {
                let group = slot(parts.next()?, MAX_GROUP_SLOTS)?;
                let item = slot(parts.next()?, MAX_ITEM_SLOTS)?;
                match parts.next()? {
                    "dismiss" if parts.next().is_none() => Some(Self::DismissItem { group, item }),
                    "action" => {
                        let action = slot(parts.next()?, MAX_ITEM_ACTION_SLOTS)?;
                        parts.next().is_none().then_some(Self::InvokeItemAction {
                            group,
                            item,
                            action,
                        })
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

fn slot(text: &str, slots: usize) -> Option<usize> {
    let number: usize = text.parse().ok()?;
    (1..=slots).contains(&number).then(|| number - 1)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CenterItem {
    pub seq: u64,
    /// D-Bus id of the notification; only meaningful while that notification is active.
    pub notification_id: u32,
    pub summary: String,
    pub body: String,
    /// Client actions, at most [`MAX_ITEM_ACTION_SLOTS`]. Empty once the toast is gone.
    pub actions: Vec<NotificationAction>,
    /// `value` hint, 0..=100, when the client sent one.
    pub progress: Option<u8>,
    pub urgency: NotificationUrgency,
    /// The client sent a `default` action; Enter on the focused row invokes it.
    pub default_action: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CenterGroup {
    pub app_name: String,
    /// Stable identity; `None` for an unidentified source, which can be closed but not muted.
    pub app_key: Option<String>,
    pub muted: bool,
    pub count: usize,
    /// Newest first, at most [`MAX_ITEM_SLOTS`].
    pub items: Vec<CenterItem>,
}

/// What the center shows, derived from history. Resolves commands to history keys.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CenterView {
    pub dnd: bool,
    /// Groups beyond [`MAX_GROUP_SLOTS`] are dropped from view.
    pub groups: Vec<CenterGroup>,
    /// Muted sources, sorted by identity; beyond [`MAX_MUTED_SLOTS`] they are not shown.
    pub muted_apps: Vec<MutedApp>,
}

/// One muted source in the centre's muted-applications list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutedApp {
    pub app_key: String,
    /// The most recent display name seen for this source, or the identity when none is retained.
    pub app_name: String,
}

#[must_use]
pub fn view(history: &NotificationHistory) -> CenterView {
    // One pass over the newest-first entries: entries are already grouped by app in the order
    // their newest member appears, so no seq lookup per row and no second `groups()` walk.
    let mut groups: Vec<CenterGroup> = Vec::new();
    for entry in history.entries() {
        let app_name = entry.view.app_name.as_str();
        let key = entry.view.app_key.as_deref();
        // Identified sources group by identity; unidentified ones by name, never with a muted one.
        let slot = match groups.iter().position(|group| match key {
            Some(key) => group.app_key.as_deref() == Some(key),
            None => group.app_key.is_none() && group.app_name == app_name,
        }) {
            Some(slot) => slot,
            None if groups.len() < MAX_GROUP_SLOTS => {
                groups.push(CenterGroup {
                    app_name: app_name.to_owned(),
                    app_key: entry.view.app_key.clone(),
                    muted: key.is_some_and(|key| history.is_app_muted(key)),
                    count: 0,
                    items: Vec::new(),
                });
                groups.len() - 1
            }
            // No slot is left for this source: its rows are neither shown nor counted.
            None => continue,
        };
        let group = &mut groups[slot];
        group.count += 1;
        if group.items.len() >= MAX_ITEM_SLOTS {
            continue;
        }
        let view = &entry.view;
        group.items.push(CenterItem {
            seq: entry.seq,
            notification_id: view.id,
            summary: clip(&view.summary),
            body: clip(&view.body),
            actions: view
                .actions
                .iter()
                .take(MAX_ITEM_ACTION_SLOTS)
                .cloned()
                .collect(),
            progress: view.progress,
            urgency: view.urgency,
            default_action: view.default_action,
        });
    }
    let muted_apps = history
        .muted_apps()
        .take(MAX_MUTED_SLOTS)
        .map(|key| MutedApp {
            app_name: history
                .entries()
                .find(|entry| entry.view.app_key.as_deref() == Some(key))
                .map_or_else(|| key.to_owned(), |entry| entry.view.app_name.clone()),
            app_key: key.to_owned(),
        })
        .collect();
    CenterView {
        dnd: history.dnd(),
        groups,
        muted_apps,
    }
}

/// Live controls of one active notification: its id, action keys in client order, and whether it
/// offers a `default` action. Availability is derived from these at projection time; the history
/// model keeps every client action, so an active-set change never has to rebuild row text.
pub type ActiveControls = (u32, Vec<String>, bool);

/// Which of one row's client actions can be answered, compacted into template slot order. The
/// full action list stays on [`CenterItem`]; this only records the projection decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ActionState {
    enabled: [bool; MAX_ITEM_ACTION_SLOTS],
    len: usize,
    default: bool,
}

impl ActionState {
    /// Number of enabled actions, i.e. how many fixed action slots are shown.
    #[must_use]
    pub const fn action_count(&self) -> usize {
        self.len
    }

    /// True when the row's `default` action is still offered by the live notification.
    #[must_use]
    pub const fn default_enabled(&self) -> bool {
        self.default
    }
}

/// Availability of `item` under `controls`: a row whose notification is no longer active has no
/// actions, and an action or default survives only while the live notification still offers it.
#[must_use]
pub fn action_state(item: &CenterItem, controls: &[ActiveControls]) -> ActionState {
    let Some((_, keys, default)) = controls
        .iter()
        .find(|(id, _, _)| *id == item.notification_id)
    else {
        return ActionState::default();
    };
    let mut state = ActionState {
        default: item.default_action && *default,
        ..ActionState::default()
    };
    for (slot, action) in item.actions.iter().take(MAX_ITEM_ACTION_SLOTS).enumerate() {
        if keys.contains(&action.key) {
            state.enabled[slot] = true;
            state.len += 1;
        }
    }
    state
}

/// Every action enabled: the plain projection used when no live set is involved.
fn all_actions(item: &CenterItem) -> ActionState {
    let mut state = ActionState {
        default: item.default_action,
        ..ActionState::default()
    };
    let shown = item.actions.len().min(MAX_ITEM_ACTION_SLOTS);
    for enabled in state.enabled.iter_mut().take(shown) {
        *enabled = true;
    }
    state.len = shown;
    state
}

/// The enabled action at template `slot`, in the same order the slots are filled.
#[must_use]
pub fn visible_action(
    item: &CenterItem,
    actions: ActionState,
    slot: usize,
) -> Option<&NotificationAction> {
    let mut remaining = slot;
    for (index, action) in item.actions.iter().take(MAX_ITEM_ACTION_SLOTS).enumerate() {
        if !actions.enabled[index] {
            continue;
        }
        if remaining == 0 {
            return Some(action);
        }
        remaining -= 1;
    }
    None
}

/// One template write. Ids are the fixed slot ids in `notification-center.html`, so they are
/// borrowed from [`center_ids`] instead of allocated per projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Text {
        id: &'static str,
        value: String,
    },
    Visible {
        id: &'static str,
        shown: bool,
    },
    /// A progress track: hidden without a value, else its fill width and `aria-valuenow`.
    Meter {
        id: &'static str,
        value: Option<u8>,
    },
}

fn text(id: &'static str, value: impl Into<String>) -> Node {
    Node::Text {
        id,
        value: value.into(),
    }
}

fn visible(id: &'static str, shown: bool) -> Node {
    Node::Visible { id, shown }
}

/// Ids of one group row and its children.
struct GroupIds {
    root: String,
    app: String,
    mute: String,
    more: String,
}

/// Ids of one muted-applications row: the row, its name and its focus ring.
struct MutedIds {
    row: String,
    name: String,
    focus: String,
}

/// Ids of one item row and its children.
struct ItemIds {
    root: String,
    urgent_critical: String,
    urgent_low: String,
    progress: String,
    focus: String,
    summary: String,
    body: String,
    actions: String,
    action: [String; MAX_ITEM_ACTION_SLOTS],
}

/// Stable node ids for the fixed centre slots, built once: a projection borrows them instead
/// of formatting one `String` per node (about two hundred allocations per reprojection).
struct CenterIds {
    dnd_state: &'static str,
    clear: &'static str,
    empty: &'static str,
    groups: [GroupIds; MAX_GROUP_SLOTS],
    items: [[ItemIds; MAX_ITEM_SLOTS]; MAX_GROUP_SLOTS],
    muted: Vec<MutedIds>,
}

fn center_ids() -> &'static CenterIds {
    static IDS: std::sync::OnceLock<CenterIds> = std::sync::OnceLock::new();
    IDS.get_or_init(|| CenterIds {
        dnd_state: "nc-dnd-state",
        clear: "nc-clear",
        empty: "nc-empty",
        groups: std::array::from_fn(|group| {
            let g = format!("nc-group-{}", group + 1);
            GroupIds {
                app: format!("{g}-app"),
                mute: format!("{g}-mute"),
                more: format!("{g}-more"),
                root: g,
            }
        }),
        items: std::array::from_fn(|group| {
            std::array::from_fn(|item| {
                let i = format!("nc-item-{}-{}", group + 1, item + 1);
                ItemIds {
                    root: i.clone(),
                    urgent_critical: format!("{i}-urgent-critical"),
                    urgent_low: format!("{i}-urgent-low"),
                    progress: format!("{i}-progress"),
                    focus: format!("{i}-focus"),
                    summary: format!("{i}-summary"),
                    body: format!("{i}-body"),
                    actions: format!("{i}-actions"),
                    action: std::array::from_fn(|action| format!("{i}-action-{}", action + 1)),
                }
            })
        }),
        muted: (1..=MAX_MUTED_SLOTS)
            .map(|slot| {
                let row = format!("nc-muted-{slot}");
                MutedIds {
                    name: format!("{row}-name"),
                    focus: format!("{row}-focus"),
                    row,
                }
            })
            .collect(),
    })
}

/// Exact node count for `view`: the projection buffer is sized to what it pushes instead of the
/// worst-case centre. An empty centre pushes 28 nodes but the fixed bound reserves 213, and the
/// buffer is allocated and freed on every event.
fn node_capacity(view: &CenterView, actions: impl Fn(&CenterItem) -> ActionState) -> usize {
    // DND state, clear, empty, muted section visibility, each row's visibility and focus,
    // and a name per shown row.
    let mut count = 4 + 2 * MAX_MUTED_SLOTS + view.muted_apps.len();
    for slot in 0..MAX_GROUP_SLOTS {
        let Some(group) = view.groups.get(slot) else {
            // Hidden group: its root, one root per item slot, and the overflow row.
            count += 1 + MAX_ITEM_SLOTS + 1;
            continue;
        };
        // Group root, app, mute text and mute visibility.
        count += 4;
        for item_slot in 0..MAX_ITEM_SLOTS {
            // Item root, two urgency markers, progress meter, focus ring, action row, two actions.
            count += 8;
            let Some(item) = group.items.get(item_slot) else {
                continue;
            };
            // Summary and body.
            count += 2;
            count += actions(item).action_count().min(MAX_ITEM_ACTION_SLOTS);
        }
        // Overflow row, plus its label when entries are hidden.
        count += 1;
        if group.count > group.items.len() {
            count += 1;
        }
    }
    count
}

/// Every template write needed to show `view`; `focus` indexes rows in Tab order (see
/// [`item_at`]). Unused slots are hidden. `actions` decides which client actions fill the fixed
/// action slots, so the same row text projection serves both the all-enabled and live-set cases.
fn project(
    view: &CenterView,
    focus: Option<usize>,
    actions: impl Fn(&CenterItem) -> ActionState,
) -> Vec<Node> {
    let ids = center_ids();
    let mut out = Vec::with_capacity(node_capacity(view, &actions));
    out.push(text(ids.dnd_state, if view.dnd { "On" } else { "Off" }));
    out.push(visible(ids.clear, !view.groups.is_empty()));
    out.push(visible(ids.empty, view.groups.is_empty()));
    out.push(visible("nc-muted", !view.muted_apps.is_empty()));
    let first_muted = item_count(view);
    for (slot, muted) in ids.muted.iter().enumerate() {
        let app = view.muted_apps.get(slot);
        out.push(visible(muted.row.as_str(), app.is_some()));
        out.push(visible(
            muted.focus.as_str(),
            app.is_some() && focus == Some(first_muted + slot),
        ));
        if let Some(app) = app {
            out.push(text(muted.name.as_str(), clip(&app.app_name)));
        }
    }
    // Tab-order index of the first row of the current group.
    let mut base = 0;
    for (group_slot, group_ids) in ids.groups.iter().enumerate() {
        let group = view.groups.get(group_slot);
        out.push(visible(group_ids.root.as_str(), group.is_some()));
        let Some(group) = group else {
            for item_ids in &ids.items[group_slot] {
                out.push(visible(item_ids.root.as_str(), false));
            }
            out.push(visible(group_ids.more.as_str(), false));
            continue;
        };
        out.push(text(group_ids.app.as_str(), clip(&group.app_name)));
        out.push(text(
            group_ids.mute.as_str(),
            if group.muted { "Unmute" } else { "Mute" },
        ));
        // Only an identified source can be muted; an unidentified group offers close only.
        out.push(visible(group_ids.mute.as_str(), group.app_key.is_some()));
        for (item_slot, item_ids) in ids.items[group_slot].iter().enumerate() {
            let item = group.items.get(item_slot);
            out.push(visible(item_ids.root.as_str(), item.is_some()));
            out.push(visible(
                item_ids.urgent_critical.as_str(),
                item.is_some_and(|item| item.urgency == NotificationUrgency::Critical),
            ));
            out.push(visible(
                item_ids.urgent_low.as_str(),
                item.is_some_and(|item| item.urgency == NotificationUrgency::Low),
            ));
            out.push(Node::Meter {
                id: item_ids.progress.as_str(),
                value: item.and_then(|item| item.progress),
            });
            out.push(visible(
                item_ids.focus.as_str(),
                item.is_some() && focus == Some(base + item_slot),
            ));
            if let Some(item) = item {
                out.push(text(item_ids.summary.as_str(), item.summary.as_str()));
                out.push(text(item_ids.body.as_str(), item.body.as_str()));
            }
            // The row wrapper is toggled as a whole: a leaf button hidden under a visible row
            // is not repainted by the document, so the wrapper carries the transition.
            let state = item.map_or_else(ActionState::default, &actions);
            out.push(visible(item_ids.actions.as_str(), state.action_count() > 0));
            for (action_slot, action_id) in item_ids.action.iter().enumerate() {
                let action = item.and_then(|item| visible_action(item, state, action_slot));
                out.push(visible(action_id.as_str(), action.is_some()));
                if let Some(action) = action {
                    out.push(text(action_id.as_str(), clip(&action.label)));
                }
            }
        }
        let hidden = group.count.saturating_sub(group.items.len());
        // The common group has three or fewer entries, so no overflow: only hide the row. The
        // "+N more" label is built (one allocation) solely when there is overflow to report.
        out.push(visible(group_ids.more.as_str(), hidden > 0));
        if hidden > 0 {
            out.push(text(group_ids.more.as_str(), format!("+{hidden} more")));
        }
        base += group.items.len();
    }
    debug_assert_eq!(
        out.len(),
        node_capacity(view, &actions),
        "node_capacity must match the pushed nodes"
    );
    out
}

/// Projection with every client action enabled: the model as recorded.
#[must_use]
pub fn nodes_with_focus(view: &CenterView, focus: Option<usize>) -> Vec<Node> {
    project(view, focus, all_actions)
}

/// Projection against the live active set. The history model keeps every action; only the
/// fixed slots are filled from the enabled ones, so no element is removed from `view`.
#[must_use]
pub fn nodes_with_actions(
    view: &CenterView,
    focus: Option<usize>,
    controls: &[ActiveControls],
) -> Vec<Node> {
    project(view, focus, |item| action_state(item, controls))
}

/// Action-row nodes only, for rows whose availability differs between `old` and `new`. The
/// wrapper and fixed action slots are written exactly as the full projection writes them, and a
/// label is re-clipped only when the visible action at that slot actually changed, so an
/// active-set event patches just these nodes and leaves row text, ids and focus accounting
/// untouched.
#[must_use]
pub fn action_nodes(
    view: &CenterView,
    old: &[ActiveControls],
    new: &[ActiveControls],
) -> Vec<Node> {
    let ids = center_ids();
    let mut out =
        Vec::with_capacity(MAX_GROUP_SLOTS * MAX_ITEM_SLOTS * (1 + MAX_ITEM_ACTION_SLOTS));
    for (group_slot, group) in view.groups.iter().take(MAX_GROUP_SLOTS).enumerate() {
        for (item_slot, item) in group.items.iter().take(MAX_ITEM_SLOTS).enumerate() {
            let before = action_state(item, old);
            let after = action_state(item, new);
            if before == after {
                continue;
            }
            let item_ids = &ids.items[group_slot][item_slot];
            out.push(visible(item_ids.actions.as_str(), after.action_count() > 0));
            for (action_slot, action_id) in item_ids.action.iter().enumerate() {
                let previous = visible_action(item, before, action_slot);
                let action = visible_action(item, after, action_slot);
                out.push(visible(action_id.as_str(), action.is_some()));
                if let Some(action) = action {
                    let unchanged = previous.is_some_and(|previous| {
                        previous.key == action.key && previous.label == action.label
                    });
                    if !unchanged {
                        out.push(text(action_id.as_str(), clip(&action.label)));
                    }
                }
            }
        }
    }
    out
}

/// Only the focus-ring nodes for `view`, in the same order and with the same ids as
/// [`nodes_with_focus`]. A focus move changes nothing but the ring, so the host writes these
/// instead of rebuilding and re-clipping the whole row model.
#[must_use]
pub fn focus_nodes(view: &CenterView, focus: Option<usize>) -> Vec<Node> {
    let ids = center_ids();
    let mut out = Vec::with_capacity(MAX_GROUP_SLOTS * MAX_ITEM_SLOTS + MAX_MUTED_SLOTS);
    // Tab-order index of the first row of the current group, matching `nodes_with_focus`.
    let mut base = 0;
    for (group_slot, item_ids) in ids.items.iter().enumerate() {
        let shown = view
            .groups
            .get(group_slot)
            .map_or(0, |group| group.items.len());
        for (item_slot, item_id) in item_ids.iter().enumerate() {
            out.push(visible(
                item_id.focus.as_str(),
                item_slot < shown && focus == Some(base + item_slot),
            ));
        }
        base += shown;
    }
    for (slot, muted) in ids.muted.iter().enumerate() {
        out.push(visible(
            muted.focus.as_str(),
            slot < view.muted_apps.len() && focus == Some(base + slot),
        ));
    }
    out
}

/// Rows across all shown groups, in Tab order.
#[must_use]
pub fn item_count(view: &CenterView) -> usize {
    view.groups.iter().map(|group| group.items.len()).sum()
}

/// `(group, item)` slots of the row at Tab-order `index`.
#[must_use]
pub fn item_at(view: &CenterView, index: usize) -> Option<(usize, usize)> {
    let mut rest = index;
    for (group_index, group) in view.groups.iter().enumerate() {
        if rest < group.items.len() {
            return Some((group_index, rest));
        }
        rest -= group.items.len();
    }
    None
}

/// Preserve focus by identity when history changes. Numeric Tab stops move as new rows
/// arrive or muted applications are reordered; reusing an old index can invoke the wrong action.
#[must_use]
pub fn reconcile_focus(
    previous: &CenterView,
    next: &CenterView,
    focus: Option<usize>,
) -> Option<usize> {
    let index = focus?;
    let previous_items = item_count(previous);
    if index < previous_items {
        let (group, item) = item_at(previous, index)?;
        let seq = previous.groups[group].items[item].seq;
        return next
            .groups
            .iter()
            .flat_map(|group| &group.items)
            .position(|item| item.seq == seq);
    }
    let app = previous.muted_apps.get(index - previous_items)?;
    let slot = next
        .muted_apps
        .iter()
        .take(MAX_MUTED_SLOTS)
        .position(|candidate| candidate.app_key == app.app_key)?;
    Some(item_count(next) + slot)
}

/// What a key does on the centre. `Focus` moves the Tab stop; the others dispatch a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Focus(usize),
    ClearAll,
    Dismiss { group: usize, item: usize },
    InvokeDefault { group: usize, item: usize },
    UnmuteApp(usize),
}

/// Maps a `__flamewm.ui.key` payload to a centre action. Up/Down and Tab/Shift+Tab move row focus;
/// Delete dismisses the focused row, Ctrl+Shift+Delete clears all, and Enter invokes `default`.
#[must_use]
pub fn key_action(payload: &str, focus: Option<usize>, view: &CenterView) -> Option<KeyAction> {
    let count = item_count(view);
    let rows = count + view.muted_apps.len().min(MAX_MUTED_SLOTS);
    // Arrow and Home/End keys walk every row, Unmute controls included, so Up/Down from a muted
    // row moves to its neighbour instead of resetting focus. Tab visits the same rows.
    let list_focus = focus.filter(|index| *index < rows);
    if let Some(next) = crate::focus_keys::list_focus_after(payload, list_focus, rows) {
        return Some(KeyAction::Focus(next));
    }
    if let Some(next) = crate::focus_keys::tab_focus_after(payload, focus, rows) {
        return Some(KeyAction::Focus(next));
    }
    let (modifiers, key) = crate::launcher::parse_typed_key(payload)?;
    if key == "Delete"
        && flamewm_api::chord::chord_tokens(modifiers).any(|modifier| modifier == "Ctrl")
        && flamewm_api::chord::chord_tokens(modifiers).any(|modifier| modifier == "Shift")
    {
        return Some(KeyAction::ClearAll);
    }
    if key == "Delete" && !modifiers.is_empty() {
        return None;
    }
    let index = list_focus?;
    if index >= count {
        return match key {
            "Return" | "Enter" | "space" | "Space" if modifiers.is_empty() => {
                Some(KeyAction::UnmuteApp(index - count))
            }
            _ => None,
        };
    }
    let (group, item) = item_at(view, index)?;
    match key {
        "Delete" => Some(KeyAction::Dismiss { group, item }),
        "Return" | "Enter" => view.groups[group].items[item]
            .default_action
            .then_some(KeyAction::InvokeDefault { group, item }),
        _ => None,
    }
}

/// First [`MAX_TEXT_CHARS`] characters, plus an ellipsis when the text continues.
fn clip(value: &str) -> String {
    flamewm_api::format::truncate_chars(value, MAX_TEXT_CHARS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_integrations_linux::notification_history::NotificationHistory;
    use flamewm_integrations_linux::notifications::{
        NotificationAction, NotificationUrgency, NotificationView,
    };

    const TEMPLATE: &str = include_str!("../../../ui/shell/notification-center.html");

    fn record(history: &mut NotificationHistory, app: &str, summary: &str) {
        history.record(
            NotificationView {
                id: 0,
                app_name: app.to_owned(),
                app_key: None,
                summary: summary.to_owned(),
                body: String::new(),
                urgency: NotificationUrgency::Normal,
                progress: None,
                actions: Vec::new(),
                default_action: false,
                image: None,
                icon_name: None,
            },
            0,
        );
    }

    #[test]
    fn parses_template_actions_one_based() {
        assert_eq!(
            Command::parse("notification.center.clear"),
            Some(Command::Clear)
        );
        assert_eq!(
            Command::parse("notification.center.dnd"),
            Some(Command::ToggleDnd)
        );
        assert_eq!(
            Command::parse("notification.center.group.1.mute"),
            Some(Command::ToggleGroupMute(0))
        );
        assert_eq!(
            Command::parse("notification.center.item.5.3.dismiss"),
            Some(Command::DismissItem { group: 4, item: 2 })
        );
        assert_eq!(
            Command::parse("notification.center.item.2.3.action.2"),
            Some(Command::InvokeItemAction {
                group: 1,
                item: 2,
                action: 1
            })
        );
        assert_eq!(
            Command::parse("notification.center.item.2.3.action.3"),
            None
        );
        assert_eq!(Command::parse("notification.center.group.6.mute"), None);
        assert_eq!(Command::parse("notification.center.item.1.4.dismiss"), None);
        assert_eq!(Command::parse("notification.center.group.0.mute"), None);
        assert_eq!(Command::parse("notification.center.bogus"), None);
        assert_eq!(Command::parse("start.toggle"), None);
    }

    #[test]
    fn bell_release_opens_the_centre_except_on_secondary() {
        assert!(opens_center_on_release(OPEN_ACTION, 1));
        assert!(opens_center_on_release(OPEN_ACTION, 0));
        assert!(!opens_center_on_release(OPEN_ACTION, 3));
        assert!(!opens_center_on_release("keyboard.input", 1));
    }

    #[test]
    fn outside_press_closes_only_an_open_center_on_an_outside_release() {
        assert!(outside_press_closes(OUTSIDE_RELEASE_ACTION, false, true));
        assert!(!outside_press_closes(OUTSIDE_RELEASE_ACTION, true, true));
        assert!(!outside_press_closes(OUTSIDE_RELEASE_ACTION, false, false));
        assert!(!outside_press_closes("keyboard.input", false, true));
    }

    #[test]
    fn close_latch_consumes_one_opener_release_inside_the_window() {
        let now = Instant::now();
        let mut latch = Some(now);
        assert!(latch_consumes_open(
            &mut latch,
            now + Duration::from_millis(40)
        ));
        assert_eq!(latch, None, "the latch is single-use");
        assert!(!latch_consumes_open(&mut latch, now));

        // A deliberate hold of the bell: the release lands well after the press that closed it.
        let mut held = Some(now);
        assert!(latch_consumes_open(
            &mut held,
            now + Duration::from_millis(600)
        ));

        let mut stale = Some(now);
        assert!(!latch_consumes_open(
            &mut stale,
            now + CLOSE_LATCH_TTL + Duration::from_millis(1)
        ));
        assert_eq!(stale, None, "an expired latch is dropped");
    }

    #[test]
    fn only_the_escape_key_text_closes_the_center() {
        assert!(is_escape_key("keyboard.input", Some("\u{1b}")));
        assert!(!is_escape_key("keyboard.input", Some("a")));
        assert!(!is_escape_key("keyboard.input", None));
        assert!(!is_escape_key("notification.center.open", Some("\u{1b}")));
    }

    #[test]
    fn view_groups_newest_first_and_bounds_slots() {
        let mut history = NotificationHistory::new(50);
        history.set_dnd(true);
        history.set_app_muted("mute-me", true);
        for index in 0..6 {
            record(&mut history, &format!("app{index}"), "y");
        }
        record(&mut history, "mail", "m1");
        record(&mut history, "mute-me", "x");
        for index in 0..4 {
            record(&mut history, "chat", &format!("c{index}"));
        }

        let center = view(&history);
        assert!(center.dnd);
        assert_eq!(center.groups.len(), MAX_GROUP_SLOTS);
        let chat = center
            .groups
            .iter()
            .find(|group| group.app_name == "chat")
            .expect("chat group");
        assert_eq!(chat.count, 4);
        assert_eq!(chat.items.len(), MAX_ITEM_SLOTS);
        assert_eq!(chat.items[0].summary, "c3");
        assert!(!chat.muted);
    }

    #[test]
    fn nodes_hide_empty_center_and_report_overflow() {
        let empty = nodes_with_focus(&CenterView::default(), None);
        assert!(empty.contains(&visible("nc-empty", true)));
        assert!(empty.contains(&text("nc-dnd-state", "Off")));

        let mut history = NotificationHistory::new(10);
        for index in 0..4 {
            record(&mut history, "chat", &format!("c{index}"));
        }
        let projected = nodes_with_focus(&view(&history), None);
        assert!(projected.contains(&visible("nc-empty", false)));
        assert!(!projected.iter().any(|node| matches!(
            node,
            Node::Text {
                id: "nc-group-1-count",
                ..
            }
        )));
        assert!(projected.contains(&text("nc-group-1-mute", "Mute")));
        assert!(projected.contains(&text("nc-group-1-more", "+1 more")));
        assert!(projected.contains(&visible("nc-group-1-more", true)));
        assert!(projected.contains(&visible("nc-group-2", false)));
    }

    #[test]
    fn newest_dismiss_button_follows_mute_in_each_group_header() {
        for group in 1..=MAX_GROUP_SLOTS {
            let mute = format!("id=\"nc-group-{group}-mute\"");
            let dismiss = format!("id=\"nc-item-{group}-1-dismiss\"");
            let item = format!("id=\"nc-item-{group}-1\"");
            let count = format!("id=\"nc-group-{group}-count\"");
            assert!(!TEMPLATE.contains(&count));
            let mute_at = TEMPLATE.find(&mute).expect("mute button");
            let dismiss_at = TEMPLATE.find(&dismiss).expect("dismiss button");
            let item_at = TEMPLATE.find(&item).expect("notification row");
            assert!(mute_at < dismiss_at && dismiss_at < item_at);
            assert_eq!(TEMPLATE.matches(&dismiss).count(), 1);
            assert_eq!(
                Command::parse(&format!("notification.center.item.{group}.1.dismiss")),
                Some(Command::DismissItem {
                    group: group - 1,
                    item: 0
                })
            );
        }
    }

    #[test]
    fn action_buttons_project_and_hide_once_the_toast_is_gone() {
        let mut history = NotificationHistory::new(10);
        let action = |key: &str, label: &str| NotificationAction {
            key: key.to_owned(),
            label: label.to_owned(),
        };
        history.record(
            NotificationView {
                id: 7,
                app_name: "chat".to_owned(),
                app_key: None,
                summary: "hi".to_owned(),
                body: String::new(),
                urgency: NotificationUrgency::Normal,
                progress: None,
                actions: vec![
                    action("reply", "Reply"),
                    action("later", "Later"),
                    action("extra", "Extra"),
                ],
                default_action: false,
                image: None,
                icon_name: None,
            },
            0,
        );
        let center = view(&history);
        assert_eq!(center.groups[0].items[0].notification_id, 7);
        assert_eq!(
            center.groups[0].items[0].actions.len(),
            MAX_ITEM_ACTION_SLOTS
        );
        let projected = nodes_with_focus(&center, None);
        assert!(projected.contains(&text("nc-item-1-1-action-1", "Reply")));
        assert!(projected.contains(&text("nc-item-1-1-action-2", "Later")));
        assert!(projected.contains(&visible("nc-item-1-1-action-2", true)));
        assert!(projected.contains(&visible("nc-item-1-1-actions", true)));
        assert!(projected.contains(&visible("nc-item-1-2-action-1", false)));

        // No live controls: the toast is gone, so its buttons hide while the row text stays.
        let gone = nodes_with_actions(&center, None, &[]);
        assert!(gone.contains(&visible("nc-item-1-1-action-1", false)));
        assert!(gone.contains(&visible("nc-item-1-1-actions", false)));
        assert!(gone.contains(&text("nc-item-1-1-summary", "hi")));
    }

    #[test]
    fn every_projected_id_exists_in_template() {
        let mut history = NotificationHistory::new(10);
        record(&mut history, "chat", "hi");
        let mut ids: Vec<&str> = nodes_with_focus(&view(&history), None)
            .into_iter()
            .map(|node| match node {
                Node::Text { id, .. } | Node::Visible { id, .. } | Node::Meter { id, .. } => id,
            })
            .collect();
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            assert!(
                TEMPLATE.contains(&format!("id=\"{id}\"")),
                "template lacks #{id}"
            );
        }
        for action in [
            "notification.center.clear",
            "notification.center.dnd",
            "notification.center.group.1.mute",
            "notification.center.item.1.1.dismiss",
            "notification.center.item.1.1.action.1",
        ] {
            assert!(TEMPLATE.contains(action), "template lacks {action}");
        }
    }

    /// Declarations of the first `{ ... }` rule whose selector is exactly `selector`.
    fn rule(css: &str, selector: &str) -> String {
        let start = css
            .find(&format!("{selector} {{"))
            .unwrap_or_else(|| panic!("template lacks rule {selector}"));
        let body = &css[start..];
        body[..body.find('}').expect("rule end")].to_owned()
    }

    #[test]
    fn center_text_ellipsizes_and_button_labels_center() {
        for selector in [".nc-item-summary", ".nc-item-body", ".nc-group-app"] {
            let body = rule(TEMPLATE, selector);
            assert!(body.contains("white-space:nowrap"), "{selector}: {body}");
            assert!(
                body.contains("text-overflow:ellipsis"),
                "{selector}: {body}"
            );
        }
        for selector in [".nc-clear", ".nc-group-mute"] {
            let body = rule(TEMPLATE, selector);
            assert!(body.contains("display:flex"), "{selector}: {body}");
            assert!(body.contains("align-items:center"), "{selector}: {body}");
        }
        assert!(rule(TEMPLATE, ".nc-toggle").contains("justify-content:space-between"));
    }

    #[test]
    fn action_buttons_carry_a_text_child_for_projection() {
        // The document rejects text writes to an element without a text child, which would
        // abort the whole projection. Every action button therefore carries a zero-width text.
        for row in 1..=MAX_GROUP_SLOTS {
            for item in 1..=MAX_ITEM_SLOTS {
                for action in 1..=MAX_ITEM_ACTION_SLOTS {
                    let open = format!("<button id=\"nc-item-{row}-{item}-action-{action}\"");
                    let start = TEMPLATE
                        .find(&open)
                        .unwrap_or_else(|| panic!("missing {open}"));
                    let end = start + TEMPLATE[start..].find("</button>").expect("button end");
                    assert!(
                        TEMPLATE[start..end].ends_with("&#8203;"),
                        "{open} has no text child"
                    );
                }
            }
        }
    }

    #[test]
    fn clip_truncates_on_character_boundaries() {
        assert_eq!(clip("short"), "short");
        let long: String = "🙂".repeat(MAX_TEXT_CHARS + 1);
        assert_eq!(clip(&long).chars().count(), MAX_TEXT_CHARS + 1);
        assert!(clip(&long).ends_with('…'));
    }
}

#[cfg(test)]
mod keyboard_tests {
    use super::*;

    fn item(
        summary: &str,
        urgency: NotificationUrgency,
        progress: Option<u8>,
        default: bool,
    ) -> CenterItem {
        CenterItem {
            seq: 0,
            notification_id: 1,
            summary: summary.to_owned(),
            body: String::new(),
            actions: Vec::new(),
            progress,
            urgency,
            default_action: default,
        }
    }

    /// Group 1 holds rows 0 (default action) and 1 (critical, progress 40); group 2 holds row 2.
    fn two_groups() -> CenterView {
        let group = |app: &str, items| CenterGroup {
            app_name: app.to_owned(),
            app_key: Some(format!("test.{app}")),
            muted: false,
            count: 1,
            items,
        };
        CenterView {
            dnd: false,
            muted_apps: Vec::new(),
            groups: vec![
                group(
                    "a",
                    vec![
                        item("a1", NotificationUrgency::Normal, None, true),
                        item("a2", NotificationUrgency::Critical, Some(40), false),
                    ],
                ),
                group("b", vec![item("b1", NotificationUrgency::Low, None, false)]),
            ],
        }
    }

    #[test]
    fn dismiss_is_beside_mute_in_the_rendered_center() {
        use flamewm_ui_x11::UiDocumentAccess;
        const ARTIFACT: &[u8] =
            include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-notification-center.rwr"));
        const VIEWPORT: (f32, f32) = (380.0, 520.0);
        let mut document = flamewm_ui_x11::decode_document(ARTIFACT).unwrap();
        let mut view = two_groups();
        view.groups[0].app_name = "Firefox".into();
        view.groups[0].items[0].summary = "Download complete".into();
        view.groups[0].items[0].body = "The file is ready".into();
        view.groups[1].app_name = "Mail".into();
        for node in nodes_with_focus(&view, None) {
            match node {
                Node::Text { id, value } => document.text_ref(id, &value).unwrap(),
                Node::Visible { id, shown } => document.visible(id, shown).unwrap(),
                Node::Meter { id, value } => document.visible(id, value.is_some()).unwrap(),
            }
        }
        let mute = document
            .layout_box_by_id("nc-group-1-mute", VIEWPORT)
            .unwrap();
        let dismiss = document
            .layout_box_by_id("nc-item-1-1-dismiss", VIEWPORT)
            .unwrap();
        assert!(
            dismiss.0 >= mute.0 + mute.2,
            "mute {mute:?}, dismiss {dismiss:?}"
        );
        assert!(
            (dismiss.1 - mute.1).abs() < 2.0,
            "mute {mute:?}, dismiss {dismiss:?}"
        );
        if let Some(path) = std::env::var_os("FLAMEWM_NOTIFICATION_SHOT") {
            let frame = flamewm_ui_x11::test_support::paint_popup_software(
                document,
                VIEWPORT,
                [30, 33, 35, 255],
            );
            std::fs::write(path, frame).unwrap();
        }
    }

    fn key(name: &str) -> String {
        format!("\u{1f}{name}\u{1f}")
    }

    // A new notification or a reordered mute list must not retarget a focused Unmute.
    #[test]
    fn focus_follows_identity_when_history_changes() {
        let mut previous = two_groups();
        for (seq, item) in previous
            .groups
            .iter_mut()
            .flat_map(|group| &mut group.items)
            .enumerate()
        {
            item.seq = seq as u64 + 1;
        }
        previous.muted_apps = vec![
            MutedApp {
                app_key: "a".into(),
                app_name: "A".into(),
            },
            MutedApp {
                app_key: "b".into(),
                app_name: "B".into(),
            },
        ];
        let mut next = previous.clone();
        let new_item = CenterItem {
            seq: 4,
            ..next.groups[0].items[0].clone()
        };
        next.groups[0].items.insert(0, new_item);
        next.muted_apps.swap(0, 1);
        assert_eq!(reconcile_focus(&previous, &next, Some(0)), Some(1));
        assert_eq!(reconcile_focus(&previous, &next, Some(3)), Some(5));
        next.muted_apps.retain(|app| app.app_key != "a");
        assert_eq!(reconcile_focus(&previous, &next, Some(3)), None);
        next.groups[0].items.retain(|item| item.seq != 1);
        assert_eq!(reconcile_focus(&previous, &next, Some(0)), None);
        assert_eq!(reconcile_focus(&previous, &next, Some(100)), None);
    }

    // OBSERVABLE: muted applications are reachable and can be unmuted without a pointer.
    #[test]
    fn tab_reaches_muted_apps_and_enter_or_space_unmutes_the_focused_app() {
        let mut view = two_groups();
        view.muted_apps = vec![
            MutedApp {
                app_key: "a".into(),
                app_name: "A".into(),
            },
            MutedApp {
                app_key: "b".into(),
                app_name: "B".into(),
            },
        ];
        assert_eq!(
            key_action(&key("Tab"), Some(2), &view),
            Some(KeyAction::Focus(3))
        );
        assert_eq!(
            key_action(&key("Tab"), Some(3), &view),
            Some(KeyAction::Focus(4))
        );
        assert_eq!(
            key_action(&key("Tab"), Some(4), &view),
            Some(KeyAction::Focus(0))
        );
        assert_eq!(
            key_action(&key("ISO_Left_Tab"), None, &view),
            Some(KeyAction::Focus(4))
        );
        assert_eq!(
            key_action(&key("Return"), Some(3), &view),
            Some(KeyAction::UnmuteApp(0))
        );
        assert_eq!(
            key_action(&key("space"), Some(4), &view),
            Some(KeyAction::UnmuteApp(1))
        );
        assert_eq!(key_action(&key("Delete"), Some(4), &view), None);
        assert_eq!(key_action(&key("Return"), Some(5), &view), None);
        let full = nodes_with_focus(&view, Some(4));
        let partial = focus_nodes(&view, Some(4));
        for nodes in [&full, &partial] {
            assert!(nodes.contains(&visible("nc-muted-1-focus", false)));
            assert!(nodes.contains(&visible("nc-muted-2-focus", true)));
            assert!(nodes.contains(&visible("nc-muted-3-focus", false)));
        }
        assert!(include_str!("../../../ui/shell/notification-center.html")
            .contains("id=\"nc-muted-2-focus\""));
    }

    // OBSERVABLE: the muted list remains keyboard accessible after history is cleared.
    #[test]
    fn muted_apps_are_focusable_without_notification_rows() {
        let view = CenterView {
            muted_apps: vec![MutedApp {
                app_key: "a".into(),
                app_name: "A".into(),
            }],
            ..CenterView::default()
        };
        assert_eq!(
            key_action(&key("Tab"), None, &view),
            Some(KeyAction::Focus(0))
        );
        assert_eq!(
            key_action(&key("Enter"), Some(0), &view),
            Some(KeyAction::UnmuteApp(0))
        );
        assert_eq!(key_action(&key("Return"), Some(1), &view), None);
    }

    #[test]
    fn muted_section_appears_only_while_apps_are_muted() {
        let mut view = CenterView::default();
        assert!(nodes_with_focus(&view, None).contains(&visible("nc-muted", false)));
        view.muted_apps.push(MutedApp {
            app_key: "test.app".into(),
            app_name: "Test app".into(),
        });
        let nodes = nodes_with_focus(&view, None);
        assert!(nodes.contains(&visible("nc-muted", true)));
        assert!(nodes.contains(&visible("nc-muted-1", true)));
        view.muted_apps.clear();
        assert!(nodes_with_focus(&view, None).contains(&visible("nc-muted", false)));
    }

    #[test]
    fn clear_history_icon_has_visible_and_transparent_pixels() {
        let svg = include_bytes!("../../../assets/web/breeze/edit-clear-history.svg");
        assert!(flamewm_image_core::svg::uses_current_color_scheme(svg));
        let image = flamewm_image_core::svg::render_icon(svg, 16, 16).unwrap();
        let (pixels, _) = image.pixels.as_chunks::<4>();
        assert!(pixels.iter().any(|pixel| pixel[3] > 128));
        assert!(pixels.iter().any(|pixel| pixel[3] == 0));
        let template = include_str!("../../../ui/shell/notification-center.html");
        assert!(template
            .contains("class=\"symbolic-icon\" src=\"assets/breeze/edit-clear-history.svg\""));
        assert!(template.contains("aria-label=\"Clear all notifications\""));
    }

    // OBSERVABLE: Up/Down walk from a muted row to its neighbours instead of resetting to row 0.
    // MUTATION: filtering focus to the notification rows only sends Down from row 2 to 0.
    #[test]
    fn arrows_walk_muted_rows_after_notifications() {
        let view = CenterView {
            muted_apps: vec![
                MutedApp {
                    app_key: "a".into(),
                    app_name: "A".into(),
                },
                MutedApp {
                    app_key: "b".into(),
                    app_name: "B".into(),
                },
            ],
            ..two_groups()
        };
        // Rows: 0..=2 notifications, 3 and 4 muted.
        assert_eq!(
            key_action(&key("Down"), Some(3), &view),
            Some(KeyAction::Focus(4))
        );
        assert_eq!(
            key_action(&key("Down"), Some(4), &view),
            Some(KeyAction::Focus(4))
        );
        assert_eq!(
            key_action(&key("Up"), Some(4), &view),
            Some(KeyAction::Focus(3))
        );
        assert_eq!(
            key_action(&key("Up"), Some(3), &view),
            Some(KeyAction::Focus(2))
        );
        assert_eq!(
            key_action(&key("Down"), Some(2), &view),
            Some(KeyAction::Focus(3))
        );
    }

    // OBSERVABLE: Tab walks every row across groups and wraps. MUTATION: a per-group walk stops at 2.
    #[test]
    fn tab_walks_rows_across_groups() {
        let view = two_groups();
        assert_eq!(
            key_action(&key("Tab"), None, &view),
            Some(KeyAction::Focus(0))
        );
        assert_eq!(
            key_action(&key("Tab"), Some(1), &view),
            Some(KeyAction::Focus(2))
        );
        assert_eq!(
            key_action(&key("Tab"), Some(2), &view),
            Some(KeyAction::Focus(0))
        );
    }

    // OBSERVABLE: Delete dismisses the focused row; Enter invokes only a row with a default action.
    #[test]
    fn delete_dismisses_and_enter_needs_a_default_action() {
        let view = two_groups();
        assert_eq!(
            key_action(&key("Delete"), Some(2), &view),
            Some(KeyAction::Dismiss { group: 1, item: 0 })
        );
        assert_eq!(
            key_action(&key("Return"), Some(0), &view),
            Some(KeyAction::InvokeDefault { group: 0, item: 0 })
        );
        assert_eq!(key_action(&key("Return"), Some(1), &view), None);
        assert_eq!(key_action(&key("Delete"), None, &view), None);
        assert_eq!(key_action(&key("Delete"), Some(9), &view), None);
    }

    // OBSERVABLE: urgency markers, the progress track and the focus ring project onto the row ids
    // the template defines.
    #[test]
    fn urgency_progress_and_focus_project_to_row_nodes() {
        let nodes = nodes_with_focus(&two_groups(), Some(1));
        assert!(nodes.contains(&visible("nc-item-1-2-urgent-critical", true)));
        assert!(nodes.contains(&visible("nc-item-1-1-urgent-critical", false)));
        assert!(nodes.contains(&visible("nc-item-2-1-urgent-low", true)));
        assert!(nodes.contains(&Node::Meter {
            id: "nc-item-1-2-progress",
            value: Some(40),
        }));
        assert!(nodes.contains(&Node::Meter {
            id: "nc-item-1-1-progress",
            value: None,
        }));
        assert!(nodes.contains(&visible("nc-item-1-2-focus", true)));
        assert!(nodes.contains(&visible("nc-item-1-1-focus", false)));
        assert!(nodes.contains(&visible("nc-item-2-1-focus", false)));
    }

    // OBSERVABLE: the template exposes the progress track as a progressbar.
    #[test]
    fn centre_progress_track_is_a_progressbar() {
        let template = include_str!("../../../ui/shell/notification-center.html");
        assert!(template
            .contains(r#"id="nc-item-1-2-progress" class="nc-progress" role="progressbar""#));
    }

    // The muted list has a row for every mute the history keeps, inside one scroll region, and
    // the last row takes focus and its name when the history holds that many mutes.
    #[test]
    fn muted_list_has_a_row_for_every_history_mute_in_a_scroll_region() {
        let template = include_str!("../../../ui/shell/notification-center.html");
        assert!(template.contains(
            r#"id="nc-muted-list" class="nc-muted-list" data-scroll="nc-muted-list""#
        ));
        let ids = center_ids();
        assert_eq!(ids.muted.len(), MAX_MUTED_SLOTS);
        for muted in &ids.muted {
            assert!(template.contains(&format!(r#"id="{}" class="nc-muted-row""#, muted.row)));
            assert!(template.contains(&format!(r#"id="{}" class="nc-focus-ring""#, muted.focus)));
        }
        let view = CenterView {
            dnd: false,
            groups: Vec::new(),
            muted_apps: (0..MAX_MUTED_SLOTS)
                .map(|slot| MutedApp {
                    app_key: format!("app-{slot}"),
                    app_name: format!("App {slot}"),
                })
                .collect(),
        };
        let last = MAX_MUTED_SLOTS - 1;
        let nodes = nodes_with_focus(&view, Some(last));
        assert!(nodes.contains(&visible("nc-muted-64", true)));
        assert!(nodes.contains(&text("nc-muted-64-name", "App 63")));
        assert!(nodes.contains(&visible("nc-muted-64-focus", true)));
        assert!(nodes.contains(&visible("nc-muted-63-focus", false)));
    }
}

#[cfg(test)]
mod toast_markup_tests {
    // Precedent: WAI-ARIA 1.2 status role for a non-modal, polite announcement (a toast that
    // does not take focus), as used by the shell's network status line.
    #[test]
    fn toast_card_is_a_polite_status_region() {
        let html = include_str!("../../../ui/shell/notification.html");
        assert!(html.contains(r#"id="notification-card" class="notification-card" role="status""#));
    }

    // Precedent: WAI-ARIA 1.2 log role for a history list that grows in order; the centre list is
    // a log with a name, not an unnamed scroll region.
    #[test]
    fn centre_list_is_a_named_log_region() {
        let html = include_str!("../../../ui/shell/notification-center.html");
        assert!(html.contains(r#"id="nc-list" class="nc-list" data-scroll="nc-list" role="log" aria-label="Notifications""#));
    }
}
