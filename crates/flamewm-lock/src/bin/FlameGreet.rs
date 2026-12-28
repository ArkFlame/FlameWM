//! FlameGreet, the login screen. greetd starts it with no arguments and `GREETD_SOCK` in the
//! environment. It exits 0 only after greetd accepts the session start; any other exit is a failure
//! and greetd restarts it under its cap.
//!
//! The presenter owns one fullscreen window per output, the keyboard and the password buffer. It
//! paints the lock document (the lock screen's look) with the user and session selectors filled in,
//! at each output's own size and scale, and turns each key press into a `greeter_login` call. A left
//! click on a selector glyph cycles the user or session the same way its key does. The password never
//! leaves `PasswordBuffer`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Instant;

use flamewm_api::session::SessionCapabilities;
use flamewm_dm_ipc as ipc;
use flamewm_lock::document::{self, Hit, SharedBackground};
use flamewm_lock::greeter::{self, GreeterAction, GreeterModel};
use flamewm_lock::greeter_login::{self, GreeterKey, KeyOutcome};
use flamewm_lock::layout::{self, LockLayout, RefRect};
use flamewm_lock::native_time::local_now;
use flamewm_lock::osk::{Action, Effect, Osk, Repeat};
use flamewm_lock::power::{POWER_ORDER, PowerUi};
use flamewm_lock::present::{Frame, paint_document};
use flamewm_lock::secret::PasswordBuffer;
use flamewm_lock::settings::LockSettings;
use flamewm_lock::state::Status;
use flamewm_lock::view::LockView;
use flamewm_render_core::RuntimeDocument;
use flamewm_ui_document::{UiDocumentAccess, UiDocumentView};
use flamewm_ui_wayland::{
    Key, KeyFlow, OutputId, OutputWindowOptions, PointerPoint, Tick, WindowSpec, run_per_output,
};

/// Size requested before the compositor makes each window fullscreen on its output.
const WINDOW_HINT: (u32, u32) = (1280, 720);

/// Everything the key, click and paint callbacks share. All run on the window's one thread, so a
/// `RefCell` is enough: the key and click callbacks borrow it mutably, the paint callback only reads.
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
    /// The on-screen keyboard: hidden until its button is pressed.
    keyboard: Osk,
    /// The held on-screen Backspace, which repeats until its release.
    repeat: Repeat,
}

/// Most cached entries kept per map. Each output size adds one background and one document per
/// avatar, so a few outputs with a few users fit; past the cap the map starts again.
const CACHE_LIMIT: usize = 8;

/// Paint-side cache, shared by every output. The blurred background is built once per output size.
/// The applied document is built once per size and selected user (the avatar); a repaint clones it
/// and applies only the view. Each output has its own size, so each size has its own entry.
struct Painter {
    /// The compiled lock template, decoded once.
    template: RuntimeDocument,
    /// Key: width, height.
    backgrounds: HashMap<(u32, u32), SharedBackground>,
    /// Key: width, height, avatar. A new key builds the document.
    documents: HashMap<(u32, u32, Option<PathBuf>), RuntimeDocument>,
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
        if !self.documents.contains_key(&key) {
            let document = self.build(state, width, height, avatar)?;
            if self.documents.len() >= CACHE_LIMIT {
                self.documents.clear();
            }
            self.documents.insert(key.clone(), document);
        }
        let Some(sized) = self.documents.get(&key) else {
            return Err("greeter document missing for this size".to_string());
        };
        let mut runtime = sized.clone();
        {
            let mut access = UiDocumentView::from_runtime(&mut runtime, None);
            let mut view = LockView::project(
                &state.settings,
                local_now(),
                "",
                &state.password,
                state.status,
                false,
            );
            view.keyboard = state.keyboard;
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
            document::apply_keyboard(&mut access, width, height, &view)?;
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
        if !self.backgrounds.contains_key(&(width, height)) {
            let image = document::background_image(&state.settings, width, height);
            if self.backgrounds.len() >= CACHE_LIMIT {
                self.backgrounds.clear();
            }
            self.backgrounds
                .insert((width, height), SharedBackground::from(image));
        }
        let Some(background) = self.backgrounds.get(&(width, height)) else {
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

/// Maps a window key to a greeter key. Function and navigation keys beyond the arrows have no
/// greeter meaning.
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
        Key::Function(_)
        | Key::Tab
        | Key::Delete
        | Key::Home
        | Key::End
        | Key::PageUp
        | Key::PageDown => return None,
    })
}

/// Whether the pointer is over `rect`, a reference box, on this output.
fn over(point: PointerPoint, rect: RefRect) -> bool {
    let rect = LockLayout::for_output(point.width, point.height)
        .fit
        .map_rect(rect);
    point.x >= rect.x && point.x < rect.x + rect.w && point.y >= rect.y && point.y < rect.y + rect.h
}

