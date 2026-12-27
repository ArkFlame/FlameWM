//! FlameGreet, the login screen. greetd starts it with no arguments and `GREETD_SOCK` in the
//! environment. It exits 0 only after greetd accepts the session start; any other exit is a failure
//! and greetd restarts it under its cap.
//!
//! The presenter owns the fullscreen window, the keyboard and the password buffer. It paints the
//! lock document (the lock screen's look) with the user and session selectors filled in, and turns
//! each key press into a `greeter_login` call. The password never leaves `PasswordBuffer`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;

use flamewm_api::session::SessionCapabilities;
use flamewm_dm_ipc as ipc;
use flamewm_lock::document::{self, SharedBackground};
use flamewm_lock::greeter::{self, GreeterModel};
use flamewm_lock::greeter_login::{self, GreeterKey, KeyOutcome};
use flamewm_lock::native_time::local_now;
use flamewm_lock::power::{POWER_ORDER, PowerUi};
use flamewm_lock::present::{Frame, paint_document};
use flamewm_lock::secret::PasswordBuffer;
use flamewm_lock::settings::LockSettings;
use flamewm_lock::state::Status;
use flamewm_lock::view::LockView;
use flamewm_render_core::RuntimeDocument;
use flamewm_ui_document::{UiDocumentAccess, UiDocumentView};
use flamewm_ui_wayland::{Key, KeyFlow, WindowOptions, WindowSpec, run_window_with};

/// Size requested before the compositor makes the window fullscreen.
const WINDOW_HINT: (u32, u32) = (1280, 720);

/// Everything the key and paint callbacks share. Both run on the window's one thread, so a
/// `RefCell` is enough; the key callback borrows it mutably, the paint callback only reads it.
struct Greeter {
    model: GreeterModel,
    password: PasswordBuffer,
    socket: PathBuf,
    /// The export's look with the user name line off.
    settings: LockSettings,
    /// Attempt status for the status line: `Failed` tints the field red.
    status: Status,
    /// Set only when greetd accepted the session start. Decides the exit code.
    logged_in: bool,
}

/// Paint-side cache. The blurred background is built once per output size. The applied document is
/// built once per size and selected user (the avatar); a repaint clones it and applies only the view.
struct Painter {
    /// The compiled lock template, decoded once.
    template: RuntimeDocument,
    background: Option<(u32, u32, SharedBackground)>,
    /// Key: width, height, avatar. A key change rebuilds the document.
    sized: Option<((u32, u32, Option<PathBuf>), RuntimeDocument)>,
}

