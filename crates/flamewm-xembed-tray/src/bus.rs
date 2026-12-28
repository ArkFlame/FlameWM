//! Session-bus side of the tray. One connection serves every docked icon's `StatusNotifierItem`:
//! each icon owns its own well-known name, which is how the host keys it, and all of them share the
//! object path. Clicks are queued here and forwarded to X by the reactor loop, so no X call runs
//! inside a bus callback.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::CString;
use std::time::Duration;

use dbus::Message;
use dbus::strings::ErrorName;
use flamewm_api::{FlameError, FlameResult};
use flamewm_dbus_reactor::{
    BusKind, BusPump, BusWatch, MatchSubscription, MessageDisposition, MessageItem, NameRequest,
    from_bus_daemon,
};

use crate::export::{
    ERROR_INVALID_ARGS, ERROR_PROPERTY_READ_ONLY, ERROR_UNKNOWN_INTERFACE, ERROR_UNKNOWN_OBJECT,
    ERROR_UNKNOWN_PROPERTY, INTROSPECTABLE_INTERFACE, ITEM_INTERFACE, ItemView,
    PROPERTIES_INTERFACE, PropertyMap, WATCHER_INTERFACE, WATCHER_NAME, WATCHER_PATH,
    introspection_xml, properties,
};
use crate::sni::{ITEM_PATH, click_for_method, item_bus_name};
use crate::{CapturedIcon, TrayClick};

/// How long a well-known name request may wait for the bus before it is reported as failed.
const NAME_TIMEOUT: Duration = Duration::from_secs(1);

/// The state of one docked icon as the host sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    name: String,
    title: String,
    icon: Option<CapturedIcon>,
}

/// Which properties a refresh changed. Signals are sent once per batch, not per icon, because the
/// host applies an item signal to every item this connection exports.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Changed {
    pub title: bool,
    pub icon: bool,
}

impl Changed {
    #[must_use]
    pub const fn any(self) -> bool {
        self.title || self.icon
    }

    /// The flags of two batches combined: a signal is due if either batch needs one.
    #[must_use]
    pub const fn merge(self, other: Self) -> Self {
        Self {
            title: self.title || other.title,
            icon: self.icon || other.icon,
        }
    }
}

/// A click the host sent to a docked icon, with the pointer position it reported in root space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Click {
    pub window: u32,
    pub kind: TrayClick,
    pub root: (i32, i32),
}

/// Everything the bus callbacks read and write, kept free of bus and X handles.
#[derive(Debug, Default)]
struct State {
    items: BTreeMap<u32, Snapshot>,
    clicks: Vec<Click>,
    watcher_arrived: bool,
}

impl State {
    /// The docked window whose well-known name is `name`, if any.
    fn window_for_name(&self, name: &str) -> Option<u32> {
        self.items
            .iter()
            .find(|(_, snapshot)| snapshot.name == name)
            .map(|(window, _)| *window)
    }

    /// Stores a new title and icon. A missing icon keeps the last one: an unmapped or oversized
    /// client has no pixels to read, and the host should keep showing the last picture.
    fn refresh(&mut self, window: u32, title: String, icon: Option<CapturedIcon>) -> Changed {
        let Some(snapshot) = self.items.get_mut(&window) else {
            return Changed::default();
        };
        let title_changed = snapshot.title != title;
        let icon_changed = match icon {
            Some(icon) if snapshot.icon.as_ref() != Some(&icon) => {
                snapshot.icon = Some(icon);
                true
            }
            _ => false,
        };
        snapshot.title = title;
        Changed {
            title: title_changed,
            icon: icon_changed,
        }
    }

    fn properties_for(&self, window: u32) -> Option<PropertyMap> {
        let snapshot = self.items.get(&window)?;
        Some(properties(&ItemView {
            window,
            title: &snapshot.title,
            icon: snapshot.icon.as_ref(),
        }))
    }
}

/// The exported items on one session-bus connection.
pub struct SniExport {
    pump: BusPump,
    _owner_watch: MatchSubscription,
    state: RefCell<State>,
}

