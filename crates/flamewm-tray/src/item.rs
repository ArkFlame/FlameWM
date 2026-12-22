//! `StatusNotifierItem` identity, registration-string parsing and item properties. Pure: no bus access.

use std::collections::BTreeMap;
use std::fmt;

use crate::icon_cache::IconCacheKey;

pub const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";
pub const DEFAULT_ITEM_PATH: &str = "/StatusNotifierItem";
const MAX_NAME_BYTES: usize = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationError {
    Empty,
    TooLong,
    InvalidService,
    InvalidPath,
    MissingSender,
}

impl fmt::Display for RegistrationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Empty => "registration string is empty",
            Self::TooLong => "registration string exceeds 255 bytes",
            Self::InvalidService => "invalid bus name",
            Self::InvalidPath => "invalid object path",
            Self::MissingSender => "relative registration without a sender",
        })
    }
}

/// Item identity: bus service plus object path. Two registrations with the same pair are one item.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ItemKey {
    service: String,
    path: String,
}

impl ItemKey {
    pub fn new(service: &str, path: &str) -> Result<Self, RegistrationError> {
        if !valid_service(service) {
            return Err(RegistrationError::InvalidService);
        }
        if !valid_path(path) {
            return Err(RegistrationError::InvalidPath);
        }
        Ok(Self {
            service: service.to_owned(),
            path: path.to_owned(),
        })
    }

    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The `RegisteredStatusNotifierItems` form: service followed by object path.
    #[must_use]
    pub fn registry_string(&self) -> String {
        format!("{}{}", self.service, self.path)
    }
}

/// Parses the argument of `RegisterStatusNotifierItem`. Accepted forms: `service`,
/// `service/path`, and `/path` (service taken from the calling sender).
pub fn parse_registration(
    argument: &str,
    sender: Option<&str>,
) -> Result<ItemKey, RegistrationError> {
    if argument.is_empty() {
        return Err(RegistrationError::Empty);
    }
    if argument.len() > MAX_NAME_BYTES {
        return Err(RegistrationError::TooLong);
    }
    if argument.starts_with('/') {
        let sender = sender.ok_or(RegistrationError::MissingSender)?;
        return ItemKey::new(sender, argument);
    }
    match argument.find('/') {
        Some(index) => ItemKey::new(&argument[..index], &argument[index..]),
        None => ItemKey::new(argument, DEFAULT_ITEM_PATH),
    }
}

pub(crate) fn valid_service(service: &str) -> bool {
    if service.len() > MAX_NAME_BYTES {
        return false;
    }
    if let Some(unique) = service.strip_prefix(':') {
        // Unique connection names: `:` followed by dot-separated numeric components.
        return !unique.is_empty()
            && unique.contains('.')
            && unique
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'.');
    }
    // Well-known names: at least two elements, none empty or starting with a digit.
    let elements: Vec<&str> = service.split('.').collect();
    elements.len() >= 2
        && elements.iter().all(|element| {
            element
                .bytes()
                .next()
                .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
                && element
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        })
}

fn valid_path(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= MAX_NAME_BYTES
        && (path.len() == 1 || !path.ends_with('/'))
        && !path.contains("//")
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'/')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    Passive,
    #[default]
    Active,
    NeedsAttention,
}

impl Status {
    /// Unknown status strings are `None`; callers keep the default rather than guessing.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Passive" => Some(Self::Passive),
            "Active" => Some(Self::Active),
            "NeedsAttention" => Some(Self::NeedsAttention),
            _ => None,
        }
    }
}

/// One `IconPixmap` entry: `ARGB32`, network byte order, row-major, `width * height * 4` bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconPixmap {
    pub width: u32,
    pub height: u32,
    pub argb: Vec<u8>,
}

/// A property value as received from `GetAll`, reduced to what the tray consumes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropValue {
    Str(String),
    Bool(bool),
    /// `ToolTip` `(sa(iiay)ss)`: only the title (element 2) is kept.
    Tooltip(String),
    /// `IconPixmap` `a(iiay)` with malformed or oversized entries already dropped.
    Pixmaps(Vec<IconPixmap>),
    Other,
}

/// The subset of `org.kde.StatusNotifierItem` properties the tray renders.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemProps {
    pub id: String,
    pub title: String,
    pub status: Status,
    pub icon_name: String,
    /// `AttentionIconName`, shown in place of `icon_name` while the item needs attention.
    pub attention_icon_name: String,
    pub tooltip_title: String,
    pub menu_path: Option<String>,
    pub item_is_menu: bool,
    /// Stable, byte-bounded-cache keys for the item's decoded icons. The ARGB bytes
    /// themselves live in the shared [`crate::IconCache`], not in this snapshot.
    pub icon_pixmaps: Vec<IconCacheKey>,
    /// Cache keys for `AttentionIconPixmap`, shown in place of `icon_pixmaps` while the item
    /// needs attention.
    pub attention_icon_pixmaps: Vec<IconCacheKey>,
}

