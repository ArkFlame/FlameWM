//! `FlameGreet`'s login step and key handling. Authentication is greetd's job: this module sends the
//! typed password through the greetd flow, records the choice on success, and maps key presses to
//! greeter actions. It never opens PAM and never reads a home directory.

use std::path::Path;

use flamewm_dm_ipc::{self as ipc, AuthMessageType, AuthResponder, LoginError};
use flamewm_dm_sessions::SessionKind;

use crate::greeter::{GreeterAction, GreeterModel, LAST_PATH, LastChoice, save_last};
use crate::secret::PasswordBuffer;

/// Answers greetd's secret prompts with the typed password. It borrows the buffer, so the password
/// is never copied here; the buffer's owner wipes it. Visible prompts are declined: the greeter has
/// no text field for them, so such a login is cancelled.
struct TypedPassword<'a>(&'a PasswordBuffer);

impl AuthResponder for TypedPassword<'_> {
    fn answer(&mut self, kind: AuthMessageType, _prompt: &str) -> Option<&str> {
        match kind {
            AuthMessageType::Secret => Some(self.0.as_str()),
            AuthMessageType::Visible | AuthMessageType::Info | AuthMessageType::Error => None,
        }
    }
}

/// System-wide variables every session gets, as `pam_env` gives them under SDDM. Both files are
/// root-owned; the distro's greetd PAM stack reads neither.
const SYSTEM_ENV_FILES: [&str; 2] = ["/etc/environment", "/etc/default/locale"];

/// Parses `KEY=VALUE` lines (`pam_env` envfile form): comments and malformed names are skipped, an
/// `export ` prefix and one pair of surrounding quotes are dropped. Nothing is expanded.
fn parse_env_file(text: &str) -> impl Iterator<Item = String> + '_ {
    text.lines().filter_map(|line| {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (key, value) = line.split_once('=')?;
        let valid = !key.is_empty()
            && !key.starts_with(|c: char| c.is_ascii_digit())
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        let value = ['"', '\'']
            .iter()
            .find_map(|&q| value.strip_prefix(q)?.strip_suffix(q))
            .unwrap_or(value);
        valid.then(|| format!("{key}={value}"))
    })
}

/// Logs in as the selected user with the selected session. `Ok(())` means greetd accepted the
/// session start; the caller then exits 0 and greetd takes over.
///
/// # Errors
/// Returns [`LoginError`] for a missing selection, a socket failure, greetd's refusal (a wrong
/// password is `AuthError`), or a cancelled prompt. A refused login leaves greetd clean for a retry.
pub fn log_in(
    model: &GreeterModel,
    password: &PasswordBuffer,
    socket: &Path,
) -> Result<(), LoginError> {
    let (Some(user), Some(session)) = (model.user(), model.session()) else {
        return Err(LoginError::Protocol("no user or session selected".into()));
    };
    let session_type = match session.kind {
        SessionKind::Wayland => "wayland",
        SessionKind::X11 => "x11",
    };
    // System variables first, so the session identity below always wins.
    let mut env: Vec<String> = Vec::new();
    for path in SYSTEM_ENV_FILES {
        if let Ok(text) = std::fs::read_to_string(path) {
            env.extend(parse_env_file(&text));
        }
    }
    env.push(format!("XDG_SESSION_TYPE={session_type}"));
    env.push(format!("DESKTOP_SESSION={}", session.id));
    if !session.desktop_names.is_empty() {
        let current = session
            .desktop_names
            .trim_end_matches(';')
            .replace(';', ":");
        env.push(format!("DESKTOP_NAMES={}", session.desktop_names));
        env.push(format!("XDG_CURRENT_DESKTOP={current}"));
        env.push(format!("XDG_SESSION_DESKTOP={current}"));
    }
    let mut stream = ipc::connect(socket).map_err(|e| LoginError::Protocol(e.to_string()))?;
    ipc::login(
        &mut stream,
        &user.name,
        &session.exec,
        &env,
        &mut TypedPassword(password),
    )?;
    let last = LastChoice {
        user: Some(user.name.clone()),
        session: Some(session.id.clone()),
    };
    // The session has started; a failed save only means the next greeter opens unselected.
    if let Err(error) = save_last(Path::new(LAST_PATH), &last) {
        flamewm_api::diag_eprintln!("flamegreet: could not remember the last choice: {error}");
    }
    Ok(())
}

