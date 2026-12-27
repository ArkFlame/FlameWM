//! Memoized XDG projections for the Startup and Default Applications pages.
//!
//! Both pages read live files: autostart entries, the installed-application catalog and the
//! `mimeapps.list` defaults. A repaint must not repeat that work, so each projection is kept
//! until its [`XdgStamp`] moves. Stamping costs one `stat` per watched directory or file and
//! reads no contents, so an unchanged page repaints with file reads removed entirely.
//!
//! A moved stamp starts the read on a worker thread, as `FontScanJob` does for the font picker.
//! The UI thread keeps the last projection on screen until [`XdgCache::poll`] installs the new
//! one, so a page never waits for the catalog scan. Writes of this app replace a directory entry,
//! which moves the stamp they touch, and the write paths also clear the cache explicitly.
//!
//! The facade itself is parsed once per Settings process from the environment, and its watched
//! path list is built once with it, so a repaint reuses both instead of re-reading environment
//! variables and re-joining every XDG path on each settle.

use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use flamewm_settings_core::xdg_applications::{
    ApplicationSettings, StartupEntry, XdgStamp, XdgWatch,
};
use flamewm_settings_core::xdg_startup::StartupCandidate;

use crate::default_apps_page::{self, GroupScope, GroupSelector};
use crate::file_chooser::publish_background_completion;
use crate::startup_page;

type DefaultsSelectors = Rc<Vec<Result<GroupSelector, String>>>;

/// Startup page projection: the visible rows and the picker candidates that exclude them.
#[derive(Debug, Default)]
pub(crate) struct StartupView {
    pub(crate) rows: Vec<StartupEntry>,
    pub(crate) candidates: Vec<StartupCandidate>,
    /// The autostart list could not be read (no usable `HOME`, or the read failed). An empty
    /// `rows` then means "unknown", so the page shows "Unavailable" instead of "no entries".
    pub(crate) unavailable: bool,
}

impl StartupView {
    fn unavailable() -> Self {
        Self {
            unavailable: true,
            ..Self::default()
        }
    }
}

/// A projection read on a worker thread, tagged with the stamp it reads under.
struct XdgRead<T> {
    stamp: XdgStamp,
    result: Receiver<T>,
}

impl<T: Send + 'static> XdgRead<T> {
    /// Starts `read` on a named worker. `None` when no thread can be spawned, so the caller can
    /// show the unavailable state instead of reading on the UI thread.
    fn start(stamp: XdgStamp, read: impl FnOnce() -> T + Send + 'static) -> Option<Self> {
        let (tx, result) = mpsc::channel();
        std::thread::Builder::new()
            .name("settings-xdg-read".to_owned())
            .spawn(move || publish_background_completion(&tx, read()))
            .ok()?;
        Some(Self { stamp, result })
    }
}

/// Takes a finished read out of `slot`: its stamp and value, or the stamp alone when the worker
/// ended without a value (it panicked). `None` while the read still runs or none is pending.
fn take_finished<T>(slot: &mut Option<XdgRead<T>>) -> Option<Result<(XdgStamp, T), XdgStamp>> {
    let outcome = slot.as_ref()?.result.try_recv();
    match outcome {
        Ok(value) => slot.take().map(|read| Ok((read.stamp, value))),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => slot.take().map(|read| Err(read.stamp)),
    }
}

/// The Startup projection, read from the facade. Runs on a worker thread.
fn startup_view(settings: &ApplicationSettings) -> StartupView {
    match startup_page::rows_with(settings) {
        Ok(rows) => {
            let candidates = settings.startup_candidates_with(&rows).unwrap_or_default();
            StartupView {
                rows,
                candidates,
                unavailable: false,
            }
        }
        Err(_) => StartupView::unavailable(),
    }
}

/// What a Default Applications group shows before its first read lands.
fn loading_selectors() -> Vec<Result<GroupSelector, String>> {
    (0..default_apps_page::GROUPS.len())
        .map(|_| Err("Loading…".to_owned()))
        .collect()
}

/// Last projection per page, keyed by the XDG stamp it was read under.
#[derive(Default)]
pub(crate) struct XdgCache {
    /// Environment-derived facade, parsed once per process instead of per repaint.
    settings: Option<ApplicationSettings>,
    /// Watched paths for `settings`, joined once and shared by every stamp.
    watch: Option<XdgWatch>,
    /// Startup projection on screen, and the stamp it was read under.
    startup: Rc<StartupView>,
    startup_stamp: Option<XdgStamp>,
    startup_read: Option<XdgRead<StartupView>>,
    /// Explicit per-MIME selectors on screen, and the stamp they were read under. `None` until
    /// the first read lands, which shows the loading placeholder.
    defaults_selectors: Option<DefaultsSelectors>,
    defaults_stamp: Option<XdgStamp>,
    defaults_read: Option<XdgRead<Vec<Result<GroupSelector, String>>>>,
    /// Pending group-scope preview for the Default Applications page: (row, scope).
    defaults_scope: Option<(usize, GroupScope)>,
}

