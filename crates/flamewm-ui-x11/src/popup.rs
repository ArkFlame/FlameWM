use crate::{SurfaceHandle, SurfaceRuntime, UiBackendError};

/// The surface operations one popup slot needs. [`SurfaceRuntime`] implements it; the trait lets the
/// slot's state machine run in tests without an X server.
pub trait PopupHost {
    /// Handle type the host hands out for its surfaces.
    type Surface: Copy + Eq;

    fn show_popup(&mut self, surface: Self::Surface) -> Result<(), UiBackendError>;
    fn hide_popup(&mut self, surface: Self::Surface) -> Result<(), UiBackendError>;
    /// False once the controller no longer holds the surface (for example, its window was destroyed).
    fn popup_alive(&self, surface: Self::Surface) -> bool;
}

impl PopupHost for SurfaceRuntime {
    type Surface = SurfaceHandle;

    fn show_popup(&mut self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        self.show(surface)
    }

    fn hide_popup(&mut self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        self.hide(surface)
    }

    fn popup_alive(&self, surface: SurfaceHandle) -> bool {
        self.surface_role(surface).is_ok()
    }
}

/// The popup a host has open. A popup the controller destroyed is dropped from the slot on the next
/// call: a hide on a dead surface fails on every retry, which would wedge the slot.
#[derive(Debug)]
pub struct PopupState<S = SurfaceHandle> {
    open: Option<S>,
}

impl<S> Default for PopupState<S> {
    fn default() -> Self {
        Self { open: None }
    }
}

impl<S: Copy + Eq> PopupState<S> {
    /// Shows `surface`, hiding the open popup first when it differs. Re-opening the open popup is a
    /// no-op while the controller still holds it.
    pub fn open<H: PopupHost<Surface = S>>(
        &mut self,
        runtime: &mut H,
        surface: S,
    ) -> Result<(), UiBackendError> {
        self.resync(&*runtime);
        if let Some(previous) = self.open {
            if previous == surface {
                return Ok(());
            }
            runtime.hide_popup(previous)?;
            self.open = None;
        }
        runtime.show_popup(surface)?;
        self.open = Some(surface);
        Ok(())
    }

    /// Hides the open popup, if any. A destroyed popup is forgotten without a hide.
    pub fn close<H: PopupHost<Surface = S>>(
        &mut self,
        runtime: &mut H,
    ) -> Result<(), UiBackendError> {
        self.resync(&*runtime);
        let Some(surface) = self.open else {
            return Ok(());
        };
        runtime.hide_popup(surface)?;
        self.open = None;
        Ok(())
    }

    /// Drops the recorded popup when the host no longer holds its surface. `open` and `close` call
    /// it; call it before reading [`Self::is_open`] or [`Self::active`] after a batch of events.
    pub fn resync<H: PopupHost<Surface = S>>(&mut self, runtime: &H) {
        if self
            .open
            .is_some_and(|surface| !runtime.popup_alive(surface))
        {
            self.open = None;
        }
    }

    #[must_use]
    pub fn active(&self) -> Option<S> {
        self.open
    }
}

impl<S> PopupState<S> {
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fake host: `live` holds the surfaces the controller still knows; every call is logged.
    #[derive(Default)]
    struct Host {
        live: Vec<u32>,
        shown: Vec<u32>,
        hidden: Vec<u32>,
        refuse_hide: bool,
    }

    impl Host {
        fn with_live(live: &[u32]) -> Self {
            Self {
                live: live.to_vec(),
                ..Self::default()
            }
        }

        /// The controller drops a surface on its own, as after a server-side window destroy.
        fn destroy(&mut self, surface: u32) {
            self.live.retain(|&live| live != surface);
        }
    }

    impl PopupHost for Host {
        type Surface = u32;

