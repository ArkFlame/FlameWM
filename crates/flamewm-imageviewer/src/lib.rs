//! `FlameWM` Image Viewer: one glass window showing one image fitted to the window, with zoom, pan and
//! browsing through the images of its folder. Decoding runs on the `decode` worker; this module owns
//! the window state and places the frames the worker returns. Idle means no timers and no polling:
//! the reactor sleeps until a UI event, a worker reply or a settings change arrives.

mod decode;
mod view;

use std::cell::RefCell;
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_control_dbus::{ControlSignal, ControlSignalClient, IFACE_SETTINGS, initial_settings};
use flamewm_image_core::ImageSourceFormat;
use flamewm_ui_core::surface::surface_fill;
use flamewm_ui_x11::{
    RuntimeImage, UiActionEvent, UiActionPhase, UiColor, UiControllerEvent, UiDocumentAccess,
    UiKeyEvent, UiKeyPhase, UiWakeDrain, UiWindowConfig, UiWindowRole, X11WindowIdentity,
    decode_document, run_with_controller_events_role_and_two_readable_fds,
};

use decode::{Job, Rect, Reply};

const UI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-imageviewer.rwr"));
const WIDTH: u32 = 1000;
const HEIGHT: u32 = 680;
const PHOTO: &str = "photo";
const HELP: &str = "Open an image: flamewm-imageviewer FILE";
const TEXT_RGB: u32 = 0x00f5_f5f7;
const MUTED_RGB: u32 = 0x00a1_a1a6;
const SUBTLE_RGB: u32 = 0x0086_868b;
/// Settings `accent` default; keep equal to `DEFAULT_ACCENT` in `flamewm-platform/src/settings.rs`.
const ACCENT_RGB: u32 = flamewm_api::settings::DEFAULT_ACCENT_RGB;

/// Text, accent and wash colours for the current glass tint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Palette {
    text: u32,
    muted: u32,
    subtle: u32,
    accent: u32,
    /// Base of the translucent key/bar wash; the alpha is applied at paint time.
    wash: u32,
}

impl Palette {
    /// Light text on dark glass, dark text on light glass, and the Settings `accent` colour.
    fn for_theme(theme: &SettingsSnapshot) -> Self {
        let accent = match theme.values.get("accent") {
            Some(SettingValue::Text(hex)) => u32::from_str_radix(hex.trim_start_matches('#'), 16)
                .map_or(ACCENT_RGB, |rgb| rgb & 0x00ff_ffff),
            _ => ACCENT_RGB,
        };
        if flamewm_api::color::luminance(surface_fill(theme).rgb) > 150 {
            Self {
                text: 0x001d_1d1f,
                muted: 0x0051_5154,
                subtle: 0x006e_6e73,
                accent,
                wash: 0,
            }
        } else {
            Self {
                text: TEXT_RGB,
                muted: MUTED_RGB,
                subtle: SUBTLE_RGB,
                accent,
                wash: 0x00ff_ffff,
            }
        }
    }
}

/// Image files of the folder that holds `path`, sorted by name. Only formats the decoder reads.
fn siblings(path: &Path) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else {
        return Vec::new();
    };
    let mut images: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|candidate| {
            ImageSourceFormat::from_extension(candidate).is_some() && candidate.is_file()
        })
        .collect();
    images.sort_by_cached_key(|candidate| {
        candidate
            .file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });
    images
}

/// A startup settings answer is applied only while no live snapshot has been applied; a live one is newer.
fn startup_settings_apply(live_seen: bool) -> bool {
    !live_seen
}

/// Sequence, placed origin and stage size of one shown frame.
type ShownFrame = (u64, (u32, u32), (u32, u32));

/// Generation, display size, visible rect and stage origin of one viewport request.
type ViewRequest = (u64, (u32, u32), Rect, (u32, u32));