impl ItemProps {
    /// The icon the item shows now: its attention icon while `NeedsAttention` and it supplies one,
    /// otherwise the normal icon. Callers paint this pair and never read the fields directly.
    #[must_use]
    pub fn shown_icon(&self) -> (&str, &[IconCacheKey]) {
        let attention =
            !self.attention_icon_name.is_empty() || !self.attention_icon_pixmaps.is_empty();
        if self.status == Status::NeedsAttention && attention {
            (&self.attention_icon_name, &self.attention_icon_pixmaps)
        } else {
            (&self.icon_name, &self.icon_pixmaps)
        }
    }
}

fn take_text(props: &mut BTreeMap<String, PropValue>, key: &str) -> String {
    match props.remove(key) {
        Some(PropValue::Str(value)) => value,
        _ => String::new(),
    }
}

/// `IconName` is a freedesktop theme name, never a location. A name with a path separator or a
/// URI scheme would make the shell load an arbitrary local or remote file, so it is dropped here
/// and the item falls back to its pixmap or glyph. A name over `MAX_NAME_BYTES` is dropped too.
fn theme_icon_name(name: String) -> String {
    // A theme name is short; a multi-megabyte one would only bloat props and cache keys.
    if name.len() > MAX_NAME_BYTES || name.contains(['/', '\\', ':', '\0']) {
        String::new()
    } else {
        name
    }
}

/// Cache keys for a decoded `a(iiay)` property; an absent or wrong-shaped value has none.
fn pixmap_keys(value: Option<PropValue>) -> Vec<IconCacheKey> {
    match value {
        Some(PropValue::Pixmaps(pixmaps)) => pixmaps.iter().map(IconCacheKey::for_pixmap).collect(),
        _ => Vec::new(),
    }
}

impl ItemProps {
    #[must_use]
    pub fn from_props(props: &BTreeMap<String, PropValue>) -> Self {
        Self::from_owned_props(props.clone())
    }