impl Painter {
    fn paint(
        &mut self,
        state: &Greeter,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<Frame, String> {
        let avatar = state.model.user().and_then(|user| user.avatar.clone());
        let key = (width, height, avatar.clone());
        if !self
            .sized
            .as_ref()
            .is_some_and(|(cached, _)| *cached == key)
        {
            let document = self.build(state, width, height, avatar)?;
            self.sized = Some((key, document));
        }
        let Some((_, sized)) = self.sized.as_ref() else {
            return Err("greeter document missing for this size".to_string());
        };
        let mut runtime = sized.clone();
        {
            let mut access = UiDocumentView::from_runtime(&mut runtime, None);
            let view = LockView::project(
                &state.settings,
                local_now(),
                "",
                &state.password,
                state.status,
                false,
            );
            document::apply_view(&mut access, &view)?;
            // The greeter has no power row: the idle view keeps the lock's dialogs hidden, then the
            // icons and labels are hidden as well.
            let power = PowerUi::new(SessionCapabilities::default()).view();
            document::apply_power(&mut access, width, height, &power)?;
            for index in 0..POWER_ORDER.len() {
                access.visible(&format!("lock-power-{index}"), false)?;
                access.visible(&format!("lock-power-label-{index}"), false)?;
            }
            document::apply_greeter(&mut access, &state.model)?;
        }
        paint_document(&runtime, width, height, scale)
    }

    /// The template with the lock's static layout, background and the selected user's avatar.
    fn build(
        &mut self,
        state: &Greeter,
        width: u32,
        height: u32,
        avatar: Option<PathBuf>,
    ) -> Result<RuntimeDocument, String> {
        if !self
            .background
            .as_ref()
            .is_some_and(|(w, h, _)| (*w, *h) == (width, height))
        {
            let image = document::background_image(&state.settings, width, height);
            self.background = Some((width, height, SharedBackground::from(image)));
        }
        let Some((_, _, background)) = self.background.as_ref() else {
            return Err("greeter background missing".to_string());
        };
        let mut settings = state.settings.clone();
        settings.avatar_image = avatar;
        let mut runtime = self.template.clone();
        {
            let mut access = UiDocumentView::from_runtime(&mut runtime, None);
            document::apply_document(&mut access, &settings, width, height, background)?;
        }
        Ok(runtime)
    }
}

/// Maps a window key to a greeter key. Function keys have no greeter meaning.
fn greeter_key(key: Key) -> Option<GreeterKey> {
    Some(match key {
        Key::Char(c) => GreeterKey::Char(c),
        Key::Backspace => GreeterKey::Backspace,
        Key::Enter => GreeterKey::Enter,
        Key::Escape => GreeterKey::Escape,
        Key::Left => GreeterKey::Left,
        Key::Right => GreeterKey::Right,
        Key::Up => GreeterKey::Up,
        Key::Down => GreeterKey::Down,
        Key::Function(_) => return None,
    })
}

/// Applies one key press. Enter runs the login; success closes the window, a refusal clears the
/// password so nothing typed is sent twice.
fn handle_window_key(shared: &RefCell<Greeter>, key: Key) -> KeyFlow {
    let Some(key) = greeter_key(key) else {
        return KeyFlow::Continue;
    };
    let mut guard = shared.borrow_mut();
    let state = &mut *guard;
    if matches!(key, GreeterKey::Char(_) | GreeterKey::Backspace) {
        // Editing the password clears the last refusal.
        state.status = Status::Idle;
    }
    if greeter_login::handle_key(key, &mut state.model, &mut state.password) == KeyOutcome::Nothing
    {
        return KeyFlow::Continue;
    }
    match greeter_login::log_in(&state.model, &state.password, &state.socket) {
        Ok(()) => {
            state.password.clear();
            state.logged_in = true;
            KeyFlow::Close
        }
        Err(error) => {
            state.password.clear();
            eprintln!("FlameGreet: login refused: {error}");
            state.status = match error {
                ipc::LoginError::Greetd {
                    error_type: ipc::ErrorType::AuthError,
                    ..
                } => Status::Failed,
                _ => Status::Unavailable,
            };
            KeyFlow::Continue
        }
    }
}

fn main() -> ExitCode {
    if std::env::args_os().nth(1).is_some() {
        eprintln!("FlameGreet: takes no arguments; greetd starts it with GREETD_SOCK set");
        return ExitCode::from(2);
    }
    let Some(socket) = ipc::socket_path_from_env() else {
        eprintln!("FlameGreet: GREETD_SOCK is not set; FlameGreet must be started by greetd");
        return ExitCode::FAILURE;
    };
    // Probe the socket so an unreachable greetd is reported here, not as a login error later.
    if let Err(error) = ipc::connect(&socket) {
        eprintln!(
            "FlameGreet: cannot reach greetd at {}: {error}",
            socket.display()
        );
        return ExitCode::FAILURE;
    }
    let template = match document::template() {
        Ok(template) => template.into_runtime_document(),
        Err(error) => {
            eprintln!("FlameGreet: lock template: {error}");
            return ExitCode::FAILURE;
        }
    };
    let shared = Rc::new(RefCell::new(Greeter {
        model: greeter::load_model(),
        password: PasswordBuffer::default(),
        socket,
        settings: greeter::lock_settings(&greeter::load_settings()),
        status: Status::Idle,
        logged_in: false,
    }));
    let mut painter = Painter {
        template,
        background: None,
        sized: None,
    };
    let paint_state = Rc::clone(&shared);
    let key_state = Rc::clone(&shared);
    let spec = WindowSpec {
        title: "FlameGreet".to_string(),
        app_id: "flamegreet".to_string(),
        width: WINDOW_HINT.0,
        height: WINDOW_HINT.1,
    };
    let options = WindowOptions {
        fullscreen: true,
        on_key: Some(Box::new(move |key: Key| handle_window_key(&key_state, key))),
    };
    let result = run_window_with(
        spec,
        Box::new(move |width: u32, height: u32, scale: f32| {
            painter.paint(&paint_state.borrow(), width, height, scale)
        }),
        options,
    );
    let mut state = shared.borrow_mut();
    state.password.clear();
    match result {
        Ok(()) if state.logged_in => ExitCode::SUCCESS,
        Ok(()) => {
            eprintln!("FlameGreet: window closed before a login");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("FlameGreet: {error}");
            ExitCode::FAILURE
        }
    }
}