/// The window state. Pixels never live here except inside the document after a frame arrives.
struct App {
    theme: SettingsSnapshot,
    palette: Palette,
    jobs: Sender<Job>,
    /// Images of the folder, in browse order. The opened file is always present.
    images: Vec<PathBuf>,
    index: usize,
    /// Bumped on every image change so late replies for an older image are ignored, and shared
    /// with the decode worker so a superseded load stops instead of decoding to completion.
    generation: Arc<AtomicU64>,
    /// Pixel size of the active image once decoded.
    size: Option<(u32, u32)>,
    /// True once a frame of the active image is on screen.
    framed: bool,
    /// Fit mode re-derives the zoom on every resize; any manual zoom leaves it.
    fit: bool,
    zoom: f64,
    /// Top-left of the displayed image relative to the stage, in whole pixels.
    offset: (i64, i64),
    stage: (u32, u32),
    seq: u64,
    /// Sequence and stage geometry of the last viewport request. Only that frame is placed.
    shown: Option<ShownFrame>,
    /// Generation, display size, visible rect and stage origin of the last viewport request. A repeat
    /// (a pan that clamped to the same place, a resize that changed nothing) is not sent again.
    last_request: Option<ViewRequest>,
    drag: Option<(f32, f32)>,
    message: String,
    /// Set once a live settings snapshot is applied; a late startup answer is then dropped.
    live_settings_seen: bool,
}

impl App {
    #[cfg(test)]
    fn new(theme: SettingsSnapshot, jobs: Sender<Job>, path: Option<&Path>) -> Self {
        Self::with_generation(theme, jobs, path, Arc::new(AtomicU64::new(0)))
    }

    fn with_generation(
        theme: SettingsSnapshot,
        jobs: Sender<Job>,
        path: Option<&Path>,
        generation: Arc<AtomicU64>,
    ) -> Self {
        let palette = Palette::for_theme(&theme);
        let mut app = Self {
            theme,
            palette,
            jobs,
            images: Vec::new(),
            index: 0,
            generation,
            size: None,
            framed: false,
            fit: true,
            zoom: 1.0,
            offset: (0, 0),
            stage: (WIDTH, HEIGHT),
            seq: 0,
            shown: None,
            last_request: None,
            drag: None,
            message: HELP.into(),
            live_settings_seen: false,
        };
        if let Some(path) = path {
            // The folder scan runs on the decode worker; the window starts with the opened file alone.
            app.images = vec![path.to_path_buf()];
            app.send(Job::Siblings {
                path: path.to_path_buf(),
            });
            app.load();
        }
        app
    }

    fn send(&self, job: Job) {
        // The worker only stops when this sender drops, so a send error means the window is closing.
        let _ = self.jobs.send(job);
    }

    /// The generation of the active image, as the worker sees it.
    fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Starts decoding the active image and prefetches its neighbours. Resets the view to fit.
    fn load(&mut self) {
        let generation = self.generation.fetch_add(1, Ordering::Release) + 1;
        self.size = None;
        self.framed = false;
        self.fit = true;
        self.zoom = 1.0;
        self.offset = (0, 0);
        self.shown = None;
        self.drag = None;
        self.message = "Loading…".into();
        let path = self.images[self.index].clone();
        self.send(Job::Load { generation, path });
        self.prefetch_neighbours();
    }

    /// Queues decodes of the images before and after the active one.
    fn prefetch_neighbours(&self) {
        let len = self.images.len();
        if len > 1 {
            // With two images both directions name the same neighbour: queue it once.
            let previous = view::step_index(len, self.index, false);
            let next = view::step_index(len, self.index, true);
            self.send(Job::Prefetch {
                path: self.images[previous].clone(),
            });
            if next != previous {
                self.send(Job::Prefetch {
                    path: self.images[next].clone(),
                });
            }
        }
    }

    /// Adopts the folder listing only while the window still holds just the opened file.
    /// Returns whether it changed the shown image list.
    fn adopt_siblings(&mut self, path: PathBuf, mut images: Vec<PathBuf>) -> bool {
        if self.images.len() != 1 || self.images[0] != path {
            return false;
        }
        if !images.contains(&path) {
            images.insert(0, path.clone());
        }
        self.index = images.iter().position(|image| *image == path).unwrap_or(0);
        self.images = images;
        self.prefetch_neighbours();
        true
    }

    fn navigate(&mut self, forward: bool, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        if self.images.len() <= 1 {
            return Ok(());
        }
        let index = view::step_index(self.images.len(), self.index, forward);
        self.navigate_to(index, doc)
    }

    fn navigate_to(&mut self, index: usize, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        if self.images.len() <= 1 {
            return Ok(());
        }
        if self.index == index {
            return Ok(());
        }
        self.index = index;
        self.load();
        self.paint(doc)
    }

