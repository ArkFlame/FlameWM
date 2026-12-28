//! FlameGreet, the login screen. greetd starts it with no arguments and `GREETD_SOCK` in the
//! environment. It exits 0 only after greetd accepts the session start. Any other exit is a failure:
//! greetd prints "greeter exited without creating a session" and its main returns, so the daemon
//! ends. greetd.service has `Restart=always` with a start limit, so systemd restarts greetd.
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
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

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
use flamewm_lock::state::{AUTH_STILL_CHECKING, Status};
use flamewm_lock::view::LockView;
use flamewm_render_core::RuntimeDocument;
use flamewm_ui_document::{UiDocumentAccess, UiDocumentView};
use flamewm_ui_wayland::{
    Key, KeyFlow, OutputId, OutputWindowOptions, PointerPoint, Tick, WindowSpec, run_per_output,
};

/// Size requested before the compositor makes each window fullscreen on its output.
const WINDOW_HINT: (u32, u32) = (1280, 720);

/// Longest a greetd login may run before the screen stops waiting for it and accepts input again.
const LOGIN_DEADLINE: Duration = Duration::from_secs(30);
/// How often the timer checks a login that is running on its worker thread.
const LOGIN_POLL: Duration = Duration::from_millis(50);

/// A login running on its worker thread. Its verdict arrives on `result`. `abandoned` means the
/// screen has stopped waiting for it; the worker still runs until greetd answers.
struct PendingLogin {
    result: Receiver<Result<(), ipc::LoginError>>,
    started: Instant,
    abandoned: bool,
}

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
    /// The login in flight, if any. While it runs and is not abandoned, input waits for its verdict.
    login: Option<PendingLogin>,
    /// Enter was pressed while an abandoned login still runs. The submit starts once its verdict
    /// arrives, so the press is not lost; Escape cancels it.
    submit_queued: bool,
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
    if login_waiting(state) {
        return KeyFlow::Continue;
    }
    if matches!(action, GreeterAction::CycleUser(_)) {
        state.password.clear();
        state.submit_queued = false;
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
    let mut guard = shared.borrow_mut();
    let state = &mut *guard;
    let (login_next, login_changed) = advance_login(state, now);
    Tick {
        next: [state.repeat.next_at(), login_next]
            .into_iter()
            .flatten()
            .min(),
        changed: presses > 0 || login_changed,
    }
}

/// A login is running and the screen is still waiting for it: input must not reach the form.
fn login_waiting(state: &Greeter) -> bool {
    state
        .login
        .as_ref()
        .is_some_and(|pending| !pending.abandoned)
}

/// Stops waiting for the login in flight. Its worker keeps running, and no new login starts until
/// its verdict arrives, because greetd holds one session under configuration at a time.
fn abandon_login(state: &mut Greeter) {
    if let Some(pending) = state.login.as_mut() {
        pending.abandoned = true;
    }
}

/// Retries the session release on a fresh connection when a login worker ends with a protocol
/// failure, where the stream's own `cancel_session` may not have reached greetd, and on a panic that
/// unwinds through the worker. Every other failure was already cancelled on the login's stream.
/// Release builds use `panic = "abort"`, where no unwinding runs, so there startup's
/// `ipc::release` is what clears a crashed login.
struct ReleaseOnDrop {
    socket: PathBuf,
    armed: bool,
}

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        if self.armed {
            // Errors are ignored: an unreachable greetd holds nothing this greeter can clear.
            let _ = ipc::release(&self.socket);
        }
    }
}

/// Starts the greetd login on its own thread, so a stalled greetd cannot freeze the window. The
/// worker owns a copy of the model and the typed password; the password is wiped when the worker
/// drops it, whether the login succeeds, is refused, or the thread never starts. A login that fails
/// with a protocol error is released from greetd before its verdict is sent, so the next attempt
/// finds greetd clean.
fn start_login(state: &mut Greeter) {
    let model = state.model.clone();
    let password = std::mem::take(&mut state.password);
    let socket = state.socket.clone();
    let (sender, result) = mpsc::channel();
    let spawned = thread::Builder::new()
        .name("flamegreet-login".to_string())
        .spawn(move || {
            let verdict = {
                let mut release = ReleaseOnDrop {
                    socket,
                    armed: true,
                };
                let verdict = greeter_login::log_in(&model, &password, &release.socket);
                // `login` already sent cancel_session on its stream after every refusal, so another
                // cancel would repeat it. Only a broken or stalled stream may have left greetd's
                // session configured; that case retries on a fresh connection.
                release.armed = matches!(verdict, Err(ipc::LoginError::Protocol(_)));
                verdict
            };
            drop(password);
            // The receiver is gone only if the greeter itself is exiting; nothing is left to tell.
            let _ = sender.send(verdict);
        });
    match spawned {
        Ok(_) => {
            state.status = Status::Authenticating;
            state.login = Some(PendingLogin {
                result,
                started: Instant::now(),
                abandoned: false,
            });
        }
        Err(error) => {
            eprintln!("FlameGreet: cannot start the login thread: {error}");
            state.status = Status::Unavailable;
        }
    }
}

