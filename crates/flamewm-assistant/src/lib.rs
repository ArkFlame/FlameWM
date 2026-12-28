//! Native `FlameWM` assistant: one chat window over ARK AI.
//!
//! The window owns presentation, paging, voice and worker threads. Chat requests go through the
//! ARK AI client in `flamewm-assistant-core`. Blocking work runs on short-lived threads that report
//! back over a channel plus a wake pipe that the window's event loop reads.

mod chat_header;
mod host;
mod instance;
mod model;
pub mod osd;
pub mod osd_host;
mod popover;
mod render;
pub mod voice_background;
mod voice_setup;
mod voice_setup_ui;

use host::{
    Bus, Msg, Unsaved, api_key_setting, drain, fallback_models, flag, nonblocking_pair, state_dir,
    turn_job, window_backdrop,
};
use voice_setup::{apply_defaults, default_voice_dir, ready_model};

use osd::{Osd, OsdEvent, OsdInput, OsdState};
use osd_host::OsdProcess;

use std::cell::RefCell;
use std::env;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread;
use std::time::Duration;

use flamewm_api::Rect;
use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_assistant_core::{
    AssistantError, CancelToken, ChatStore, CommandSpeech, CommandTranscriber, FALLBACK_MODELS,
    HISTORY_TURNS, Message, MsgState, OpenAiClient, Provider, Recording, Role, Selection,
    SessionState, Speech, SpeechConfig, Stopper, SystemRunner, Transcriber, Turn,
    default_config_path, endpoint, expand, human_error, key_or_default, now_ms, proxy_models,
    resolve, start_recording,
};
use flamewm_control_dbus::initial_settings;
use flamewm_ui_core::surface::surface_fill;
use flamewm_ui_x11::{
    RawPress, RawPressWatch, UiActionEvent, UiActionPhase, UiColor, UiControllerEvent,
    UiDocumentAccess, UiKeyEvent, UiKeyPhase, UiWakeDrain, UiWindowConfig, UiWindowRole,
    X11WindowIdentity, decode_document, run_with_controller_events_role_two_readable_and_presses,
};

use model::{History, KeyCmd, MenuRow, SLOTS};

/// Locks the chat store. A poisoned lock still yields the store, so one panicking holder does not
/// take the chat history down with it.
fn lock_store(store: &Mutex<ChatStore>) -> MutexGuard<'_, ChatStore> {
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Appends one message and makes it durable. A refused append can leave the store needing a reopen
/// (the core contract), so a refusal reopens it from `dir`. If the reopen fails too, the append
/// error is still the one returned.
fn append_message(
    store: &Mutex<ChatStore>,
    dir: &Path,
    role: Role,
    text: &str,
    state: MsgState,
) -> Result<u64, AssistantError> {
    let mut store = lock_store(store);
    let appended = store.append(role, text, None, None, state);
    if appended.is_err()
        && let Ok(fresh) = ChatStore::open(dir)
    {
        *store = fresh;
    }
    appended
}

/// Writes model choices on one thread, in the order they were made. A burst of choices saves only
/// the last one. A refused save becomes a notice.
/// The saver ends once every sender is dropped and its queue is written, so the join in `close`
/// waits for the queued choices.
fn spawn_session_saver(
    store: Arc<Mutex<ChatStore>>,
    bus: Bus,
) -> (Sender<SessionState>, thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel::<SessionState>();
    let handle = thread::spawn(move || {
        while let Ok(mut state) = rx.recv() {
            while let Ok(newer) = rx.try_recv() {
                state = newer;
            }
            let saved = lock_store(&store).set_session(state);
            if let Err(error) = saved {
                bus.send(Msg::Notice(format!("Could not save the model: {error}")));
            }
        }
    });
    (tx, handle)
}

/// The saves still in flight when the window closes. They are waited for by [`Finish::run`],
/// after the window is gone and before the instance claim is released, so a new instance never
/// opens the store while these still write to it.
struct Finish {
    store: Arc<Mutex<ChatStore>>,
    state_dir: PathBuf,
    writer: Option<thread::JoinHandle<Option<Unsaved>>>,
    saver: Option<thread::JoinHandle<()>>,
    /// Taken so that dropping it ends the saver once its queue is written.
    session_saver: Option<Sender<SessionState>>,
    unsaved: Option<Unsaved>,
}

impl Finish {
    /// Waits for the saves in flight, then makes one last attempt at a refused reply. A reply the
    /// writer refused comes back from it and takes the place of any other.
    fn run(mut self) {
        if let Some(writer) = self.writer.take()
            && let Ok(Some(kept)) = writer.join()
        {
            self.unsaved = Some(kept);
        }
        // Dropping the last sender ends the saver after it writes the choices still queued.
        self.session_saver = None;
        if let Some(saver) = self.saver.take() {
            let _ = saver.join();
        }
        if let Some(unsaved) = self.unsaved.take() {
            save_refused_reply(&self.store, &self.state_dir, unsaved);
        }
    }
}

/// One more attempt to save a refused reply before the process exits. The window is gone by
/// then, so the fsync holds up nothing on screen. A second refusal goes to stderr, because the
/// notice is no longer shown.
fn save_refused_reply(store: &Mutex<ChatStore>, dir: &Path, unsaved: Unsaved) {
    if let Err(error) = append_message(store, dir, unsaved.role, &unsaved.text, unsaved.state) {
        eprintln!("flamewm-assistant: could not save the reply: {error}");
    }
}

/// The pager used while the store lock is busy: it loads nothing, so a scroll moves only within the
/// messages already on screen or in memory.
struct NoLoad;

impl model::Pager for NoLoad {
    fn page(&mut self, _before: Option<u64>, _limit: usize) -> Result<Vec<Message>, String> {
        Ok(Vec::new())
    }
}

/// Rows in the model picker; longer lists page with prev and next.
const MODEL_ROWS: usize = 8;
const UI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-assistant.rwr"));
const WIDTH: u32 = 460;
const HEIGHT: u32 = 780;
/// Text lines a wheel notch moves the chat by.
const WHEEL_LINES: isize = 3;
/// Working-animation step. The label changes once per step, so this is also the repaint rate.
const TICK_INTERVAL: Duration = Duration::from_secs(1);
/// Settings `accent` default; keep equal to `DEFAULT_ACCENT` in `flamewm-platform/src/settings.rs`.
const ACCENT_RGB: u32 = flamewm_api::settings::DEFAULT_ACCENT_RGB;
const KEY_TINT: u32 = 0x00ff_ffff;