    fn refit(&mut self) {
        if let (true, Some((w, h))) = (self.fit, self.size) {
            self.zoom = view::fit_zoom(w, h, self.stage);
        }
    }

    /// Recomputes the placement for the current zoom and offset and asks the worker for the visible
    /// part. The photo box is not touched here: the previous frame keeps its own pixels and box until
    /// the matching frame arrives, so its position and size change together with its pixels.
    fn request_view(&mut self) -> Result<(), String> {
        let Some((w, h)) = self.size else {
            return Ok(());
        };
        let display = view::display_size(w, h, self.zoom);
        let placement = view::place(self.stage, display, self.offset);
        self.offset = placement.offset;
        let rect = Rect {
            x: placement.src.0,
            y: placement.src.1,
            w: placement.size.0,
            h: placement.size.1,
        };
        // Same image, size, visible part and place as the last request: the frame already shown or in
        // flight is still right, so no decode, crop, texture upload or repaint is needed.
        let key = (self.current_generation(), display, rect, placement.at);
        if self.last_request == Some(key) {
            return Ok(());
        }
        self.last_request = Some(key);
        self.seq += 1;
        self.shown = Some((self.seq, placement.at, placement.size));
        let path = self.images[self.index].clone();
        self.send(Job::View {
            generation: key.0,
            seq: self.seq,
            path,
            display,
            rect,
        });
        Ok(())
    }

    fn zoom_to(&mut self, zoom: f64, point: (f64, f64)) -> Result<(), String> {
        let zoom = view::clamp_zoom(zoom);
        if self.size.is_none() {
            return Ok(());
        }
        // An explicit zoom leaves fit mode even when it lands on the zoom already shown (a fit-mode
        // image at 100% pressed with "1", or a wheel step clamped at a limit), so the label stops saying
        // "Fit". The view only moves when the zoom really changed; a repeat request is deduplicated.
        if (zoom - self.zoom).abs() >= f64::EPSILON {
            self.offset = view::zoom_about(self.offset, self.zoom, zoom, point);
            self.zoom = zoom;
        }
        self.fit = false;
        self.request_view()
    }

    fn fit_to_window(&mut self) -> Result<(), String> {
        self.fit = true;
        self.offset = (0, 0);
        self.refit();
        self.request_view()
    }

    fn resize(
        &mut self,
        width: u32,
        height: u32,
        doc: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let zoom = self.zoom;
        self.stage = (width.max(1), height.max(1));
        self.refit();
        self.request_view()?;
        // The labels show the zoom percentage and nothing else the stage size touches, so a burst of
        // resize events repaints only when a fit-mode refit actually moved the zoom.
        if self.zoom == zoom {
            return Ok(());
        }
        self.paint(doc)
    }

    fn reply(&mut self, reply: Reply, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        // A prefetch, a superseded load or a frame for an older viewport changes nothing on screen;
        // repainting it rewrote every label and re-formatted the metadata text for no visible gain.
        let changed = match reply {
            Reply::Loaded { generation, size } if generation == self.current_generation() => {
                self.size = Some(size);
                self.message.clear();
                self.refit();
                self.request_view()?;
                true
            }
            Reply::Failed {
                generation,
                message,
            } if generation == self.current_generation() => {
                self.size = None;
                self.framed = false;
                self.message = message;
                true
            }
            Reply::ViewFailed {
                generation,
                seq,
                message,
            } if generation == self.current_generation()
                && self.shown.is_some_and(|(shown, _, _)| shown == seq) =>
            {
                // Let the next request for this view try again instead of being skipped as a repeat.
                self.last_request = None;
                self.message = message;
                true
            }
            Reply::Frame {
                generation,
                seq,
                size,
                pixels,
            } => {
                let Some((shown, at, _)) = self.shown else {
                    return Ok(());
                };
                if shown != seq || generation != self.current_generation() {
                    return Ok(());
                }
                // A pan or zoom frame changes only the pixels and the box, which are set below; the
                // labels, colours and visibility that paint() writes change only on the first frame or
                // when a status message clears.
                let first_frame = !self.framed;
                let had_message = !self.message.is_empty();
                // Pixels, box position and box size go in one step: a frame is never drawn into
                // another frame's box, so the image cannot show a stretched intermediate.
                doc.image_rgba8(
                    PHOTO,
                    RuntimeImage {
                        source: "imageviewer-frame".into(),
                        width: size.0,
                        height: size.1,
                        pixels,
                    },
                )?;
                doc.position(PHOTO, at.0 as f32, at.1 as f32)?;
                doc.size(PHOTO, size.0 as f32, size.1 as f32)?;
                doc.visible(PHOTO, true)?;
                self.framed = true;
                self.message.clear();
                first_frame || had_message
            }
            Reply::Siblings { path, images } => self.adopt_siblings(path, images),
            _ => false,
        };
        if changed { self.paint(doc) } else { Ok(()) }
    }