        fn show_popup(&mut self, surface: u32) -> Result<(), UiBackendError> {
            if !self.live.contains(&surface) {
                return Err(UiBackendError::Renderer(format!(
                    "unknown surface {surface}"
                )));
            }
            self.shown.push(surface);
            Ok(())
        }

        fn hide_popup(&mut self, surface: u32) -> Result<(), UiBackendError> {
            if self.refuse_hide || !self.live.contains(&surface) {
                return Err(UiBackendError::Renderer(format!("cannot hide {surface}")));
            }
            self.hidden.push(surface);
            Ok(())
        }

        fn popup_alive(&self, surface: u32) -> bool {
            self.live.contains(&surface)
        }
    }

    #[test]
    fn opening_shows_the_surface_and_records_it() {
        let mut host = Host::with_live(&[1]);
        let mut popup = PopupState::<u32>::default();
        popup.open(&mut host, 1).unwrap();
        assert_eq!(host.shown, vec![1]);
        assert!(popup.is_open());
        assert_eq!(popup.active(), Some(1));
    }

    #[test]
    fn reopening_the_open_popup_is_a_no_op() {
        let mut host = Host::with_live(&[1]);
        let mut popup = PopupState::<u32>::default();
        popup.open(&mut host, 1).unwrap();
        popup.open(&mut host, 1).unwrap();
        assert_eq!(host.shown, vec![1]);
        assert_eq!(host.hidden.len(), 0);
    }

    #[test]
    fn switching_hides_the_previous_popup_first() {
        let mut host = Host::with_live(&[1, 2]);
        let mut popup = PopupState::<u32>::default();
        popup.open(&mut host, 1).unwrap();
        popup.open(&mut host, 2).unwrap();
        assert_eq!(host.hidden, vec![1]);
        assert_eq!(host.shown, vec![1, 2]);
        assert_eq!(popup.active(), Some(2));
    }

    #[test]
    fn a_destroyed_popup_does_not_wedge_the_slot() {
        let mut host = Host::with_live(&[1, 2]);
        let mut popup = PopupState::<u32>::default();
        popup.open(&mut host, 1).unwrap();
        host.destroy(1);
        popup.open(&mut host, 2).expect("the next popup must open");
        assert!(host.hidden.is_empty(), "a dead popup is not hidden");
        assert_eq!(host.shown, vec![1, 2]);
        assert_eq!(popup.active(), Some(2));
    }

    #[test]
    fn closing_a_destroyed_popup_clears_the_slot() {
        let mut host = Host::with_live(&[1]);
        let mut popup = PopupState::<u32>::default();
        popup.open(&mut host, 1).unwrap();
        host.destroy(1);
        popup
            .close(&mut host)
            .expect("closing a dead popup succeeds");
        assert!(!popup.is_open());
        assert_eq!(host.hidden.len(), 0);
    }

    #[test]
    fn resync_drops_a_destroyed_popup_without_a_hide() {
        let mut host = Host::with_live(&[1]);
        let mut popup = PopupState::<u32>::default();
        popup.open(&mut host, 1).unwrap();
        host.destroy(1);
        popup.resync(&host);
        assert!(!popup.is_open());
        assert_eq!(popup.active(), None);
    }

    #[test]
    fn a_refused_hide_keeps_the_previous_popup_recorded() {
        let mut host = Host::with_live(&[1, 2]);
        let mut popup = PopupState::<u32>::default();
        popup.open(&mut host, 1).unwrap();
        host.refuse_hide = true;
        assert!(popup.open(&mut host, 2).is_err());
        assert_eq!(popup.active(), Some(1));
        assert_eq!(host.shown, vec![1]);
    }

    #[test]
    fn reopening_a_destroyed_popup_reports_the_failed_show() {
        let mut host = Host::with_live(&[1]);
        let mut popup = PopupState::<u32>::default();
        popup.open(&mut host, 1).unwrap();
        host.destroy(1);
        assert!(popup.open(&mut host, 1).is_err());
        assert!(!popup.is_open());
    }
}