struct Assistant {
    /// `$XDG_STATE_HOME/flamewm/assistant`: chat history, saved settings and the speech scratch dir.
    state_dir: PathBuf,
    bus: Bus,
    theme: SettingsSnapshot,
    /// Key sent as the bearer token: the saved `assistant.apiKey`, or the public default.
    api_key: String,
    speech_in: bool,
    speech_out: bool,
    /// ARK AI model ids: the built-in list. Fetched never at open; the server list is not requested.
    models: Vec<String>,
    /// Model ids of the running Hermes proxy, from a probe at open and at each menu open; `None`
    /// when it is not running.
    proxy: Option<Vec<String>>,
    /// Set while a proxy probe thread runs, so menu opens do not stack probes.
    proxy_probe: Arc<std::sync::atomic::AtomicBool>,
    /// Provider and model the next turn uses.
    selection: Selection,
    model_menu: bool,
    model_page: usize,
    /// Typed filter for the model picker; the keyboard edits it while the menu is open.
    model_query: String,
    /// Shared with the send's writer thread and the model saver. The window thread saves the reply
    /// and clears the chat itself; a scroll only try-locks it (see `scroll_lines`).
    store: Arc<Mutex<ChatStore>>,
    /// Hands model choices to the saver thread, which writes them in order off the window thread.
    /// Taken on close, which ends the saver once its queue is written.
    session_saver: Option<Sender<SessionState>>,
    saver: Option<thread::JoinHandle<()>>,
    /// The writer thread of the send in flight. On close it is joined, and a reply it refused comes
    /// back from it so the final save can retry it.
    writer: Option<thread::JoinHandle<Option<Unsaved>>>,
    /// A reply the store refused. The next send retries it before its own message; it is cleared
    /// once a save succeeds, the chat is cleared, or the window closes after one last try.
    unsaved: Option<Unsaved>,
    history: History,
    input: String,
    working: bool,
    /// Working-animation step; counts up while a turn runs.
    phase: u32,
    /// Generation of the live working ticker. Starting a turn or ending one bumps it; a ticker
    /// thread exits as soon as the shared value no longer equals the generation it was started with.
    ticker_gen: Arc<std::sync::atomic::AtomicU64>,
    cancel: CancelToken,
    notice: String,
    tts_on: bool,
    /// Parsed `assistant-speech.conf`, or the reason it could not be read.
    speech_cfg: Result<SpeechConfig, String>,
    /// Open microphone capture while the user is recording.
    recording: Option<Recording>,
    /// True while the voice setup runs.
    downloading: bool,
    /// Text waiting for the TTS model to finish downloading.
    pending_speech: Option<String>,
    /// Voice OSD state, and the child process that draws it.
    osd: Osd,
    osd_process: OsdProcess,
    /// A voice transcript is waiting to be sent; the next submitted turn is a voice turn.
    voice_turn: bool,
    speaking: bool,
    speech_stop: Option<Stopper>,
    /// Cancel handle of the transcription in flight. Stop, close and clear take it, and a transcript
    /// that arrives without it is dropped.
    transcribe_cancel: Option<CancelToken>,
    /// The header's clear-chat confirmation row is showing.
    clear_confirm: bool,
    /// The window is fully covered. The working ticker stops and repaints wait for the uncover event.
    obscured: bool,
    /// `xdg-open` children started by the Powered link. Exited ones are reaped on the next click.
    opened_links: Vec<std::process::Child>,
}

impl model::Pager for ChatStore {
    fn page(&mut self, before: Option<u64>, limit: usize) -> Result<Vec<Message>, String> {
        self.load_page(before, limit)
            .map_err(|error| error.to_string())
    }
}

impl Assistant {
    fn new(
        state_dir: PathBuf,
        bus: Bus,
        theme: SettingsSnapshot,
        mut store: ChatStore,
    ) -> Result<Self, String> {
        let api_key = api_key_setting(&theme);
        let speech_in = flag(&theme, "assistant.speechToText");
        let speech_out = flag(&theme, "assistant.textToSpeech");
        let total = store.len() as u64;
        let history = History::open(&mut store, total)?;
        let selection = {
            let session = store.session();
            Selection::from_state(session.provider.as_deref(), session.model.as_deref())
        };
        let speech_cfg = match default_config_path() {
            Some(path) => SpeechConfig::load(&path).map_err(|error| error.to_string()),
            None => Ok(SpeechConfig::default()),
        };
        let store = Arc::new(Mutex::new(store));
        let (session_saver, saver) = spawn_session_saver(Arc::clone(&store), bus.clone());
        Ok(Self {
            state_dir,
            bus,
            theme,
            api_key,
            speech_in,
            speech_out,
            models: fallback_models(),
            proxy: None,
            proxy_probe: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            selection,
            model_menu: false,
            model_page: 0,
            model_query: String::new(),
            store,
            session_saver: Some(session_saver),
            saver: Some(saver),
            writer: None,
            unsaved: None,
            history,
            input: String::new(),
            working: false,
            phase: 0,
            ticker_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            cancel: CancelToken::new(),
            notice: String::new(),
            tts_on: false,
            speech_cfg,
            recording: None,
            downloading: false,
            pending_speech: None,
            osd: Osd::new(),
            osd_process: OsdProcess::default(),
            voice_turn: false,
            speaking: false,
            speech_stop: None,
            transcribe_cancel: None,
            clear_confirm: false,
            obscured: false,
            opened_links: Vec::new(),
        })
    }

    fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Tick => self.phase = self.phase.wrapping_add(1),
            Msg::Proxy(models) => {
                let changed = models != self.proxy;
                self.proxy = models;
                // A list that lands while the menu is open can add the selected row to a page
                // the menu has not shown yet, so the page follows the selection again.
                if changed && self.model_menu {
                    self.show_selection_page();
                }
            }
            Msg::Notice(text) => self.notice = text,
            Msg::Delta(text) => self.history.append_pending(&text),
            Msg::ResetPending => self.history.set_pending(Some(String::new())),
            Msg::Stored(text, appended) => self.user_stored(text, appended),
            Msg::Retried(unsaved, appended) => self.reply_retried(unsaved, appended),
            Msg::TurnDone(result, label) => self.finish_turn(result, label),
            Msg::VoiceProgress(percent, label) => {
                self.notice = voice_setup_ui::progress_notice(percent, &label);
            }
            Msg::VoiceSetup(result) => self.fetched(result),
            Msg::Captured(samples) => self.captured(samples),
            Msg::Heard(result) => self.heard(result),
            Msg::OsdClick => {
                if self.osd.input(OsdInput::Click) == Some(OsdEvent::StopSpeaking) {
                    self.stop_speech();
                }
            }
            Msg::Spoke(result) => {
                self.speaking = false;
                self.set_osd(OsdState::Hidden);
                self.speech_stop = None;
                if let Err(error) = result
                    && error != AssistantError::Cancelled
                {
                    self.notice = error.to_string();
                }
            }
        }
    }

    fn submit(&mut self) {
        if self.working {
            return;
        }
        let text = self.input.trim().to_owned();
        if text.is_empty() {
            return;
        }
        // The window is busy from here until the turn ends or the save fails, so a second send
        // or a clear waits. The fsync runs on a worker; `user_stored` starts the turn when it ends.
        self.working = true;
        self.phase = 0;
        self.cancel = CancelToken::new();
        self.notice.clear();
        let store = Arc::clone(&self.store);
        let dir = self.state_dir.clone();
        // The writer owns a refused reply from here on. Its retry result comes back as `Retried`,
        // and a reply refused again is returned by the thread, so close can still save it.
        let unsaved = self.unsaved.take();
        let bus = self.bus.clone();
        self.writer = Some(thread::spawn(move || {
            // A refused reply is saved first, so the transcript keeps its order. If it is refused
            // again, the user's message is not written and the send ends.
            if let Some(unsaved) = unsaved {
                let appended =
                    append_message(&store, &dir, unsaved.role, &unsaved.text, unsaved.state);
                let saved = appended.is_ok();
                bus.send(Msg::Retried(unsaved.clone(), appended));
                if !saved {
                    return Some(unsaved);
                }
            }
            let appended = append_message(&store, &dir, Role::User, &text, MsgState::Complete);
            bus.send(Msg::Stored(text, appended));
            None
        }));
    }

    /// The writer retried a refused reply. Saved, it joins the chat and the send goes on. Refused
    /// again, it stays kept, the save error stays in the notice, and the send ends with the typed
    /// text still in the input.
    fn reply_retried(&mut self, unsaved: Unsaved, appended: Result<u64, AssistantError>) {
        match appended {
            Ok(seq) => {
                self.unsaved = None;
                self.history.set_pending(Some(String::new()));
                self.record(unsaved.role, &unsaved.text, unsaved.state, Ok(seq));
            }
            Err(error) => {
                self.record(unsaved.role, &unsaved.text, unsaved.state, Err(error));
                self.unsaved = Some(unsaved);
                self.working = false;
                self.stop_ticker();
            }
        }
    }

    /// The writer finished the user message. A refused save ends the send and keeps the text in
    /// the input for another try. A saved message starts the turn.
    fn user_stored(&mut self, text: String, appended: Result<u64, AssistantError>) {
        if !self.record(Role::User, &text, MsgState::Complete, appended) {
            self.working = false;
            self.stop_ticker();
            return;
        }
        // Clears only the text that was sent, so anything typed while the save ran stays.
        if self.input.trim() == text.as_str() {
            self.input.clear();
        }
        // The new message is already in the store, so it is the last turn sent.
        let turns = self.recent_turns(&text);
        self.start_ticker();
        if std::mem::take(&mut self.voice_turn) {
            self.set_osd(OsdState::Working);
        }
        self.history.set_pending(Some(String::new()));
        let selected = self.selection.clone();
        let key = self.api_key.clone();
        let bus = self.bus.clone();
        let cancel = self.cancel.clone();
        thread::spawn(move || turn_job(&bus, &selected, &key, &turns, &cancel));
    }

    /// The newest stored messages as chat turns, oldest first. The server keeps no session, so
    /// every request carries this window. It comes from the store, not the viewport: a scrolled-up
    /// window would drop the message just sent and cut the window short. If the store cannot be
    /// read, the request still carries the message just sent.
    fn recent_turns(&self, just_sent: &str) -> Vec<Turn> {
        match lock_store(&self.store).recent(HISTORY_TURNS) {
            Ok(messages) => chat_turns(&messages),
            Err(_) => vec![Turn {
                role: "user",
                content: just_sent.to_owned(),
            }],
        }
    }

    /// Sends a `Tick` every second while a turn runs, so the working text animates. Each start takes
    /// a new generation; an older ticker sees the change and exits, so only one ticker ever sends.
    fn start_ticker(&self) {
        use std::sync::atomic::Ordering;
        let generation = self.ticker_gen.fetch_add(1, Ordering::AcqRel) + 1;
        // A covered window wakes nothing: no ticker starts until the uncover event.
        if self.obscured {
            return;
        }
        let (bus, ticker_gen) = (self.bus.clone(), self.ticker_gen.clone());
        thread::spawn(move || {
            while ticker_gen.load(Ordering::Acquire) == generation {
                thread::sleep(TICK_INTERVAL);
                if ticker_gen.load(Ordering::Acquire) == generation {
                    bus.send(Msg::Tick);
                }
            }
        });
    }

    /// Retires the live ticker, if any, by moving the generation on.
    fn stop_ticker(&self) {
        self.ticker_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    /// Covering the window stops the working ticker, so a covered window has no timer. Uncovering
    /// restarts it while a turn still runs. The event handler paints right after this, which also
    /// shows any change that arrived while the window was covered.
    fn set_obscured(&mut self, obscured: bool) {
        if self.obscured == obscured {
            return;
        }
        self.obscured = obscured;
        if obscured {
            self.stop_ticker();
        } else if self.working {
            self.start_ticker();
        }
    }

    /// Keeps a reply the store refused: it shows as the streaming text, and the next send retries
    /// saving it before its own message.
    fn keep_unsaved(&mut self, role: Role, text: String, state: MsgState) {
        self.history.set_pending(Some(text.clone()));
        self.unsaved = Some(Unsaved { role, text, state });
    }

    fn finish_turn(&mut self, result: Result<String, AssistantError>, label: &str) {
        self.working = false;
        self.stop_ticker();
        let partial = self.history.take_pending().unwrap_or_default();
        // A refused save keeps the text in view as the streaming reply, and the save error stays
        // in the notice. Otherwise the reply would vanish with the failed write.
        match result {
            Ok(text) => {
                if self.save(Role::Assistant, &text, MsgState::Complete) {
                    if self.tts_on {
                        self.speak(text);
                    }
                } else {
                    self.keep_unsaved(Role::Assistant, text, MsgState::Complete);
                }
            }
            Err(AssistantError::Cancelled) => {
                let saved =
                    partial.is_empty() || self.save(Role::Assistant, &partial, MsgState::Cancelled);
                if saved {
                    self.notice = "Stopped.".into();
                } else {
                    self.keep_unsaved(Role::Assistant, partial, MsgState::Cancelled);
                }
            }
            Err(error) => {
                let shown = human_error(&error, label);
                let saved =
                    partial.is_empty() || self.save(Role::Assistant, &partial, MsgState::Partial);
                if saved {
                    self.notice = shown;
                } else {
                    self.keep_unsaved(Role::Assistant, partial, MsgState::Partial);
                }
            }
        }
        if !self.speaking {
            self.set_osd(OsdState::Hidden);
        }
    }

    /// Rows of the model picker: ARK AI first, then the proxy when it is running. Each group
    /// has a header row, and the filter applies to every group.
    pub(crate) fn menu_rows(&self) -> Vec<MenuRow> {
        let mut groups: Vec<(Provider, &[String])> = vec![(Provider::Ark, self.models.as_slice())];
        if let Some(ids) = &self.proxy {
            groups.push((Provider::HermesProxy, ids.as_slice()));
        }
        model::menu_rows(&groups, &self.model_query)
    }

    /// Adds `text` to the picker filter (or removes the last character) and starts at page 1.
    fn edit_model_query(&mut self, text: Option<&str>) {
        match text {
            Some(text) => self.model_query.push_str(text),
            None => {
                self.model_query.pop();
            }
        }
        self.model_page = 0;
    }

    fn toggle_model_menu(&mut self) {
        self.model_menu = !self.model_menu;
        self.model_query.clear();
        self.show_selection_page();
        if self.model_menu {
            // The probe runs off this thread; its reply reaches `on_msg` as `Msg::Proxy`.
            host::probe_proxy_in_background(&self.bus, &self.proxy_probe);
        }
    }

    /// Pages the menu to the row of the current selection, or the first page when it has none.
    fn show_selection_page(&mut self) {
        let current = self.selection.clone();
        let position = self.menu_rows().iter().position(|row| {
            matches!(row, MenuRow::Model { provider, id } if *provider == current.provider && *id == current.model)
        });
        self.model_page = position.map_or(0, |p| p / MODEL_ROWS);
    }

    /// Makes the model on row `slot` of the current page the one used from the next turn on, and
    /// saves it. Header rows do nothing.
    fn select_row(&mut self, slot: usize) {
        let rows = self.menu_rows();
        let Some(MenuRow::Model { provider, id }) = rows.get(self.model_page * MODEL_ROWS + slot)
        else {
            return;
        };
        self.selection = Selection {
            provider: *provider,
            model: id.clone(),
        };
        self.model_menu = false;
        self.save_selection();
    }

    /// Hands the current model choice to the saver thread, so the window never waits for its fsync.
    fn save_selection(&mut self) {
        let state = self.session_state();
        let sent = self
            .session_saver
            .as_ref()
            .is_some_and(|saver| saver.send(state).is_ok());
        if !sent {
            self.notice = "Could not save the model.".into();
        }
    }

    /// Slot of the first model row on the current page, for the Enter key.
    fn first_model_slot(&self) -> Option<usize> {
        let rows = self.menu_rows();
        let start = self.model_page * MODEL_ROWS;
        (0..MODEL_ROWS).find(|slot| matches!(rows.get(start + slot), Some(MenuRow::Model { .. })))
    }

    fn session_state(&self) -> SessionState {
        SessionState {
            provider: Some(self.selection.provider.id().to_owned()),
            model: Some(self.selection.model.clone()),
        }
    }

    /// Deletes the saved chat after the user confirmed it. The model choice is kept.
    fn clear_chat(&mut self) {
        self.clear_confirm = false;
        if self.working {
            self.notice = "Stop the reply before clearing the chat.".into();
            return;
        }
        let cleared = lock_store(&self.store).clear();
        // Clearing resets the saved model too, so the current choice is queued to the saver again.
        self.save_selection();
        match cleared {
            Ok(()) => {
                self.history.clear();
                self.unsaved = None;
                self.notice.clear();
                self.speech_stop = None;
                self.stop_transcription();
            }
            Err(error) => self.notice = format!("Could not clear the chat: {error}"),
        }
    }

    /// Stops the transcription in flight, if any. Its transcript is dropped when it arrives. The OSD
    /// hides unless a turn runs, since the turn owns the OSD until it ends. Returns whether one ran.
    fn stop_transcription(&mut self) -> bool {
        let Some(token) = self.transcribe_cancel.take() else {
            return false;
        };
        token.cancel();
        if !self.working {
            self.set_osd(OsdState::Hidden);
        }
        true
    }

    fn cancel(&mut self) {
        if self.speaking || self.pending_speech.is_some() {
            self.stop_speech();
            // A turn can run while speech plays; Stop must end that turn too.
            if !self.working {
                return;
            }
        }
        if self.osd.input(OsdInput::Escape) == Some(OsdEvent::CancelListening) {
            self.sync_osd();
        }
        if self.stop_transcription() {
            self.notice = "Transcription stopped.".into();
        }
        if let Some(recording) = self.recording.take() {
            // Stopping waits on the capture process, so the discard runs off the window thread.
            thread::spawn(move || {
                let _ = recording.finish();
            });
            self.notice = "Recording discarded.".into();
            return;
        }
        if self.working {
            self.cancel.cancel();
        }
    }

    /// The window is closing. Its only speech stop control is the OSD, which closes with it, so
    /// speech stops here; the running turn is cancelled and the working ticker retires.
    /// The saves still in flight are handed back as a [`Finish`] rather than waited for here, so
    /// the window's event loop does not wait on an fsync.
    fn close(&mut self) -> Finish {
        self.cancel.cancel();
        self.stop_ticker();
        self.stop_speech();
        self.stop_transcription();
        Finish {
            store: Arc::clone(&self.store),
            state_dir: self.state_dir.clone(),
            writer: self.writer.take(),
            saver: self.saver.take(),
            session_saver: self.session_saver.take(),
            unsaved: self.unsaved.take(),
        }
    }

    /// Mic press: start recording, or stop and transcribe. Downloads the STT model first if absent.
    fn toggle_mic(&mut self) {
        if !self.speech_in {
            self.notice = "Speech input is off. Enable it in Settings > ARK AI.".into();
            return;
        }
        if let Some(recording) = self.recording.take() {
            self.set_osd(OsdState::Hidden);
            // Stopping waits on the capture process; the samples come back as a message.
            let bus = self.bus.clone();
            thread::spawn(move || bus.send(Msg::Captured(recording.finish())));
            return;
        }
        if self.downloading {
            return;
        }
        let Some(cfg) = self.speech_config() else {
            return;
        };
        if self.installed_model().is_none() {
            self.setup_voice();
            return;
        }
        let argv = match expand(&cfg.record, &[]) {
            Ok(argv) => argv,
            Err(error) => {
                self.notice = error.to_string();
                return;
            }
        };
        match start_recording(&argv) {
            Ok(recording) => {
                self.recording = Some(recording);
                self.notice = "Listening... press the mic again to stop.".into();
                self.set_osd(OsdState::Listening);
            }
            Err(error) => self.notice = error.to_string(),
        }
    }

    fn transcribe(&mut self, samples: Vec<i16>) {
        let Some(cfg) = self.speech_config() else {
            return;
        };
        let Some(template) = cfg.transcribe.clone() else {
            self.notice = "Speech-to-text is not configured: set transcribe_command.".into();
            return;
        };
        let Some(model) = self.installed_model() else {
            self.notice = "Voice is not set up. Press the mic to set it up.".into();
            return;
        };
        let token = CancelToken::new();
        self.transcribe_cancel = Some(token.clone());
        self.notice = "Transcribing...".into();
        self.set_osd(OsdState::Working);
        let bus = self.bus.clone();
        thread::spawn(move || {
            let mut stt =
                CommandTranscriber::new(Box::new(SystemRunner), &template, model, token.clone());
            let result = stt.transcribe(&samples);
            // A transcript that lands after the user stopped this job is not delivered.
            if !token.is_cancelled() {
                bus.send(Msg::Heard(result));
            }
        });
    }

    /// Samples of a capture that has stopped: transcribed, or reported as silence.
    fn captured(&mut self, samples: Vec<i16>) {
        if samples.is_empty() {
            self.notice = "No audio was captured.".into();
        } else {
            self.transcribe(samples);
        }
    }

    fn heard(&mut self, result: Result<String, AssistantError>) {
        // Only the job in flight may deliver a transcript; a stopped one has already taken its handle.
        if self.transcribe_cancel.take().is_none() {
            return;
        }
        self.set_osd(OsdState::Hidden);
        match result {
            Ok(text) if text.trim().is_empty() => self.notice = "No speech was recognized.".into(),
            Ok(text) => {
                model::insert_text(&mut self.input, text.trim());
                self.notice.clear();
                self.voice_turn = true;
            }
            Err(AssistantError::Timeout) => {
                self.notice = "Speech-to-text timed out. Try again.".into();
            }
            Err(error) => self.notice = error.to_string(),
        }
    }

    /// Speaks a reply. Downloads the TTS model first when it is missing.
    fn speak(&mut self, text: String) {
        let Some(cfg) = self.speech_config() else {
            return;
        };
        let Some(synth) = cfg.synthesize.clone() else {
            self.notice = "Text-to-speech is not configured: set synthesize_command.".into();
            return;
        };
        let Some(model) = self.installed_model() else {
            self.pending_speech = Some(text);
            self.setup_voice();
            return;
        };
        self.stop_speech();
        let mut speech = CommandSpeech::new(
            Box::new(SystemRunner),
            &synth,
            &cfg.play,
            model,
            self.state_dir.join("speech"),
        );
        self.speaking = true;
        self.set_osd(OsdState::Speaking);
        self.speech_stop = Some(speech.stopper());
        let bus = self.bus.clone();
        thread::spawn(move || bus.send(Msg::Spoke(speech.speak(&text))));
    }

    fn stop_speech(&mut self) {
        if let Some(stopper) = self.speech_stop.take() {
            stopper.stop();
        }
        self.speaking = false;
        self.pending_speech = None;
        self.set_osd(OsdState::Hidden);
    }

    /// Moves the OSD state machine and syncs its child process.
    fn set_osd(&mut self, state: OsdState) {
        self.osd.show(state);
        self.sync_osd();
    }

    fn sync_osd(&mut self) {
        let bus = self.bus.clone();
        let motion = flamewm_api::motion::motion_scale(&self.theme);
        self.osd_process
            .sync(self.osd.state(), motion, move || bus.send(Msg::OsdClick));
    }

    fn fetched(&mut self, result: Result<PathBuf, AssistantError>) {
        self.downloading = false;
        match result {
            Ok(_) => {
                self.notice = "Voice ready. Press the mic to speak.".into();
                if let Some(text) = self.pending_speech.take() {
                    self.speak(text);
                }
            }
            Err(error) => {
                self.pending_speech = None;
                self.notice = error.to_string();
            }
        }
    }

    /// One click sets up the runtimes and models. Progress and the result arrive as messages.
    fn setup_voice(&mut self) {
        if self.downloading {
            return;
        }
        self.downloading = true;
        self.notice = "Setting up voice...".into();
        let progress_bus = self.bus.clone();
        let done_bus = self.bus.clone();
        voice_setup_ui::spawn(
            move |percent, label| progress_bus.send(Msg::VoiceProgress(percent, label)),
            move |result| done_bus.send(Msg::VoiceSetup(result)),
        );
    }

    /// The TTS model directory once voice setup has finished.
    fn installed_model(&self) -> Option<PathBuf> {
        ready_model(&default_voice_dir()?)
    }

    /// The parsed speech config, or a notice naming the problem.
    fn speech_config(&mut self) -> Option<SpeechConfig> {
        match &self.speech_cfg {
            Ok(cfg) => {
                let mut cfg = cfg.clone();
                if let Some(dir) = default_voice_dir() {
                    apply_defaults(&mut cfg, &dir);
                }
                Some(cfg)
            }
            Err(error) => {
                self.notice = format!("Speech config is invalid: {error}");
                None
            }
        }
    }

    /// Persists a message and adds it to the viewport. Returns false when the store refused it.
    fn save(&mut self, role: Role, text: &str, state: MsgState) -> bool {
        let appended = append_message(&self.store, &self.state_dir, role, text, state);
        self.record(role, text, state, appended)
    }

    /// Adds a message the store appended to the viewport, or sets the notice when it refused it.
    fn record(
        &mut self,
        role: Role,
        text: &str,
        state: MsgState,
        appended: Result<u64, AssistantError>,
    ) -> bool {
        match appended {
            Ok(seq) => {
                self.history.push(Message {
                    seq,
                    ts_ms: now_ms(),
                    role,
                    text: text.to_owned(),
                    session: None,
                    turn: None,
                    state,
                });
                true
            }
            Err(error) => {
                self.notice = format!("Could not save the message: {error}");
                false
            }
        }
    }

    fn wheel(&mut self, dy: f32) {
        if dy == 0.0 {
            return;
        }
        let lines = if dy < 0.0 { -WHEEL_LINES } else { WHEEL_LINES };
        self.scroll_lines(lines);
    }

    /// Moves the chat by one viewport of lines; `dir` is -1 for older, 1 for newer.
    fn page(&mut self, dir: isize) {
        let lines = self.history.page_lines() as isize;
        self.scroll_lines(dir * lines);
    }

    /// Moves the chat by `lines`, loading older or newer messages when the viewport needs them. A
    /// writer holds the store lock through its fsync, so this never waits for it: while the lock is
    /// busy, the move stays within the messages already loaded, and the next step loads more.
    fn scroll_lines(&mut self, lines: isize) {
        let result = match self.store.try_lock() {
            Ok(mut store) => self.history.scroll(&mut *store, lines),
            Err(TryLockError::Poisoned(poisoned)) => {
                self.history.scroll(&mut *poisoned.into_inner(), lines)
            }
            Err(TryLockError::WouldBlock) => self.history.scroll(&mut NoLoad, lines),
        };
        if let Err(error) = result {
            self.notice = error;
        }
    }

    /// Opens `url` in the browser without waiting for it. The browser can keep `xdg-open` alive, so
    /// the child is kept until it exits and the next click reaps it: no thread waits per click.
    fn open_link(&mut self, url: &str) {
        self.opened_links
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        if let Ok(child) = std::process::Command::new("xdg-open").arg(url).spawn() {
            self.opened_links.push(child);
        }
    }

    fn action(&mut self, event: &UiActionEvent) {
        if event.action == "scroll" {
            if event.inside && !self.model_menu {
                let dy = event
                    .text
                    .as_deref()
                    .and_then(|text| text.split_once(','))
                    .and_then(|(_, dy)| dy.parse::<f32>().ok())
                    .unwrap_or(0.0);
                self.wheel(dy);
            }
            return;
        }
        if event.phase != UiActionPhase::Press {
            return;
        }
        match event.action.as_str() {
            "assistant.powered" => self.open_link("https://ai.arkflame.com"),
            "assistant.send" => self.submit(),
            "assistant.model-toggle" => self.toggle_model_menu(),
            "assistant.model-prev" => self.model_page = self.model_page.saturating_sub(1),
            "assistant.model-next" => {
                let last = self.menu_rows().len().saturating_sub(1) / MODEL_ROWS;
                self.model_page = (self.model_page + 1).min(last);
            }
            action if action.starts_with("assistant.model.") => {
                if let Ok(slot) = action["assistant.model.".len()..].parse::<usize>() {
                    self.select_row(slot);
                }
            }
            "assistant.clear" => self.clear_confirm = true,
            "assistant.clear-cancel" => self.clear_confirm = false,
            "assistant.clear-confirm" => self.clear_chat(),
            "assistant.stop" => self.cancel(),
            "assistant.tts" => {
                if self.speech_out {
                    self.tts_on = !self.tts_on;
                    if !self.tts_on {
                        self.stop_speech();
                    }
                } else {
                    self.notice = "Text-to-speech is off. Enable it in Settings > ARK AI.".into();
                }
            }
            "assistant.speak-stop" => self.stop_speech(),
            "assistant.mic" | "assistant.record" => self.toggle_mic(),
            _ => {}
        }
    }

    fn key(&mut self, key: &UiKeyEvent) {
        if key.phase != UiKeyPhase::Press {
            return;
        }
        if !self.model_menu {
            match key.key.as_str() {
                "Page_Up" => {
                    self.page(-1);
                    return;
                }
                "Page_Down" => {
                    self.page(1);
                    return;
                }
                _ => {}
            }
        }
        let has = |name: &str| key.modifiers.iter().any(|m| m.eq_ignore_ascii_case(name));
        let shift = has("shift");
        let ctrl_or_alt = has("ctrl") || has("control") || has("alt");
        let command = model::key_command(&key.key, key.text.as_deref(), shift, ctrl_or_alt);
        if self.model_menu {
            // The picker owns the keyboard: typing filters it, Escape clears or closes it.
            match command {
                KeyCmd::Insert(text) => self.edit_model_query(Some(&text)),
                KeyCmd::Backspace => self.edit_model_query(None),
                KeyCmd::Cancel if !self.model_query.is_empty() => {
                    self.model_query.clear();
                    self.model_page = 0;
                }
                KeyCmd::Cancel => self.model_menu = false,
                KeyCmd::Submit => {
                    if let Some(slot) = self.first_model_slot() {
                        self.select_row(slot);
                    }
                }
                KeyCmd::Newline | KeyCmd::Ignore => {}
            }
            return;
        }
        match command {
            KeyCmd::Insert(text) => model::insert_text(&mut self.input, &text),
            KeyCmd::Newline => model::insert_text(&mut self.input, "\n"),
            KeyCmd::Backspace => {
                self.input.pop();
            }
            KeyCmd::Submit => self.submit(),
            KeyCmd::Cancel if self.clear_confirm => self.clear_confirm = false,
            KeyCmd::Cancel => self.cancel(),
            KeyCmd::Ignore => {}
        }
    }
}