    fn action(
        &mut self,
        event: &UiActionEvent,
        doc: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        match (event.action.as_str(), event.phase) {
            // Drag bookkeeping and pans change only the viewport request, never a label or colour,
            // so a mouse move does not repaint the document.
            ("iv.pan", UiActionPhase::Press) => {
                self.drag = Some((event.x, event.y));
                return Ok(());
            }
            ("iv.pan", UiActionPhase::Motion) => {
                if let Some((last_x, last_y)) = self.drag {
                    let dx = (event.x - last_x).round();
                    let dy = (event.y - last_y).round();
                    if dx != 0.0 || dy != 0.0 {
                        let before = self.offset;
                        self.offset = (before.0 + dx as i64, before.1 + dy as i64);
                        self.request_view()?;
                        // `request_view` clamps the offset at the image edges. Advance the drag
                        // anchor by the pan that was actually applied, not by the pointer delta,
                        // so dragging past an edge and reversing moves the image immediately
                        // instead of replaying the accumulated overshoot.
                        let applied = (self.offset.0 - before.0, self.offset.1 - before.1);
                        self.drag = Some((last_x + applied.0 as f32, last_y + applied.1 as f32));
                    }
                }
                return Ok(());
            }
            ("iv.pan", UiActionPhase::Release) => {
                self.drag = None;
                return Ok(());
            }
            // Wheel ticks arrive as "scroll" with text "dx,dy"; a negative dy is wheel up.
            ("scroll", _) => {
                let dy = event
                    .text
                    .as_deref()
                    .and_then(|text| text.split_once(','))
                    .and_then(|(_, dy)| dy.parse::<f32>().ok())
                    .unwrap_or(0.0);
                let point = (f64::from(event.x), f64::from(event.y));
                if dy < 0.0 {
                    self.zoom_to(self.zoom * view::ZOOM_STEP, point)?;
                } else if dy > 0.0 {
                    self.zoom_to(self.zoom / view::ZOOM_STEP, point)?;
                }
            }
            _ => return Ok(()),
        }
        self.paint(doc)
    }

    fn key(&mut self, key: &UiKeyEvent, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        if key.phase != UiKeyPhase::Press {
            return Ok(());
        }
        let center = (f64::from(self.stage.0) / 2.0, f64::from(self.stage.1) / 2.0);
        match key.key.as_str() {
            "escape" | "esc" => quit(),
            "left" | "up" | "pageup" => return self.navigate(false, doc),
            "right" | "down" | "pagedown" | "space" => return self.navigate(true, doc),
            "home" => return self.navigate_to(0, doc),
            "end" => return self.navigate_to(self.images.len().saturating_sub(1), doc),
            _ => match key.text.as_deref() {
                Some("+" | "=") => self.zoom_to(self.zoom * view::ZOOM_STEP, center)?,
                Some("-" | "_") => self.zoom_to(self.zoom / view::ZOOM_STEP, center)?,
                Some("1") => self.zoom_to(1.0, center)?,
                Some("0" | "f" | "F") => self.fit_to_window()?,
                _ => return Ok(()),
            },
        }
        self.paint(doc)
    }

    fn set_theme(
        &mut self,
        theme: SettingsSnapshot,
        doc: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        self.palette = Palette::for_theme(&theme);
        self.theme = theme;
        self.paint(doc)
    }

    fn meta_text(&self) -> String {
        let position = if self.images.is_empty() {
            String::new()
        } else {
            format!("{}/{}", self.index + 1, self.images.len())
        };
        match self.size {
            Some((w, h)) => {
                let zoom = if self.fit {
                    format!("Fit {:.0}%", self.zoom * 100.0)
                } else {
                    format!("{:.0}%", self.zoom * 100.0)
                };
                format!("{position} · {w}×{h} · {zoom}")
            }
            None => position,
        }
    }

