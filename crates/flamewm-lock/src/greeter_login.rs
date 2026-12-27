//! FlameGreet's login step and key handling. Authentication is greetd's job: this module sends the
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
    let mut env = vec![format!("XDG_SESSION_TYPE={session_type}")];
    if !session.desktop_names.is_empty() {
        env.push(format!("DESKTOP_NAMES={}", session.desktop_names));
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
    let _ = save_last(Path::new(LAST_PATH), &last);
    Ok(())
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

/// Applies one key. Typing edits the password; Left and Right change the user, Up and Down the
/// session. Changing the user clears the password, so it is never sent to a different account.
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
        GreeterKey::Left | GreeterKey::Right => {
            password.clear();
            let delta = if key == GreeterKey::Left { -1 } else { 1 };
            model.apply(&GreeterAction::CycleUser(delta));
        }
        GreeterKey::Up => model.apply(&GreeterAction::CycleSession(-1)),
        GreeterKey::Down => model.apply(&GreeterAction::CycleSession(1)),
    }
    KeyOutcome::Nothing
}