/// The selector glyph under a pointer press or hover, if any. The boxes are the ones the document
/// paints the glyphs in: the layout for this output's physical size, mapped through its fit.
fn selector_action_at(point: PointerPoint) -> Option<GreeterAction> {
    [
        (layout::USER_PREV, GreeterAction::CycleUser(-1)),
        (layout::USER_NEXT, GreeterAction::CycleUser(1)),
        (layout::SESSION_PREV, GreeterAction::CycleSession(-1)),
        (layout::SESSION_NEXT, GreeterAction::CycleSession(1)),
    ]
    .into_iter()
    .find(|(rect, _)| over(point, *rect))
    .map(|(_, action)| action)
}

/// Applies one left-button press or touch-down. The keyboard button toggles the on-screen keyboard,
/// its keys type like the physical keys, and Submit logs in. A press on a selector glyph acts like
/// its key: cycling the user clears the password, as Up and Down do.
fn handle_click(shared: &RefCell<Greeter>, point: PointerPoint) -> KeyFlow {
    let hit = {
        let state = shared.borrow();
        document::hit_test(&state.keyboard, point.width, point.height, point.x, point.y)
    };
    match hit {
        Some(Hit::Submit) => return handle_window_key(shared, Key::Enter),
        Some(Hit::KeyboardButton) => {
            shared.borrow_mut().keyboard.toggle();
            return KeyFlow::Continue;
        }
        Some(Hit::Key(action)) => return press_key(shared, action),
        None => {}
    }
    let Some(action) = selector_action_at(point) else {
        return KeyFlow::Continue;
    };
    let mut guard = shared.borrow_mut();
    let state = &mut *guard;
    if matches!(action, GreeterAction::CycleUser(_)) {
        state.password.clear();
    }
    state.model.apply(&action);
    KeyFlow::Continue
}

/// Applies one on-screen key press. The keyboard's own state decides what the key means; the
/// result goes through the same path as a physical key. A Backspace starts its repeat.
fn press_key(shared: &RefCell<Greeter>, action: Action) -> KeyFlow {
    let effect = {
        let mut guard = shared.borrow_mut();
        let state = &mut *guard;
        if Repeat::repeats(action) {
            state.repeat.start(Instant::now());
        }
        state.keyboard.press(action)
    };
    let key = match effect {
        Effect::None => return KeyFlow::Continue,
        Effect::Char(c) => Key::Char(c),
        Effect::Backspace => Key::Backspace,
        Effect::Enter => Key::Enter,
    };
    handle_window_key(shared, key)
}

/// Called once per loop turn: applies the Backspace presses the held key has earned since the last
/// turn, and reports when the next one is due.
fn tick(shared: &RefCell<Greeter>, now: Instant) -> Tick {
    let presses = shared.borrow_mut().repeat.due(now);
    for _ in 0..presses {
        handle_window_key(shared, Key::Backspace);
    }
    Tick {
        next: shared.borrow().repeat.next_at(),
        changed: presses > 0,
    }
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
        keyboard: Osk::new(),
        repeat: Repeat::default(),
    }));
    let mut painter = Painter {
        template,
        backgrounds: HashMap::new(),
        documents: HashMap::new(),
    };
    let paint_state = Rc::clone(&shared);
    let key_state = Rc::clone(&shared);
    let click_state = Rc::clone(&shared);
    let release_state = Rc::clone(&shared);
    let timer_state = Rc::clone(&shared);
    let hit_state = Rc::clone(&shared);
    let spec = WindowSpec {
        title: "FlameGreet".to_string(),
        app_id: "flamegreet".to_string(),
        width: WINDOW_HINT.0,
        height: WINDOW_HINT.1,
    };
    let options = OutputWindowOptions {
        fullscreen: true,
        on_key: Some(Box::new(move |key: Key| handle_window_key(&key_state, key))),
        on_click: Some(Box::new(move |point: PointerPoint| {
            handle_click(&click_state, point)
        })),
        on_release: Some(Box::new(move || release_state.borrow_mut().repeat.stop())),
        on_scroll: None,
        on_timer: Some(Box::new(move |now: Instant| tick(&timer_state, now))),
        is_clickable: Some(Box::new(move |point: PointerPoint| {
            let state = hit_state.borrow();
            document::hit_test(&state.keyboard, point.width, point.height, point.x, point.y)
                .is_some()
                || selector_action_at(point).is_some()
        })),
    };
    let result = run_per_output(
        spec,
        Box::new(
            move |_output: OutputId, width: u32, height: u32, scale: f32| {
                painter.paint(&paint_state.borrow(), width, height, scale)
            },
        ),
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