/// Starts the window. Returns `Ok` without a window when this launch toggled an open one off.
pub fn run() -> Result<(), String> {
    let state_dir = state_dir().ok_or("no home directory for the assistant")?;
    let runtime_dir = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let pid_file = instance::pid_path(runtime_dir.as_deref(), Some(&state_dir))
        .ok_or("no runtime or state folder for the assistant pid file")?;
    if instance::claim(&pid_file, Path::new("/proc")) == instance::Claim::Toggled {
        return Ok(());
    }
    let mut finish = None;
    let result = show(state_dir, None, &mut finish);
    finish_saves(finish);
    instance::release(&pid_file);
    result
}

/// Parses `X Y WIDTH HEIGHT` after `--popover`.
#[must_use]
pub fn popover_anchor(args: &[String]) -> Option<popover::Anchor> {
    popover::parse_args(args)
}

/// Taskbar popover: the same toggle as `run`, but the window is an undecorated popup above `anchor`.
pub fn run_popover(anchor: popover::Anchor) -> Result<(), String> {
    let state_dir = state_dir().ok_or("no home directory for the assistant")?;
    let runtime_dir = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let pid_file = instance::pid_path(runtime_dir.as_deref(), Some(&state_dir))
        .ok_or("no runtime or state folder for the assistant pid file")?;
    if instance::claim(&pid_file, Path::new("/proc")) == instance::Claim::Toggled {
        return Ok(());
    }
    let mut finish = None;
    let result = show(state_dir, Some(anchor), &mut finish);
    finish_saves(finish);
    instance::release(&pid_file);
    match result {
        Err(error) if error == popover::DISMISSED => Ok(()),
        other => other,
    }
}