    fn paint(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let surface = surface_fill(&self.theme);
        doc.background("imageviewer", UiColor::from_rgb(surface.rgb, surface.alpha))?;
        doc.color_variable("--accent", UiColor::from_rgb(self.palette.accent, 255))?;
        doc.color_variable("--text", UiColor::from_rgb(self.palette.text, 255))?;
        doc.color_variable("--muted", UiColor::from_rgb(self.palette.muted, 255))?;
        doc.color_variable("--subtle", UiColor::from_rgb(self.palette.subtle, 255))?;
        doc.color_variable("--key", UiColor::from_rgb(self.palette.wash, 0x14))?;
        let name = self
            .images
            .get(self.index)
            .and_then(|path| path.file_name())
            .map_or_else(
                || "FlameWM Image Viewer".to_owned(),
                |name| name.to_string_lossy().into_owned(),
            );
        doc.text("name", name)?;
        doc.text("meta", self.meta_text())?;
        doc.text_ref("empty-text", &self.message)?;
        doc.visible("empty", !self.framed)?;
        doc.visible(PHOTO, self.framed)
    }
}

fn quit() -> ! {
    std::process::exit(0)
}

fn window_backdrop(snapshot: &SettingsSnapshot) -> flamewm_ui_x11::backdrop::WindowBackdrop {
    let (opacity_percent, blur_percent) = flamewm_ui_core::glass::surface_opacity_blur(snapshot);
    flamewm_ui_x11::backdrop::WindowBackdrop {
        wallpaper: flamewm_ui_x11::backdrop::desktop_source(
            snapshot,
            &flamewm_api::paths::workspace_packaged_root(),
        ),
        opacity_percent,
        blur_percent,
    }
}