impl XdgCache {
    /// Environment facade and watched paths, built on first use and reused after that.
    fn prepare(&mut self) {
        if self.settings.is_some() {
            return;
        }
        if let Ok(settings) = ApplicationSettings::from_environment() {
            self.watch = Some(settings.watch());
            self.settings = Some(settings);
        }
    }

    /// Current stamp, or `None` when the environment has no usable `HOME`.
    fn stamp(&mut self) -> Option<XdgStamp> {
        self.prepare();
        let settings = self.settings.as_ref()?;
        let watch = self.watch.as_ref()?;
        Some(settings.stamp_with(watch))
    }

    /// Startup rows and picker candidates. A moved stamp starts a read on a worker; until it lands
    /// the last projection stays on screen.
    pub(crate) fn startup(&mut self) -> Rc<StartupView> {
        let Some(stamp) = self.stamp() else {
            return Rc::new(StartupView::unavailable());
        };
        let in_flight = self
            .startup_read
            .as_ref()
            .is_some_and(|read| read.stamp == stamp);
        if self.startup_stamp.as_ref() != Some(&stamp) && !in_flight {
            self.start_startup_read(stamp);
        }
        Rc::clone(&self.startup)
    }

    fn start_startup_read(&mut self, stamp: XdgStamp) {
        let Some(settings) = self.settings.clone() else {
            return;
        };
        self.startup_read = XdgRead::start(stamp.clone(), move || startup_view(&settings));
        if self.startup_read.is_none() {
            // No worker thread: the page reports the list as unavailable rather than reading here.
            self.startup = Rc::new(StartupView::unavailable());
            self.startup_stamp = Some(stamp);
        }
    }

    /// Desktop ID shown in `slot` by the projection last rendered.
    ///
    /// Never re-reads the XDG state: an insertion or deletion after the repaint must
    /// not retarget the row the user clicked, so dispatch resolves identity from the
    /// displayed view and the write path validates that ID against the live entries.
    pub(crate) fn displayed_startup_id(&self, slot: usize) -> Option<String> {
        self.startup.rows.get(slot).map(|entry| entry.id.clone())
    }

    /// Explicit per-MIME selectors for every group. A moved stamp starts a read on a worker and the
    /// last selectors stay on screen until it lands.
    ///
    /// A moved stamp also drops any group-scope preview, which described the old defaults.
    pub(crate) fn defaults_selectors(&mut self) -> DefaultsSelectors {
        let Some(stamp) = self.stamp() else {
            return Rc::new(Vec::new());
        };
        let in_flight = self
            .defaults_read
            .as_ref()
            .is_some_and(|read| read.stamp == stamp);
        if self.defaults_stamp.as_ref() != Some(&stamp) && !in_flight {
            // A preview describes the defaults it was computed from. Drop it only when an earlier read
            // proves those defaults moved; a cold read keeps it (the page just computed it).
            if self.defaults_stamp.is_some() {
                self.defaults_scope = None;
            }
            self.start_defaults_read(stamp);
        }
        match &self.defaults_selectors {
            Some(selectors) => Rc::clone(selectors),
            None => Rc::new(loading_selectors()),
        }
    }

    fn start_defaults_read(&mut self, stamp: XdgStamp) {
        let Some(settings) = self.settings.clone() else {
            return;
        };
        self.defaults_read = XdgRead::start(stamp.clone(), move || {
            default_apps_page::selectors_with(&settings)
        });
        if self.defaults_read.is_none() {
            self.defaults_selectors = Some(Rc::new(Vec::new()));
            self.defaults_stamp = Some(stamp);
        }
    }

    /// Installs finished worker reads. Returns true when a projection changed, so the page that
    /// shows it is projected again.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(outcome) = take_finished(&mut self.startup_read) {
            let (stamp, view) = match outcome {
                Ok((stamp, view)) => (stamp, view),
                Err(stamp) => (stamp, StartupView::unavailable()),
            };
            self.startup = Rc::new(view);
            self.startup_stamp = Some(stamp);
            changed = true;
        }
        if let Some(outcome) = take_finished(&mut self.defaults_read) {
            let (stamp, selectors) = match outcome {
                Ok((stamp, selectors)) => (stamp, selectors),
                Err(stamp) => (stamp, Vec::new()),
            };
            self.defaults_selectors = Some(Rc::new(selectors));
            self.defaults_stamp = Some(stamp);
            changed = true;
        }
        changed
    }

    /// Remembers the group-scope preview shown until the next confirm or stamp move.
    pub(crate) fn set_scope_preview(&mut self, slot: usize, scope: GroupScope) {
        self.defaults_scope = Some((slot, scope));
    }

    /// Pending preview for `slot`, if it still describes that row.
    pub(crate) fn scope_preview(&self, slot: usize) -> Option<&GroupScope> {
        self.defaults_scope
            .as_ref()
            .filter(|(preview, _)| *preview == slot)
            .map(|(_, scope)| scope)
    }

    /// Forgets both stamps and drops in-flight reads, which may predate the write. The projections
    /// on screen stay until the next read lands; the next repaint of a page starts one.
    pub(crate) fn clear(&mut self) {
        self.startup_stamp = None;
        self.startup_read = None;
        self.defaults_stamp = None;
        self.defaults_read = None;
        self.defaults_scope = None;
    }
}