fn default_geometry(area: Rect) -> Rect {
    let dimension =
        |span: i32, minimum, maximum| (span - span / 8).clamp(minimum, maximum).min(span);
    let width = dimension(area.width, 400, 880);
    let height = dimension(area.height, 360, 840);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

/// Waits for the saves a closed window left in flight. Called by the entry points before the
/// instance claim is released.
fn finish_saves(finish: Option<Finish>) {
    if let Some(finish) = finish {
        finish.run();
    }
}

/// Runs the window. Once the loop ends, `finish` holds the saves still in flight; the caller
/// completes them with [`finish_saves`].
fn show(
    state_dir: PathBuf,
    anchor: Option<popover::Anchor>,
    finish: &mut Option<Finish>,
) -> Result<(), String> {
    let theme = initial_settings();
    // Speech on but voice not set up (first run, a restart, or an earlier failure): resume the
    // background setup now. The setup lock makes a second start harmless.
    if let Some(dir) = default_voice_dir() {
        let speech_on =
            flag(&theme, "assistant.speechToText") || flag(&theme, "assistant.textToSpeech");
        if voice_background::startup_setup_needed(speech_on, &dir)
            && let Err(error) = voice_background::spawn_detached()
        {
            eprintln!("flamewm-assistant: {error}");
        }
    }
    let backdrop = window_backdrop(&theme);
    let mut document = decode_document(UI)?.with_window_backdrop(backdrop);
    let store = ChatStore::open(&state_dir).map_err(|error| error.to_string())?;

    let root_size = flamewm_ui_x11::root_geometry().unwrap_or((1280, 800));
    let window_width = WIDTH.min(root_size.0);
    let window_height = anchor.map_or(HEIGHT, |anchor| {
        HEIGHT
            .min(popover::max_height(root_size, anchor) as u32)
            .min(root_size.1)
    });
    let (mut wake_reader, wake_writer) = nonblocking_pair()?;
    let (tx, rx) = mpsc::channel::<Msg>();
    let bus = Bus {
        tx,
        wake: Arc::new(wake_writer),
    };
    let mut app = Assistant::new(state_dir, bus, theme, store)?;
    host::probe_proxy_in_background(&app.bus, &app.proxy_probe);
    let identity = X11WindowIdentity {
        instance: "flamewm-assistant".into(),
        class: "flamewm-assistant".into(),
    };
    let (config, role, press_watch) = match anchor {
        None => {
            let area = flamewm_ui_x11::pointer_work_area()
                .unwrap_or_else(|| Rect::new(0, 0, root_size.0 as i32, root_size.1 as i32));
            let geometry = default_geometry(area);
            (
                UiWindowConfig {
                    width: geometry.width as u32,
                    height: geometry.height as u32,
                    x: geometry.x,
                    y: geometry.y,
                    title: "ARK AI".into(),
                    identity: Some(identity),
                },
                UiWindowRole::Normal,
                RawPressWatch::default(),
            )
        }
        Some(anchor) => {
            let size = (window_width as i32, window_height as i32);
            let (x, y) = popover::origin(root_size, size, anchor);
            let watch = RawPressWatch::default();
            watch.set(true);
            (
                UiWindowConfig {
                    width: window_width,
                    height: window_height,
                    x,
                    y,
                    title: "ARK AI".into(),
                    identity: Some(identity),
                },
                UiWindowRole::PopupMenu,
                watch,
            )
        }
    };
    let popover_rects = anchor.map(|anchor| {
        [
            [
                config.x,
                config.y,
                config.width as i32,
                config.height as i32,
            ],
            anchor,
        ]
    });
    let popover_open = anchor.is_some();
    let initial_viewport = (config.width as f32, config.height as f32);
    flamewm_ui_x11::install_default_layout_measure();
    app.paint(&mut document, initial_viewport)?;
    let fd = wake_reader.as_raw_fd();
    let app = Rc::new(RefCell::new(app));
    let event_app = Rc::clone(&app);
    let wake_app = Rc::clone(&app);
    let result = run_with_controller_events_role_two_readable_and_presses(
        document,
        config,
        role,
        fd,
        move || drain(&mut wake_reader),
        None,
        press_watch,
        move |press: &RawPress, _doc: &mut flamewm_ui_x11::UiDocumentView<'_>| match popover_rects {
            Some(rects) if popover::is_outside(press, &rects) => Err(popover::DISMISSED.to_owned()),
            _ => Ok(()),
        },
        move |event, doc| {
            let mut app = event_app.borrow_mut();
            match event {
                UiControllerEvent::Key(key)
                    if popover_open
                        && !app.model_menu
                        && key.phase == UiKeyPhase::Press
                        && key.key == "Escape" =>
                {
                    return Err(popover::DISMISSED.to_owned());
                }
                UiControllerEvent::Action(action) => app.action(action),
                UiControllerEvent::Key(key) => app.key(key),
                UiControllerEvent::Visibility { obscured } => {
                    app.set_obscured(*obscured);
                    // Covering paints nothing; the uncover event paints the state that piled up.
                    if app.obscured {
                        return Ok(());
                    }
                }
                UiControllerEvent::Drag(_)
                | UiControllerEvent::Resized { .. }
                | UiControllerEvent::FocusLost
                | UiControllerEvent::FocusGained => {}
            }
            let viewport = doc.live_viewport().unwrap_or(initial_viewport);
            app.paint(doc, viewport)
        },
        move |doc| {
            let mut app = wake_app.borrow_mut();
            let mut changed = false;
            // Text pieces that arrive together are joined before they reach the history, so a burst
            // of tokens lays out the streaming bubble once instead of once per token. The joined
            // text is flushed before any other message, so the order seen by the window is kept.
            let mut streamed: Option<String> = None;
            while let Ok(msg) = rx.try_recv() {
                if let Msg::Delta(text) = &msg {
                    streamed.get_or_insert_with(String::new).push_str(text);
                    changed = true;
                    continue;
                }
                if let Some(text) = streamed.take() {
                    app.history.append_pending(&text);
                }
                if matches!(msg, Msg::Tick) {
                    // A tick repaints only when the visible working label moves.
                    let before = app.phase;
                    app.on_msg(msg);
                    changed |= app.working && working_label_changed(before, app.phase);
                } else {
                    app.on_msg(msg);
                    changed = true;
                }
            }
            if let Some(text) = streamed.take() {
                app.history.append_pending(&text);
            }
            // A covered window keeps the changes; the uncover event paints them.
            if changed && !app.obscured {
                let viewport = doc.live_viewport().unwrap_or(initial_viewport);
                app.paint(doc, viewport)?;
            }
            Ok(())
        },
    );
    *finish = Some(app.borrow_mut().close());
    result
}