impl SniExport {
    /// Opens the session bus and watches for the host's watcher to appear.
    pub fn connect() -> FlameResult<Self> {
        let pump = BusPump::connect(BusKind::Session)?;
        let owner_watch = pump.add_match(&owner_rule())?;
        Ok(Self {
            pump,
            _owner_watch: owner_watch,
            state: RefCell::new(State::default()),
        })
    }

    /// The descriptor to poll. Read on each call: a dropped connection closes it.
    #[must_use]
    pub fn watch(&self) -> BusWatch {
        self.pump.watch_or_quiet()
    }

    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.pump.is_connected()
    }

    /// Opens a fresh session-bus connection after the old one dropped, takes back the name of every
    /// docked icon, and registers them with the watcher. Nothing is swapped in unless every step
    /// succeeds, so a failed attempt leaves the export as it was and the caller can retry.
    pub fn reconnect(&mut self) -> FlameResult<()> {
        let pump = BusPump::connect(BusKind::Session)?;
        let owner_watch = pump.add_match(&owner_rule())?;
        for snapshot in self.state.get_mut().items.values() {
            if let NameRequest::Taken(_) = pump.request_name_within(&snapshot.name, NAME_TIMEOUT)? {
                return Err(FlameError::unavailable(format!(
                    "bus name {} is held by another process",
                    snapshot.name
                )));
            }
        }
        self.pump = pump;
        self._owner_watch = owner_watch;
        self.register_all()
    }

    /// Exports a newly docked window under its own name and registers it with the watcher.
    /// `Ok(false)` when another process already holds the name.
    pub fn dock(
        &mut self,
        window: u32,
        title: String,
        icon: Option<CapturedIcon>,
    ) -> FlameResult<bool> {
        let name = item_bus_name(std::process::id(), window);
        match self.pump.request_name_within(&name, NAME_TIMEOUT)? {
            NameRequest::Owned => {}
            NameRequest::Taken(_) => return Ok(false),
        }
        self.state.get_mut().items.insert(
            window,
            Snapshot {
                name: name.clone(),
                title,
                icon,
            },
        );
        self.register_name(&name)?;
        Ok(true)
    }

    /// Stops exporting a window and gives its name back; the host drops the item when the name goes.
    pub fn undock(&mut self, window: u32) -> FlameResult<()> {
        if let Some(snapshot) = self.state.get_mut().items.remove(&window) {
            self.pump.release_name(&snapshot.name)?;
        }
        Ok(())
    }

    /// Records a new title and icon for a docked window. Nothing is sent until [`Self::announce`].
    pub fn refresh(&mut self, window: u32, title: String, icon: Option<CapturedIcon>) -> Changed {
        self.state.get_mut().refresh(window, title, icon)
    }

    /// Sends the signals for what changed. A batch sends each kind at most once.
    pub fn announce(&self, changed: Changed) -> FlameResult<()> {
        if changed.title {
            self.emit("NewTitle")?;
        }
        if changed.icon {
            self.emit("NewIcon")?;
        }
        Ok(())
    }

    /// Registers every exported item with the watcher. Runs at startup and whenever the watcher
    /// appears, so a watcher started after the tray still lists the icons.
    pub fn register_all(&self) -> FlameResult<()> {
        let names: Vec<String> = self
            .state
            .borrow()
            .items
            .values()
            .map(|snapshot| snapshot.name.clone())
            .collect();
        for name in &names {
            self.register_name(name)?;
        }
        Ok(())
    }

    /// Clicks received since the last call.
    pub fn take_clicks(&self) -> Vec<Click> {
        std::mem::take(&mut self.state.borrow_mut().clicks)
    }

    /// True once after the watcher's owner appears on the bus.
    pub fn take_watcher_arrival(&self) -> bool {
        std::mem::take(&mut self.state.borrow_mut().watcher_arrived)
    }

    /// Serves the calls and signals waiting on the bus.
    pub fn pump_ready(&self) -> FlameResult<()> {
        self.pump
            .on_ready_with_object_path(
                ITEM_PATH,
                |message| item_call(&self.state, message),
                |message| bus_signal(&self.state, message),
            )
            .map(|_| ())
    }

    fn register_name(&self, name: &str) -> FlameResult<()> {
        let message = Message::new_method_call(
            WATCHER_NAME,
            WATCHER_PATH,
            WATCHER_INTERFACE,
            "RegisterStatusNotifierItem",
        )
        .map_err(FlameError::unavailable)?
        .append1(name);
        self.pump.send(message).map(|_| ())
    }

    fn emit(&self, member: &str) -> FlameResult<()> {
        let signal = Message::new_signal(ITEM_PATH, ITEM_INTERFACE, member)
            .map_err(FlameError::unavailable)?;
        self.pump.send(signal).map(|_| ())
    }
}