/// Longest refusal text the status line shows, in characters. The status line does not wrap, so the
/// cap keeps "Authentication unavailable: " plus the text inside the lock's message box.
const DETAIL_MAX_CHARS: usize = 48;

/// The status-line detail for a refused login: greetd's own description, or the protocol note for
/// other failures. Control characters become spaces and the text is capped. `None` when empty.
#[must_use]
pub fn refusal_detail(error: &LoginError) -> Option<String> {
    let text: String = error
        .to_string()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(DETAIL_MAX_CHARS).collect())
}

/// A key the greeter reads. The presenter translates its keyboard events into these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GreeterKey {
    Char(char),
    Backspace,
    Enter,
    Escape,
    Left,
    Right,
    Up,
    Down,
}

/// What the presenter does after a key: nothing more, or start the login.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyOutcome {
    Nothing,
    Submit,
}

/// Applies one key. Typing edits the password; Left and Right change the desktop, Up and Down the
/// user. Changing the user clears the password, so it is never sent to a different account.
/// Enter asks for the login and leaves the buffer untouched.
pub fn handle_key(
    key: GreeterKey,
    model: &mut GreeterModel,
    password: &mut PasswordBuffer,
) -> KeyOutcome {
    match key {
        GreeterKey::Char(c) => password.push(c),
        GreeterKey::Backspace => password.backspace(),
        GreeterKey::Escape => password.clear(),
        GreeterKey::Enter => return KeyOutcome::Submit,
        // Left/Right switch the desktop (the choice people reach for); Up/Down switch the user.
        GreeterKey::Left => model.apply(&GreeterAction::CycleSession(-1)),
        GreeterKey::Right => model.apply(&GreeterAction::CycleSession(1)),
        GreeterKey::Up | GreeterKey::Down => {
            password.clear();
            let delta = if key == GreeterKey::Up { -1 } else { 1 };
            model.apply(&GreeterAction::CycleUser(delta));
        }
    }
    KeyOutcome::Nothing
}

#[cfg(test)]
mod tests {
    use super::{DETAIL_MAX_CHARS, LoginError, refusal_detail};
    use flamewm_dm_ipc::ErrorType;

    #[test]
    fn greetd_description_is_the_detail() {
        let error = LoginError::Greetd {
            error_type: ErrorType::Error,
            description: "No such user".into(),
        };
        assert_eq!(refusal_detail(&error).as_deref(), Some("No such user"));
    }

    #[test]
    fn control_characters_become_spaces_and_edges_are_trimmed() {
        let error = LoginError::Greetd {
            error_type: ErrorType::Error,
            description: "  first line\nsecond\tline  ".into(),
        };
        assert_eq!(
            refusal_detail(&error).as_deref(),
            Some("first line second line")
        );
    }

    #[test]
    fn long_descriptions_are_capped_by_characters() {
        let error = LoginError::Greetd {
            error_type: ErrorType::Error,
            description: "é".repeat(DETAIL_MAX_CHARS + 10),
        };
        let detail = refusal_detail(&error).expect("a non-empty description");
        assert_eq!(detail.chars().count(), DETAIL_MAX_CHARS);
    }

    #[test]
    fn empty_description_shows_nothing() {
        let error = LoginError::Greetd {
            error_type: ErrorType::Error,
            description: " \n".into(),
        };
        assert_eq!(refusal_detail(&error), None);
    }

    #[test]
    fn protocol_failures_show_their_note() {
        let error = LoginError::Protocol("socket closed".into());
        assert_eq!(
            refusal_detail(&error).as_deref(),
            Some("greetd protocol: socket closed")
        );
    }
}