/// True when two working-animation steps show different text, so the header needs a repaint.
fn working_label_changed(before: u32, after: u32) -> bool {
    chat_header::working_text(before) != chat_header::working_text(after)
}

/// Stored messages as chat turns, oldest first. System notes are not sent to the model.
fn chat_turns(messages: &[Message]) -> Vec<Turn> {
    messages
        .iter()
        .filter_map(|msg| {
            let role = match msg.role {
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::SystemNote => return None,
            };
            Some(Turn {
                role,
                content: msg.text.clone(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_geometry_centres_on_offset_work_areas_and_fits_small_outputs() {
        assert_eq!(
            default_geometry(Rect::new(1920, 48, 1280, 800)),
            Rect::new(2120, 98, 880, 700)
        );
        assert_eq!(
            default_geometry(Rect::new(-320, 40, 320, 320)),
            Rect::new(-320, 40, 320, 320)
        );
    }

    #[test]
    fn conversation_and_composer_share_the_centred_column() {
        let mut doc = decode_document(UI).unwrap();
        for id in [
            "model-menu",
            "clear-confirm",
            "empty",
            "working",
            "speaking",
        ] {
            doc.visible(id, false).unwrap();
        }
        for (viewport, expected_width) in [((320.0, 450.0), 292.0), ((1440.0, 900.0), 740.0)] {
            let (x, y, width, height) = doc.layout_box("composer", viewport).unwrap();
            let (list_x, list_y, list_width, list_height) =
                doc.layout_box("list", viewport).unwrap();
            assert!((width - expected_width).abs() < 0.1);
            assert!((x * 2.0 + width - viewport.0).abs() < 0.1);
            assert!((list_x - x).abs() < 0.1);
            assert!((list_width - width).abs() < 0.1);
            assert!(list_height > 0.0 && list_y + list_height <= y);
            assert!((y + height - viewport.1).abs() < 0.1);
        }
    }

    fn stored(seq: u64, role: Role, text: &str) -> Message {
        Message {
            seq,
            ts_ms: 0,
            role,
            text: text.to_owned(),
            session: None,
            turn: None,
            state: MsgState::Complete,
        }
    }

    #[test]
    fn request_turns_are_the_newest_stored_messages_without_notes() {
        let messages = [
            stored(0, Role::User, "q1"),
            stored(1, Role::SystemNote, "note"),
            stored(2, Role::Assistant, "a1"),
            stored(3, Role::User, "q2"),
        ];
        let turns: Vec<(&str, String)> = chat_turns(&messages)
            .into_iter()
            .map(|turn| (turn.role, turn.content))
            .collect();
        assert_eq!(
            turns,
            vec![
                ("user", "q1".to_owned()),
                ("assistant", "a1".to_owned()),
                ("user", "q2".to_owned()),
            ]
        );
    }

    #[test]
    fn working_label_repaints_only_when_its_text_moves() {
        assert!(working_label_changed(0, 1), "dots appear");
        assert!(!working_label_changed(3, 3), "same step is not a change");
        assert!(
            working_label_changed(3, 4),
            "dots reset to none on the next step"
        );
        assert!(
            !working_label_changed(0, 4),
            "a full dot cycle shows the same text"
        );
    }
}