fn owner_rule() -> String {
    format!(
        "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',\
         interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{WATCHER_NAME}'"
    )
}

/// Routes a method call on the item path: introspection, the three property methods, and the item's
/// own methods. Anything else is left to the pump's default reply.
fn item_call(state: &RefCell<State>, message: &Message) -> MessageDisposition {
    let interface = message.interface();
    let member = message.member();
    match (interface.as_deref(), member.as_deref()) {
        (Some(INTROSPECTABLE_INTERFACE), Some("Introspect")) => {
            MessageDisposition::Reply(message.method_return().append1(introspection_xml()))
        }
        (Some(PROPERTIES_INTERFACE), Some("Get")) => get_property(state, message),
        (Some(PROPERTIES_INTERFACE), Some("GetAll")) => get_all(state, message),
        (Some(PROPERTIES_INTERFACE), Some("Set")) => error_reply(
            message,
            ERROR_PROPERTY_READ_ONLY,
            "the item's properties are read-only",
        ),
        (Some(ITEM_INTERFACE), Some(method)) => item_method(state, message, method),
        _ => MessageDisposition::Unhandled,
    }
}

fn get_property(state: &RefCell<State>, message: &Message) -> MessageDisposition {
    let Ok((interface, property)) = message.read2::<&str, &str>() else {
        return error_reply(message, ERROR_INVALID_ARGS, "Get takes two strings");
    };
    let window = window_of(state, message);
    let Some(window) = window else {
        return error_reply(
            message,
            ERROR_UNKNOWN_OBJECT,
            "no item is exported under this name",
        );
    };
    if interface != ITEM_INTERFACE {
        return error_reply(
            message,
            ERROR_UNKNOWN_INTERFACE,
            "the item serves org.kde.StatusNotifierItem only",
        );
    }
    let value = state
        .borrow()
        .properties_for(window)
        .and_then(|mut map| map.remove(property));
    match value {
        Some(value) => MessageDisposition::Reply(message.method_return().append1(value)),
        None => error_reply(message, ERROR_UNKNOWN_PROPERTY, "no such property"),
    }
}

fn get_all(state: &RefCell<State>, message: &Message) -> MessageDisposition {
    let Ok(interface) = message.read1::<&str>() else {
        return error_reply(message, ERROR_INVALID_ARGS, "GetAll takes one string");
    };
    let Some(window) = window_of(state, message) else {
        return error_reply(
            message,
            ERROR_UNKNOWN_OBJECT,
            "no item is exported under this name",
        );
    };
    let map = if interface == ITEM_INTERFACE {
        state.borrow().properties_for(window).unwrap_or_default()
    } else {
        PropertyMap::new()
    };
    MessageDisposition::Reply(message.method_return().append1(map))
}

/// The item's own methods. The click methods are queued for X and answered at once; the reactor
/// loop forwards them after this callback returns.
fn item_method(state: &RefCell<State>, message: &Message, member: &str) -> MessageDisposition {
    let Some(window) = window_of(state, message) else {
        return error_reply(
            message,
            ERROR_UNKNOWN_OBJECT,
            "no item is exported under this name",
        );
    };
    if member == "Scroll" {
        if message.read2::<i32, &str>().is_err() {
            return error_reply(
                message,
                ERROR_INVALID_ARGS,
                "Scroll takes an int and a string",
            );
        }
        return MessageDisposition::Reply(message.method_return());
    }
    let Some(click) = click_for_method(member) else {
        return MessageDisposition::Unhandled;
    };
    let Ok((x, y)) = message.read2::<i32, i32>() else {
        return error_reply(message, ERROR_INVALID_ARGS, "the click takes two ints");
    };
    state.borrow_mut().clicks.push(Click {
        window,
        kind: click,
        root: (x, y),
    });
    MessageDisposition::Reply(message.method_return())
}

