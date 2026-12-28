//! Greeter model for FlameGreet, the lock UI in `LockMode::Greeter`.
//!
//! Pure data: the user list (passwd plus the root-owned snapshot directory), the session list
//! (from `flamewm-dm-sessions`), and the selection state. No PAM, no greetd I/O, no `$HOME`.

use std::fs::{self, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use flamewm_api::session::SessionAction;
use flamewm_dm_sessions::Session;

use crate::settings::LockSettings;

/// Lowest UID offered on the greeter unless `/etc/flamewm/greeter.toml` says otherwise.
pub const DEFAULT_MIN_UID: u32 = 1000;
/// Root-owned snapshot directory written by `flamedm-snapshot@`.
pub const USERS_STATE_DIR: &str = "/var/lib/flamedm/users";
/// Root-owned greeter configuration (minimum UID, hide list).
pub const CONFIG_PATH: &str = "/etc/flamewm/greeter.toml";
/// Root-written export of the user's allowlisted look settings and images (SETTINGS-EXPORT.md).
pub const EXPORT_DIR: &str = "/var/lib/flamedm/export";
/// Last user and session ids, written by the greeter itself (mode 0600).
/// The greeter's own state directory (`_greetd`-owned, see tmpfiles.d); the root-owned parent
/// cannot be written by the greeter, so the file must live here.
pub const LAST_PATH: &str = "/var/lib/flamedm/state/last.toml";
pub const PASSWD_PATH: &str = "/etc/passwd";
/// Upper bound for passwd and last.toml reads; both are small in practice.
const MAX_FILE_BYTES: u64 = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserEntry {
    /// Login name: the greetd username.
    pub name: String,
    /// GECOS first field, else the login name.
    pub display_name: String,
    /// `<state>/<name>/avatar.png` when the snapshot provides one.
    pub avatar: Option<PathBuf>,
}

/// Last choices, as ids only (`/var/lib/flamedm/state/last.toml`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LastChoice {
    pub user: Option<String>,
    pub session: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GreeterAction {
    SelectUser(usize),
    SelectSession(usize),
    CycleUser(isize),
    CycleSession(isize),
    /// Login with the typed password. The password never enters the model: the presenter owns
    /// the buffer, runs the login, and wipes it.
    Submit,
    /// Suspend, reboot or power off. The presenter performs it; the model only records intent.
    Power(SessionAction),
}

#[derive(Clone, Debug, Default)]
pub struct GreeterModel {
    pub users: Vec<UserEntry>,
    pub sessions: Vec<Session>,
    pub selected_user: usize,
    pub selected_session: usize,
}

impl GreeterModel {
    /// Selects the last user and session when they still exist, else the first of each.
    pub fn new(users: Vec<UserEntry>, sessions: Vec<Session>, last: &LastChoice) -> Self {
        let selected_user = users
            .iter()
            .position(|user| last.user.as_deref() == Some(user.name.as_str()))
            .unwrap_or(0);
        let selected_session = sessions
            .iter()
            .position(|session| last.session.as_deref() == Some(session.id.as_str()))
            .unwrap_or(0);
        Self {
            users,
            sessions,
            selected_user,
            selected_session,
        }
    }

    pub fn user(&self) -> Option<&UserEntry> {
        self.users.get(self.selected_user)
    }

    pub fn session(&self) -> Option<&Session> {
        self.sessions.get(self.selected_session)
    }

    pub fn apply(&mut self, action: &GreeterAction) {
        match *action {
            GreeterAction::SelectUser(index) => {
                if index < self.users.len() {
                    self.selected_user = index;
                }
            }
            GreeterAction::SelectSession(index) => {
                if index < self.sessions.len() {
                    self.selected_session = index;
                }
            }
            GreeterAction::CycleUser(delta) => {
                self.selected_user = cycle(self.selected_user, self.users.len(), delta);
            }
            GreeterAction::CycleSession(delta) => {
                self.selected_session = cycle(self.selected_session, self.sessions.len(), delta);
            }
            GreeterAction::Submit | GreeterAction::Power(_) => {}
        }
    }
}

/// Wraps `index + delta` into `0..len`; an empty list stays at 0.
pub fn cycle(index: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    let len = len as isize;
    (index as isize + delta).rem_euclid(len) as usize
}

/// Login names: lowercase POSIX-style, so a name is always a safe path component.
pub fn valid_login(name: &str) -> bool {
    let mut chars = name.chars();
    let first_ok = matches!(chars.next(), Some('a'..='z' | '_'));
    first_ok && name.len() <= 32 && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '-'))
}

