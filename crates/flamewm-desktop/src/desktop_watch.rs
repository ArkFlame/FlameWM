//! The desktop folder's inotify watch, re-armed when the kernel ends or strands it.
//!
//! The kernel ends a watch with `IN_IGNORED` after `IN_DELETE_SELF` or an unmount. After
//! `IN_MOVE_SELF` it keeps the watch on the moved inode while the path names something else. In both
//! cases the folder stops reporting changes. A re-arm adds the watch at the path again, creating the
//! folder as startup does. If the path cannot be watched yet, one retry is scheduled on the reactor.
//!
//! Only the live descriptor is trusted. Events from any other descriptor describe an inode that is no
//! longer the desktop folder, so the event source drops them.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use flamewm_reactor::ReactorHandle;
use inotify::{WatchDescriptor, WatchMask, Watches};

/// Delay before a failed re-arm is tried again.
pub(crate) const REARM_RETRY: Duration = Duration::from_secs(2);

/// Events the desktop folder watch subscribes to. `IN_DELETE_SELF`, `IN_MOVE_SELF` and `IN_IGNORED`
/// are always delivered, whatever the mask.
pub(crate) fn watch_mask() -> WatchMask {
    WatchMask::CREATE
        | WatchMask::DELETE
        | WatchMask::MOVED_FROM
        | WatchMask::MOVED_TO
        | WatchMask::CLOSE_WRITE
        | WatchMask::ATTRIB
}

/// The watch on the desktop folder. `Watches` shares the inotify descriptor, so the retry timer can
/// add a watch while the event source owns the `Inotify` itself.
pub(crate) struct DesktopWatch {
    watches: Watches,
    directory: PathBuf,
    /// The descriptor that reports the folder, or `None` while the path has no watch.
    live: Option<WatchDescriptor>,
}

pub(crate) type SharedWatch = Rc<RefCell<DesktopWatch>>;

impl DesktopWatch {
    pub(crate) fn new(watches: Watches, directory: PathBuf, live: WatchDescriptor) -> Self {
        Self {
            watches,
            directory,
            live: Some(live),
        }
    }

    /// Whether an event came through the live descriptor.
    pub(crate) fn is_live(&self, wd: &WatchDescriptor) -> bool {
        self.live.as_ref() == Some(wd)
    }

    /// Drops the previous descriptor and watches the path again. On failure `live` stays `None`.
    fn arm(&mut self) -> io::Result<()> {
        if let Some(stale) = self.live.take() {
            // After `IN_IGNORED` the kernel has already dropped this watch, so the error is expected.
            // After `IN_MOVE_SELF` it removes the watch on the moved folder.
            let _ = self.watches.remove(stale);
        }
        fs::create_dir_all(&self.directory)?;
        self.live = Some(self.watches.add(&self.directory, watch_mask())?);
        Ok(())
    }
}

/// Re-arms the watch, then runs `on_armed`: the events during the gap are lost, so the folder needs a
/// full rescan. A failed attempt schedules one retry after `delay`.
pub(crate) fn rearm(
    shared: &SharedWatch,
    handle: &ReactorHandle,
    on_armed: &Rc<dyn Fn()>,
    delay: Duration,
) {
    let result = shared.borrow_mut().arm();
    match result {
        Ok(()) => on_armed(),
        Err(error) => {
            // A persistent failure (for example an unmounted parent) retries every `delay`; the
            // rate-limited log keeps that to one line per cooldown.
            flamewm_debug::log_limit::emit(
                "desktop.watch_rearm",
                format_args!("desktop: desktop folder watch not re-armed, retrying: {error}"),
            );
            schedule_retry(shared, handle, on_armed, delay);
        }
    }
}