/// Settles the login in flight. A verdict is applied at once: success ends the greeter, a refusal
/// sets the status line and reopens the form. A login that runs past [`AUTH_STILL_CHECKING`] shows
/// "Still checking" so Escape can stop waiting for it; one past [`LOGIN_DEADLINE`] is abandoned.
/// Returns when the timer must call again and whether the screen changed.
fn advance_login(state: &mut Greeter, now: Instant) -> (Option<Instant>, bool) {
    // Copy the fields out first, so no borrow of `state.login` is alive while the arms below mutate it.
    let (started, abandoned, verdict) = match state.login.as_ref() {
        Some(pending) => (
            pending.started,
            pending.abandoned,
            pending.result.try_recv(),
        ),
        None => return (None, false),
    };
    match verdict {
        Ok(Ok(())) => {
            // greetd accepted the session start, so this greeter is done. That holds for a late success
            // from an abandoned attempt too: greetd has already scheduled the session, and its alarm
            // kills a greeter that stays up. A timer cannot close the window, so the process exits here
            // with the status a closed window would give.
            state.logged_in = true;
            std::process::exit(0);
        }
        Ok(Err(error)) => {
            state.login = None;
            eprintln!("FlameGreet: login refused: {error}");
            let wrong_password = matches!(
                error,
                ipc::LoginError::Greetd {
                    error_type: ipc::ErrorType::AuthError,
                    ..
                }
            );
            // A late wrong password from an abandoned attempt is dropped, as Escape promises: no
            // failure is shown. Other refusals still tell the user something is wrong.
            state.status = match (wrong_password, abandoned) {
                (true, true) => Status::Idle,
                (true, false) => Status::Failed,
                (false, _) => Status::Unavailable,
            };
            return start_queued_submit(state, now);
        }
        Err(TryRecvError::Disconnected) => {
            state.login = None;
            eprintln!("FlameGreet: the login thread ended without a verdict");
            state.status = Status::Unavailable;
            return start_queued_submit(state, now);
        }
        Err(TryRecvError::Empty) => {}
    }
    if abandoned {
        return (Some(now + LOGIN_POLL), false);
    }
    let elapsed = now.saturating_duration_since(started);
    if elapsed >= LOGIN_DEADLINE {
        abandon_login(state);
        eprintln!("FlameGreet: greetd did not answer within the login deadline");
        state.status = Status::Unavailable;
        return (Some(now + LOGIN_POLL), true);
    }
    let checking = elapsed >= AUTH_STILL_CHECKING;
    let changed = checking && state.status != Status::StillChecking;
    if checking {
        state.status = Status::StillChecking;
    }
    (Some(now + LOGIN_POLL), changed)
}

/// Starts the submit that Enter queued during an abandoned login, now that its verdict has arrived.
/// Returns what [`advance_login`] returns: a timer call is needed only when a login started.
fn start_queued_submit(state: &mut Greeter, now: Instant) -> (Option<Instant>, bool) {
    if !std::mem::take(&mut state.submit_queued) {
        return (None, true);
    }
    start_login(state);
    (Some(now + LOGIN_POLL), true)
}

/// Applies one key press. Enter starts the login on its worker; the verdict is applied by the timer.
/// A refusal clears the password so nothing typed is sent twice.
fn handle_window_key(shared: &RefCell<Greeter>, key: Key) -> KeyFlow {
    let Some(key) = greeter_key(key) else {
        return KeyFlow::Continue;
    };
    let mut guard = shared.borrow_mut();
    let state = &mut *guard;
    let login_abandoned = state.login.as_ref().map(|pending| pending.abandoned);
    if login_abandoned == Some(false) {
        // Input waits for the login. Escape stops waiting once it is "Still checking".
        if key == GreeterKey::Escape && state.status == Status::StillChecking {
            abandon_login(state);
            state.status = Status::Idle;
        }
        return KeyFlow::Continue;
    }
    if login_abandoned == Some(true) {
        // The abandoned login still holds greetd's configuring session, so a new login cannot start
        // yet. Enter is kept and starts once that verdict arrives; Escape drops the kept submit.
        if key == GreeterKey::Enter {
            state.submit_queued = true;
            state.status = Status::StillChecking;
            return KeyFlow::Continue;
        }
        if key == GreeterKey::Escape {
            state.submit_queued = false;
            state.status = Status::Idle;
        }
    }
    if matches!(key, GreeterKey::Up | GreeterKey::Down) {
        // Changing the user drops a submit queued for the previous one.
        state.submit_queued = false;
    }
    if matches!(key, GreeterKey::Char(_) | GreeterKey::Backspace) {
        // Editing the password clears the last refusal.
        state.status = Status::Idle;
    }
    if greeter_login::handle_key(key, &mut state.model, &mut state.password) == KeyOutcome::Nothing
    {
        return KeyFlow::Continue;
    }
    start_login(state);
    KeyFlow::Continue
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
    // A greeter that died mid-login leaves greetd's session under configuration. Nothing is
    // configuring when a greeter starts, so clearing it here is always safe.
    let _ = ipc::release(&socket);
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
        login: None,
        submit_queued: false,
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
            let keyboard_hit =
                document::hit_test(&state.keyboard, point.width, point.height, point.x, point.y);
            keyboard_hit.is_some() || selector_action_at(point).is_some()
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