/// Parses passwd text into greeter users. Keeps UID >= `min_uid`, drops hidden names, invalid
/// names, and accounts whose shell cannot log in. Sorted by login name.
pub fn parse_passwd(text: &str, min_uid: u32, hide: &[String]) -> Vec<UserEntry> {
    let mut users: Vec<UserEntry> = text
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            if fields.len() < 7 {
                return None;
            }
            let uid: u32 = fields[2].parse().ok()?;
            let name = fields[0];
            let shell = fields[6];
            if uid < min_uid
                || !valid_login(name)
                || hide.iter().any(|hidden| hidden == name)
                || shell.ends_with("nologin")
                || shell.ends_with("/false")
            {
                return None;
            }
            let gecos_name = fields[4].split(',').next().unwrap_or("").trim();
            let display_name = if gecos_name.is_empty() {
                name.to_string()
            } else {
                gecos_name.to_string()
            };
            Some(UserEntry {
                name: name.to_string(),
                display_name,
                avatar: None,
            })
        })
        .collect();
    users.sort_by(|a, b| a.name.cmp(&b.name));
    users.dedup_by(|a, b| a.name == b.name);
    users
}

/// Reads passwd and attaches the snapshot avatar of each user when one exists.
pub fn load_users(
    passwd: &Path,
    state_dir: &Path,
    min_uid: u32,
    hide: &[String],
) -> io::Result<Vec<UserEntry>> {
    let text = read_capped(passwd)?;
    let mut users = parse_passwd(&text, min_uid, hide);
    for user in &mut users {
        let avatar = state_dir.join(&user.name).join("avatar.png");
        if avatar.is_file() {
            user.avatar = Some(avatar);
        }
    }
    Ok(users)
}

/// Parses `last.toml`: only the two `key = "value"` lines the greeter writes are read.
pub fn parse_last(text: &str) -> LastChoice {
    let mut last = LastChoice::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        if value.is_empty() {
            continue;
        }
        match key.trim() {
            "last_user" => last.user = Some(value.to_string()),
            "last_session" => last.session = Some(value.to_string()),
            _ => {}
        }
    }
    last
}

/// Reads `last.toml`; a missing or oversized file means no previous choice.
pub fn load_last(path: &Path) -> LastChoice {
    read_capped(path)
        .map(|text| parse_last(&text))
        .unwrap_or_default()
}

/// Reads at most [`MAX_FILE_BYTES`]. Bytes that are not UTF-8 are replaced rather than refused: one
/// legacy Latin-1 GECOS field in passwd would otherwise empty the whole login screen's user list.
fn read_capped(path: &Path) -> io::Result<String> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file too large"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Root-owned and not group- or world-writable: the only ownership the greeter reads config from.
fn trusted_meta(meta: &Metadata) -> bool {
    meta.uid() == 0 && meta.mode() & 0o022 == 0
}

/// A regular, trusted file. A symlink is never followed, so it is never trusted.
pub fn trusted_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && trusted_meta(&meta))
}

fn trusted_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && trusted_meta(&meta))
}

/// Reads a trusted file; anything else (missing, symlink, wrong owner, too large) is `None`.
fn read_trusted(path: &Path) -> Option<String> {
    if !trusted_file(path) {
        return None;
    }
    read_capped(path).ok()
}

/// Greeter configuration from `/etc/flamewm/greeter.toml`. Unknown keys are ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GreeterConfig {
    pub min_uid: u32,
    pub hide: Vec<String>,
}

impl Default for GreeterConfig {
    fn default() -> Self {
        Self {
            min_uid: DEFAULT_MIN_UID,
            hide: Vec::new(),
        }
    }
}

/// Parses `min_uid = N` and `hide = ["a", "b"]`. A bad value keeps the default.
pub fn parse_config(text: &str) -> GreeterConfig {
    let mut config = GreeterConfig::default();
    for line in text.lines() {
        let Some((key, raw)) = line.split_once('=') else {
            continue;
        };
        let value = raw.trim();
        match key.trim() {
            "min_uid" => {
                if let Ok(uid) = value.parse() {
                    config.min_uid = uid;
                }
            }
            "hide" => {
                config.hide = value
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .split(',')
                    .map(|name| name.trim().trim_matches('"').to_owned())
                    .filter(|name| !name.is_empty())
                    .collect();
            }
            _ => {}
        }
    }
    config
}

pub fn load_config() -> GreeterConfig {
    read_trusted(Path::new(CONFIG_PATH))
        .map(|text| parse_config(&text))
        .unwrap_or_default()
}

/// Look settings the greeter shows, from the export directory only. `None` means the neutral
/// default (or the FlameDM config default); the greeter never reads a home directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GreeterSettings {
    pub background_mode: Option<String>,
    pub background_color: Option<String>,
    pub accent: Option<String>,
    pub keyboard_layout: Option<String>,
    pub font_family: Option<String>,
    /// `-4..=8`; zero when absent.
    pub font_size_offset: i8,
    pub background_image: Option<PathBuf>,
    pub wallpaper: Option<PathBuf>,
}