fn window_of(state: &RefCell<State>, message: &Message) -> Option<u32> {
    let destination = message.destination()?;
    let name: &str = &destination;
    state.borrow().window_for_name(name)
}

fn bus_signal(state: &RefCell<State>, message: &Message) -> MessageDisposition {
    let sender = message.sender();
    if !from_bus_daemon(sender.as_deref())
        || message.member().as_deref() != Some("NameOwnerChanged")
    {
        return MessageDisposition::Unhandled;
    }
    let items = message.get_items();
    if let [MessageItem::Str(name), _, MessageItem::Str(new_owner)] = items.as_slice() {
        if name.as_str() == WATCHER_NAME && !new_owner.is_empty() {
            state.borrow_mut().watcher_arrived = true;
        }
    }
    MessageDisposition::Handled
}

fn error_reply(message: &Message, name: &str, text: &str) -> MessageDisposition {
    let name = ErrorName::new(name).expect("D-Bus error names in this module are constants");
    let text = CString::new(text).unwrap_or_default();
    MessageDisposition::Reply(message.error(&name, &text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icon(byte: u8) -> CapturedIcon {
        CapturedIcon {
            width: 1,
            height: 1,
            argb: vec![byte, byte, byte, byte],
        }
    }

    fn state_with(window: u32, name: &str) -> State {
        let mut state = State::default();
        state.items.insert(
            window,
            Snapshot {
                name: name.to_owned(),
                title: "Steam".to_owned(),
                icon: Some(icon(1)),
            },
        );
        state
    }

    #[test]
    fn a_name_maps_to_its_window_only() {
        let state = state_with(0x42, "org.kde.StatusNotifierItem-7-66");
        assert_eq!(
            state.window_for_name("org.kde.StatusNotifierItem-7-66"),
            Some(0x42)
        );
        assert_eq!(
            state.window_for_name("org.kde.StatusNotifierItem-7-67"),
            None
        );
    }

    #[test]
    fn refresh_reports_only_what_changed() {
        let mut state = state_with(1, "n");
        assert_eq!(
            state.refresh(1, "Steam".to_owned(), Some(icon(1))),
            Changed::default()
        );
        assert_eq!(
            state.refresh(1, "Steam Beta".to_owned(), Some(icon(1))),
            Changed {
                title: true,
                icon: false
            }
        );
        assert_eq!(
            state.refresh(1, "Steam Beta".to_owned(), Some(icon(9))),
            Changed {
                title: false,
                icon: true
            }
        );
    }

    #[test]
    fn a_missing_icon_keeps_the_last_picture() {
        let mut state = state_with(1, "n");
        assert_eq!(
            state.refresh(1, "Steam".to_owned(), None),
            Changed::default()
        );
        assert_eq!(state.items[&1].icon, Some(icon(1)));
    }

    #[test]
    fn refresh_of_an_undocked_window_changes_nothing() {
        let mut state = State::default();
        assert_eq!(
            state.refresh(5, "x".to_owned(), Some(icon(1))),
            Changed::default()
        );
        assert!(state.items.is_empty());
    }

    #[test]
    fn properties_come_from_the_stored_snapshot() {
        let state = state_with(0x42, "n");
        let map = state.properties_for(0x42).expect("the window is exported");
        assert!(map.contains_key("IconPixmap"));
        assert!(state.properties_for(0x43).is_none());
    }

    #[test]
    fn changed_merges_both_flags() {
        let merged = Changed {
            title: true,
            icon: false,
        }
        .merge(Changed {
            title: false,
            icon: true,
        });
        assert_eq!(
            merged,
            Changed {
                title: true,
                icon: true
            }
        );
        assert!(merged.any());
        assert!(!Changed::default().any());
    }

    #[test]
    fn owner_rule_filters_on_the_watcher_name() {
        assert!(owner_rule().contains("arg0='org.kde.StatusNotifierWatcher'"));
    }
}