    /// Same projection as [`ItemProps::from_props`], consuming the map so the kept strings and
    /// pixmap buffers are moved instead of copied. Receivers that decode a bus reply should use
    /// this: it avoids cloning up to `MAX_PIXMAP_BYTES` per icon a second time.
    #[must_use]
    pub fn from_owned_props(mut props: BTreeMap<String, PropValue>) -> Self {
        let status = match props.get("Status") {
            Some(PropValue::Str(value)) => Status::parse(value).unwrap_or_default(),
            _ => Status::default(),
        };
        let menu_path = {
            let path = take_text(&mut props, "Menu");
            Some(path).filter(|path| !path.is_empty() && path != "/")
        };
        let item_is_menu = matches!(props.remove("ItemIsMenu"), Some(PropValue::Bool(true)));
        let tooltip_title = match props.remove("ToolTip") {
            Some(PropValue::Tooltip(title)) => title,
            _ => String::new(),
        };
        // Keep only the stable content keys: the cache owns the bounded ARGB bytes, so
        // cloning an item snapshot cannot grow icon RAM without limit.
        let icon_pixmaps = pixmap_keys(props.remove("IconPixmap"));
        let attention_icon_pixmaps = pixmap_keys(props.remove("AttentionIconPixmap"));
        Self {
            id: take_text(&mut props, "Id"),
            title: take_text(&mut props, "Title"),
            status,
            icon_name: theme_icon_name(take_text(&mut props, "IconName")),
            attention_icon_name: theme_icon_name(take_text(&mut props, "AttentionIconName")),
            tooltip_title,
            menu_path,
            item_is_menu,
            icon_pixmaps,
            attention_icon_pixmaps,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_like_icon_names_are_dropped_and_theme_names_kept() {
        for hostile in [
            "/usr/share/pixmaps/evil.png",
            "../../etc/x",
            "file:///home/user/x.png",
            "C:\\x.png",
            "bad\0name",
        ] {
            let mut props = BTreeMap::new();
            props.insert("IconName".to_owned(), PropValue::Str(hostile.to_owned()));
            assert_eq!(ItemProps::from_props(&props).icon_name, "", "{hostile:?}");
        }
        let mut props = BTreeMap::new();
        props.insert(
            "IconName".to_owned(),
            PropValue::Str("network-wireless-symbolic".to_owned()),
        );
        assert_eq!(
            ItemProps::from_props(&props).icon_name,
            "network-wireless-symbolic"
        );
    }

    #[test]
    fn plain_service_uses_default_path() {
        let key = parse_registration("org.example.Tray-42-1", Some(":1.9")).unwrap();
        assert_eq!(key.service(), "org.example.Tray-42-1");
        assert_eq!(key.path(), DEFAULT_ITEM_PATH);
        assert_eq!(
            key.registry_string(),
            "org.example.Tray-42-1/StatusNotifierItem"
        );
    }

    #[test]
    fn service_with_path_splits_at_first_slash() {
        let key = parse_registration(":1.57/org/ayatana/NotificationItem/x", None).unwrap();
        assert_eq!(key.service(), ":1.57");
        assert_eq!(key.path(), "/org/ayatana/NotificationItem/x");
    }

    #[test]
    fn bare_path_takes_sender_as_service() {
        let key = parse_registration("/Item", Some(":1.12")).unwrap();
        assert_eq!(key.service(), ":1.12");
        assert_eq!(key.path(), "/Item");
        assert_eq!(
            parse_registration("/Item", None),
            Err(RegistrationError::MissingSender)
        );
    }

    #[test]
    fn rejects_empty_long_and_malformed_names() {
        assert_eq!(parse_registration("", None), Err(RegistrationError::Empty));
        let long = format!("org.{}", "a".repeat(260));
        assert_eq!(
            parse_registration(&long, None),
            Err(RegistrationError::TooLong)
        );
        assert_eq!(
            parse_registration("nodots", None),
            Err(RegistrationError::InvalidService)
        );
        assert_eq!(
            parse_registration("org.example.1bad", None),
            Err(RegistrationError::InvalidService)
        );
        assert_eq!(
            parse_registration(":1.x", None),
            Err(RegistrationError::InvalidService)
        );
        assert_eq!(
            parse_registration("org.example/bad path", None),
            Err(RegistrationError::InvalidPath)
        );
        assert_eq!(
            parse_registration("org.example/a//b", None),
            Err(RegistrationError::InvalidPath)
        );
        assert_eq!(
            parse_registration("org.example/a/", None),
            Err(RegistrationError::InvalidPath)
        );
    }

    #[test]
    fn status_parse_is_exact() {
        assert_eq!(
            Status::parse("NeedsAttention"),
            Some(Status::NeedsAttention)
        );
        assert_eq!(Status::parse("passive"), None);
        assert_eq!(Status::default(), Status::Active);
    }

    #[test]
    fn props_fill_fields_and_drop_empty_menu() {
        let mut props = BTreeMap::new();
        props.insert("Id".to_owned(), PropValue::Str("nm-applet".into()));
        props.insert("Title".to_owned(), PropValue::Str("Network".into()));
        props.insert("Status".to_owned(), PropValue::Str("NeedsAttention".into()));
        props.insert(
            "IconName".to_owned(),
            PropValue::Str("network-wired".into()),
        );
        props.insert("Menu".to_owned(), PropValue::Str("/MenuBar".into()));
        props.insert("ItemIsMenu".to_owned(), PropValue::Bool(true));
        let parsed = ItemProps::from_props(&props);
        assert_eq!(parsed.id, "nm-applet");
        assert_eq!(parsed.status, Status::NeedsAttention);
        assert_eq!(parsed.menu_path.as_deref(), Some("/MenuBar"));
        assert!(parsed.item_is_menu);

        props.insert("Menu".to_owned(), PropValue::Str("/".into()));
        props.insert("Status".to_owned(), PropValue::Str("Bogus".into()));
        props.insert("Title".to_owned(), PropValue::Other);
        let parsed = ItemProps::from_props(&props);
        assert_eq!(parsed.menu_path, None);
        assert_eq!(parsed.status, Status::Active);
        assert_eq!(parsed.title, "");
    }

    #[test]
    fn shown_icon_switches_to_attention_only_while_it_needs_attention() {
        let key = IconCacheKey {
            width: 16,
            height: 16,
            fingerprint: 3,
        };
        let mut item = ItemProps {
            icon_name: "mail-unread".into(),
            icon_pixmaps: vec![key],
            attention_icon_name: "mail-unread-urgent".into(),
            attention_icon_pixmaps: vec![IconCacheKey {
                fingerprint: 4,
                ..key
            }],
            ..ItemProps::default()
        };
        assert_eq!(item.shown_icon(), ("mail-unread", &[key][..]));
        item.status = Status::NeedsAttention;
        assert_eq!(item.shown_icon().0, "mail-unread-urgent");
        assert_eq!(item.shown_icon().1, &item.attention_icon_pixmaps[..]);
        // An item that needs attention but supplies no attention icon keeps its normal one.
        item.attention_icon_name.clear();
        item.attention_icon_pixmaps.clear();
        assert_eq!(item.shown_icon(), ("mail-unread", &[key][..]));
    }

    #[test]
    fn attention_icon_name_is_read_and_path_like_names_dropped() {
        let mut props = BTreeMap::new();
        props.insert(
            "AttentionIconName".to_owned(),
            PropValue::Str("chat-message-new".into()),
        );
        assert_eq!(
            ItemProps::from_props(&props).attention_icon_name,
            "chat-message-new"
        );
        props.insert(
            "AttentionIconName".to_owned(),
            PropValue::Str("/tmp/evil.png".into()),
        );
        assert_eq!(ItemProps::from_props(&props).attention_icon_name, "");
    }
}