pub fn run() -> Result<(), String> {
    let path = env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .map(|path| fs::canonicalize(&path).unwrap_or(path));
    // Defaults for the first paint, identical to what `initial_settings` returns when the control
    // service is down; the live snapshot is applied from the wake socket once the worker answers.
    let theme = SettingsSnapshot::new(0);
    let backdrop = window_backdrop(&theme);
    let mut document = decode_document(UI)?.with_window_backdrop(backdrop);
    let (job_tx, job_rx) = mpsc::channel::<Job>();
    let generation = Arc::new(AtomicU64::new(0));
    let worker_generation = Arc::clone(&generation);
    let (reply_tx, reply_rx) = mpsc::channel::<Reply>();
    let frame_slot: decode::FrameSlot = Arc::new(Mutex::new(None));
    let worker_frames = Arc::clone(&frame_slot);
    let (mut reader, mut writer) = UnixStream::pair().map_err(|error| error.to_string())?;
    reader
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    writer
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    // Subscribe before the initial fetch, as the task manager and finder do, so a change made during
    // startup is delivered as a live signal instead of being lost between the read and the subscription.
    let incoming = Rc::new(RefCell::new(None::<SettingsSnapshot>));
    let settings_incoming = Rc::clone(&incoming);
    let settings = ControlSignalClient::connect_session_scoped(Some(IFACE_SETTINGS))
        .ok()
        .map(|signals| {
            let fd = signals.watch().fd;
            (
                fd,
                Box::new(move || {
                    if signals
                        .on_ready(|signal| {
                            if let ControlSignal::SettingsSnapshotChanged { snapshot } = signal {
                                *settings_incoming.borrow_mut() = Some(snapshot);
                            }
                        })
                        .is_ok()
                    {
                        UiWakeDrain::Keep
                    } else {
                        UiWakeDrain::Retire
                    }
                }) as Box<dyn FnMut() -> UiWakeDrain>,
            )
        });
    // The control-bus settings round trip (up to its timeout) runs on a worker, never on the UI thread.
    let (settings_tx, settings_rx) = mpsc::sync_channel::<SettingsSnapshot>(1);
    let mut settings_wake = writer.try_clone().map_err(|error| error.to_string())?;
    std::thread::Builder::new()
        .name("flamewm-imageviewer-settings".into())
        .spawn(move || {
            let snapshot = initial_settings();
            if settings_tx.try_send(snapshot).is_ok() {
                let _ = settings_wake.write(&[1]);
            }
        })
        .map_err(|error| error.to_string())?;
    std::thread::Builder::new()
        .name("flamewm-imageviewer-decode".into())
        .spawn(move || {
            decode::run_with_generation(
                &job_rx,
                &reply_tx,
                &mut writer,
                worker_generation,
                worker_frames,
            );
        })
        .map_err(|error| error.to_string())?;

    let app = App::with_generation(theme, job_tx, path.as_deref(), generation);
    let initial = app;
    initial.paint(&mut document)?;
    let window = Rc::new(RefCell::new(initial));
    let event_window = Rc::clone(&window);
    let wake_window = Rc::clone(&window);
    let replies = Rc::new(RefCell::new(reply_rx));
    let wake_replies = Rc::clone(&replies);
    let fd = reader.as_raw_fd();
    run_with_controller_events_role_and_two_readable_fds(
        document,
        UiWindowConfig {
            width: WIDTH,
            height: HEIGHT,
            x: 75,
            y: 55,
            title: "FlameWM Image Viewer".into(),
            identity: Some(X11WindowIdentity {
                instance: "flamewm-imageviewer".into(),
                class: "flamewm-imageviewer".into(),
            }),
        },
        UiWindowRole::Normal,
        fd,
        move || {
            let mut buffer = [0_u8; 128];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => return UiWakeDrain::Retire,
                    Ok(_) => (),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        return UiWakeDrain::Keep;
                    }
                    Err(_) => return UiWakeDrain::Retire,
                }
            }
        },
        settings,
        move |event, doc| {
            let mut app = event_window.borrow_mut();
            match event {
                UiControllerEvent::Action(action) => app.action(action, doc),
                UiControllerEvent::Key(key) => app.key(key, doc),
                UiControllerEvent::Resized { width, height } => app.resize(*width, *height, doc),
                UiControllerEvent::Drag(_) => Ok(()),
                UiControllerEvent::Visibility { .. }
                | UiControllerEvent::FocusLost
                | UiControllerEvent::FocusGained => Ok(()),
            }
        },
        move |doc| {
            let mut app = wake_window.borrow_mut();
            if let Ok(snapshot) = settings_rx.try_recv()
                && startup_settings_apply(app.live_settings_seen)
            {
                doc.request_window_backdrop(Some(window_backdrop(&snapshot)));
                app.set_theme(snapshot, doc)?;
            }
            if let Some(theme) = incoming.borrow_mut().take() {
                app.live_settings_seen = true;
                // A live change to glass opacity or the wallpaper must reach the window backdrop too,
                // as the startup branch above does; otherwise the backdrop stays stale until restart.
                doc.request_window_backdrop(Some(window_backdrop(&theme)));
                app.set_theme(theme, doc)?;
            }
            loop {
                let next = wake_replies.borrow().try_recv();
                match next {
                    Ok(reply) => app.reply(reply, doc)?,
                    Err(_) => break,
                }
            }
            let frame = frame_slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(reply) = frame {
                app.reply(reply, doc)?;
            }
            Ok(())
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_startup_settings_are_dropped_after_a_live_snapshot() {
        assert!(startup_settings_apply(false));
        assert!(!startup_settings_apply(true));
    }

    #[test]
    fn siblings_are_image_files_sorted_by_name() {
        let dir = env::temp_dir().join(format!("imgv-siblings-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for name in ["b.PNG", "a.jpg", "notes.txt", "C.gif"] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        let names: Vec<String> = siblings(&dir.join("a.jpg"))
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.jpg", "b.PNG", "C.gif"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn opening_a_file_queues_the_folder_scan_instead_of_reading_it() {
        let dir = env::temp_dir().join(format!("imgv-handoff-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for name in ["a.jpg", "b.jpg"] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        let opened = dir.join("a.jpg");
        let (tx, rx) = mpsc::channel();
        let app = App::new(SettingsSnapshot::new(0), tx, Some(opened.as_path()));
        // App::new returns with only the opened file; the listing comes back later as a reply.
        assert_eq!(app.images, std::slice::from_ref(&opened));
        let queued: Vec<Job> = rx.try_iter().collect();
        assert!(
            queued
                .iter()
                .any(|job| matches!(job, Job::Siblings { path } if *path == opened))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_palette_uses_the_shared_accent() {
        let palette = Palette::for_theme(&SettingsSnapshot::new(0));
        assert_eq!(palette.accent, flamewm_api::settings::DEFAULT_ACCENT_RGB);
    }
}