fn schedule_retry(
    shared: &SharedWatch,
    handle: &ReactorHandle,
    on_armed: &Rc<dyn Fn()>,
    delay: Duration,
) {
    let retry_shared = Rc::clone(shared);
    let retry_handle = handle.clone();
    let retry_on_armed = Rc::clone(on_armed);
    let scheduled = handle.register_timer(delay, move || {
        rearm(&retry_shared, &retry_handle, &retry_on_armed, delay);
    });
    if let Err(error) = scheduled {
        flamewm_debug::log_limit::emit(
            "desktop.watch_retry",
            format_args!("desktop: desktop folder watch retry not scheduled: {error}"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_reactor::Reactor;
    use inotify::{EventMask, Inotify};
    use std::cell::Cell;
    use std::ffi::OsString;

    /// A fresh directory under the system temp dir, unique per test and process.
    fn test_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "flamewm-desktop-watch-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("test root");
        root
    }

    /// A watch on `dir`, plus the inotify instance that owns it.
    fn watch_dir(dir: &std::path::Path) -> (Inotify, DesktopWatch) {
        fs::create_dir_all(dir).expect("desktop folder");
        let inotify = Inotify::init().expect("inotify");
        let live = inotify
            .watches()
            .add(dir, watch_mask())
            .expect("watch desktop folder");
        let watch = DesktopWatch::new(inotify.watches(), dir.to_path_buf(), live);
        (inotify, watch)
    }

    /// Names of the events read from `inotify` that came through the live descriptor.
    fn live_names(inotify: &mut Inotify, watch: &DesktopWatch) -> Vec<OsString> {
        let mut buffer = [0_u8; 4096];
        let mut names = Vec::new();
        for event in inotify.read_events(&mut buffer).expect("read events") {
            if watch.is_live(&event.wd) {
                names.push(event.name.map(OsString::from).unwrap_or_default());
            }
        }
        names
    }

    #[test]
    fn removed_folder_is_watched_again_after_rearm() {
        let root = test_root("removed");
        let dir = root.join("Desktop");
        let (mut inotify, mut watch) = watch_dir(&dir);

        fs::remove_dir_all(&dir).expect("remove folder");
        let mut buffer = [0_u8; 4096];
        let mut saw_ignored = false;
        for event in inotify.read_events(&mut buffer).expect("read events") {
            if watch.is_live(&event.wd)
                && event
                    .mask
                    .intersects(EventMask::IGNORED | EventMask::DELETE_SELF)
            {
                saw_ignored = true;
            }
        }
        assert!(
            saw_ignored,
            "removing the folder must invalidate the live watch"
        );

        watch
            .arm()
            .expect("re-arm recreates and watches the folder");
        assert!(watch.live.is_some());

        fs::write(dir.join("new.desktop"), b"[Desktop Entry]\n").expect("write entry");
        let names = live_names(&mut inotify, &watch);
        assert!(
            names.iter().any(|name| name == "new.desktop"),
            "events after re-arm must come through the live watch, got {names:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn failed_rearm_leaves_no_live_watch_and_a_later_rearm_recovers() {
        let root = test_root("blocked");
        let dir = root.join("Desktop");
        let (_inotify, mut watch) = watch_dir(&dir);

        // A regular file where the folder belongs: creating the folder fails.
        fs::remove_dir_all(&dir).expect("remove folder");
        fs::write(&dir, b"not a folder").expect("block path");
        assert!(watch.arm().is_err());
        assert!(watch.live.is_none());

        fs::remove_file(&dir).expect("unblock path");
        watch.arm().expect("re-arm once the path is free");
        assert!(watch.live.is_some());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn descriptor_of_a_moved_folder_is_not_live_after_rearm() {
        let root = test_root("moved");
        let dir = root.join("Desktop");
        let (mut inotify, mut watch) = watch_dir(&dir);
        let old = watch.live.clone().expect("initial watch");

        fs::rename(&dir, root.join("Moved")).expect("move folder");
        // The moved inode keeps reporting under the old descriptor until the re-arm removes it.
        watch
            .arm()
            .expect("re-arm watches the new folder at the path");
        let new = watch.live.clone().expect("live after re-arm");

        assert!(
            !watch.is_live(&old),
            "the moved folder's descriptor must not stay live"
        );
        assert!(watch.is_live(&new));
        fs::write(root.join("Moved").join("moved.desktop"), b"x").expect("write moved entry");
        let mut buffer = [0_u8; 4096];
        for event in inotify.read_events(&mut buffer).expect("read events") {
            if event.wd == old {
                assert!(!watch.is_live(&event.wd));
            }
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn failed_rearm_schedules_a_retry_that_arms_once_the_path_is_free() {
        let root = test_root("retry");
        let dir = root.join("Desktop");
        let (_inotify, watch) = watch_dir(&dir);
        let shared: SharedWatch = Rc::new(RefCell::new(watch));
        let mut reactor = Reactor::new().expect("reactor");
        let handle = reactor.handle();
        let fired = Rc::new(Cell::new(0_u32));
        let on_armed: Rc<dyn Fn()> = {
            let fired = Rc::clone(&fired);
            Rc::new(move || fired.set(fired.get() + 1))
        };

        fs::remove_dir_all(&dir).expect("remove folder");
        fs::write(&dir, b"blocked").expect("block path");
        let delay = Duration::from_millis(1);
        rearm(&shared, &handle, &on_armed, delay);
        assert!(shared.borrow().live.is_none());
        assert_eq!(fired.get(), 0);

        fs::remove_file(&dir).expect("unblock path");
        for _ in 0..200 {
            if fired.get() > 0 {
                break;
            }
            reactor
                .dispatch(Some(Duration::from_millis(5)))
                .expect("dispatch");
        }
        assert_eq!(
            fired.get(),
            1,
            "the retry must re-arm and run on_armed once"
        );
        assert!(shared.borrow().live.is_some());
        let _ = fs::remove_dir_all(&root);
    }
}