/// `#rrggbb`.
fn is_hex_colour(value: &str) -> bool {
    value.len() == 7
        && value.starts_with('#')
        && value.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
}

/// A short identifier such as an accent name or a background mode.
fn is_word(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `^[a-z]{2,3}(_[A-Z]{2})?$`, the keyboard layout form the settings allowlist uses.
fn is_layout(value: &str) -> bool {
    let (language, region) = match value.split_once('_') {
        Some((language, region)) => (language, Some(region)),
        None => (value, None),
    };
    (2..=3).contains(&language.len())
        && language.bytes().all(|b| b.is_ascii_lowercase())
        && region.is_none_or(|r| r.len() == 2 && r.bytes().all(|b| b.is_ascii_uppercase()))
}

/// At most 64 printable ASCII characters, no `/`.
fn is_font_family(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| (0x20..=0x7e).contains(&b) && b != b'/')
}

/// Parses the root-written allowlist. Only the keys in SETTINGS-EXPORT.md are read, and each
/// value must pass its check; anything else is dropped (default deny).
pub fn parse_export(text: &str) -> GreeterSettings {
    let mut settings = GreeterSettings::default();
    for line in text.lines() {
        let Some((key, raw)) = line.split_once('=') else {
            continue;
        };
        let value = raw.trim().trim_matches('"');
        match key.trim() {
            "lockBackgroundMode" if is_word(value) => {
                settings.background_mode = Some(value.to_owned());
            }
            "lockBackgroundColor" if is_hex_colour(value) => {
                settings.background_color = Some(value.to_owned());
            }
            "accent" if is_hex_colour(value) || is_word(value) => {
                settings.accent = Some(value.to_owned());
            }
            "keyboardLayout" if is_layout(value) => {
                settings.keyboard_layout = Some(value.to_owned());
            }
            "fontFamily" if is_font_family(value) => {
                settings.font_family = Some(value.to_owned());
            }
            "fontSizeOffset" => {
                if let Ok(offset @ -4..=8) = value.parse::<i8>() {
                    settings.font_size_offset = offset;
                }
            }
            _ => {}
        }
    }
    settings
}

/// Loads the export. A missing or untrusted directory gives the defaults, never an error.
pub fn load_settings() -> GreeterSettings {
    let dir = Path::new(EXPORT_DIR);
    if !trusted_dir(dir) {
        return GreeterSettings::default();
    }
    let mut settings = read_trusted(&dir.join("lock.toml"))
        .map(|text| parse_export(&text))
        .unwrap_or_default();
    let image = |name: &str| {
        let path = dir.join(name);
        trusted_file(&path).then_some(path)
    };
    settings.background_image = image("lock-background.png");
    settings.wallpaper = image("wallpaper.png");
    settings
}

/// The lock look FlameGreet paints. The export's validated values go through the lock's own reader
/// (`LockSettings::from_lookup`), so both screens read the same keys with the same defaults. The
/// greeter has no user name line (the selector shows it), so `show_username` is off.
pub fn lock_settings(export: &GreeterSettings) -> LockSettings {
    let font_offset = export.font_size_offset.to_string();
    let mut settings = LockSettings::from_lookup(|key| match key {
        "lockBackgroundMode" => export.background_mode.as_deref(),
        "lockBackgroundColor" => export.background_color.as_deref(),
        "accent" => export.accent.as_deref(),
        "fontFamily" => export.font_family.as_deref(),
        "fontSizeOffset" => Some(font_offset.as_str()),
        _ => None,
    });
    settings
        .background_image
        .clone_from(&export.background_image);
    settings.show_username = false;
    settings
}

/// Builds the greeter model from the system files. Missing inputs give empty lists.
pub fn load_model() -> GreeterModel {
    let config = load_config();
    let users = load_users(
        Path::new(PASSWD_PATH),
        Path::new(USERS_STATE_DIR),
        config.min_uid,
        &config.hide,
    )
    .unwrap_or_default();
    let sessions = flamewm_dm_sessions::discover(&flamewm_dm_sessions::default_roots());
    let last = load_last(Path::new(LAST_PATH));
    GreeterModel::new(users, sessions, &last)
}

/// Writes `last.toml` atomically: temp file (mode 0600), fsync, rename. Ids that would break the
/// `key = "value"` format are left out.
pub fn save_last(path: &Path, last: &LastChoice) -> io::Result<()> {
    let mut text = String::new();
    if let Some(user) = last.user.as_deref().filter(|user| valid_login(user)) {
        text.push_str(&format!("last_user = \"{user}\"\n"));
    }
    if let Some(session) = last.session.as_deref().filter(|id| valid_session_id(id)) {
        text.push_str(&format!("last_session = \"{session}\"\n"));
    }
    let tmp = path.with_extension("toml.tmp");
    let _ = fs::remove_file(&tmp);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    fs::rename(&tmp, path)
}

/// Session ids are desktop file stems: letters, digits, `_`, `-` and `.`.
fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_choice_is_written_under_the_greeter_owned_state_directory() {
        // tmpfiles.d creates `/var/lib/flamedm/state` as `_greetd`; the root-owned parent is not
        // writable by the greeter, so the file must sit directly inside that directory.
        assert_eq!(
            Path::new(LAST_PATH).parent(),
            Some(Path::new("/var/lib/flamedm/state"))
        );
    }

    fn session(id: &str) -> Session {
        Session {
            id: id.to_string(),
            name: id.to_string(),
            exec: vec![id.to_string()],
            desktop_names: String::new(),
            kind: flamewm_dm_sessions::SessionKind::Wayland,
        }
    }

    fn user(name: &str) -> UserEntry {
        UserEntry {
            name: name.to_string(),
            display_name: name.to_string(),
            avatar: None,
        }
    }

    #[test]
    fn passwd_filters_uid_shell_hide_and_names() {
        let text = "root:x:0:0:root:/root:/bin/bash\n\
                    ann:x:1000:1000:Ann Lee,,,:/home/ann:/bin/bash\n\
                    svc:x:1001:1001::/var/svc:/usr/sbin/nologin\n\
                    Bad:x:1002:1002::/home/bad:/bin/bash\n\
                    gone:x:1003:1003::/home/gone:/bin/bash\n\
                    bob:x:1004:1004::/home/bob:/bin/bash\n\
                    short:x:1005\n";
        let users = parse_passwd(text, 1000, &["gone".to_string()]);
        let names: Vec<&str> = users.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, ["ann", "bob"]);
        assert_eq!(users[0].display_name, "Ann Lee");
        assert_eq!(users[1].display_name, "bob");
    }

    #[test]
    fn a_legacy_latin1_gecos_field_keeps_every_user() {
        let dir = std::env::temp_dir().join(format!("flamegreet-passwd-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        let passwd = dir.join("passwd");
        let mut bytes = b"ann:x:1000:1000:Jos\xE9:/home/ann:/bin/bash\n".to_vec();
        bytes.extend_from_slice(b"bob:x:1001:1001::/home/bob:/bin/bash\n");
        fs::write(&passwd, &bytes).expect("write passwd");
        let loaded = load_users(&passwd, &dir.join("state"), 1000, &[]);
        fs::remove_dir_all(&dir).ok();
        let users = loaded.expect("a non-UTF-8 passwd still loads");
        let names: Vec<&str> = users.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, ["ann", "bob"]);
        assert_eq!(users[0].display_name, "Jos\u{FFFD}");
    }

    #[test]
    fn login_names_are_path_safe() {
        assert!(valid_login("ann-1_x"));
        assert!(!valid_login("../etc"));
        assert!(!valid_login("a/b"));
        assert!(!valid_login(""));
        assert!(!valid_login("1abc"));
        assert!(!valid_login(&"a".repeat(33)));
    }

    #[test]
    fn last_choice_restores_selection_or_falls_back() {
        let users = vec![user("ann"), user("bob")];
        let sessions = vec![session("plasma"), session("flamewm")];
        let last = parse_last("last_user = \"bob\"\nlast_session = \"flamewm\"\n");
        let model = GreeterModel::new(users.clone(), sessions.clone(), &last);
        assert_eq!(model.selected_user, 1);
        assert_eq!(model.selected_session, 1);

        let stale = LastChoice {
            user: Some("gone".into()),
            session: Some("gone".into()),
        };
        let model = GreeterModel::new(users, sessions, &stale);
        assert_eq!((model.selected_user, model.selected_session), (0, 0));
    }

    #[test]
    fn cycling_wraps_and_empty_lists_stay_at_zero() {
        assert_eq!(cycle(0, 3, -1), 2);
        assert_eq!(cycle(2, 3, 1), 0);
        assert_eq!(cycle(0, 0, 1), 0);

        let mut model = GreeterModel {
            users: vec![user("ann"), user("bob")],
            ..GreeterModel::default()
        };
        model.apply(&GreeterAction::CycleUser(-1));
        assert_eq!(model.user().map(|u| u.name.as_str()), Some("bob"));
        model.apply(&GreeterAction::SelectUser(9));
        assert_eq!(model.selected_user, 1, "out-of-range select is ignored");
    }
}
