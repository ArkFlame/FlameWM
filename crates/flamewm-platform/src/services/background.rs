use flamewm_api::background::BackgroundState;
use flamewm_api::ports::BackgroundPort;
use flamewm_api::{ErrorCode, FlameError, FlameResult};

/// Longest wallpaper path, in bytes, the service accepts (Linux `PATH_MAX`).
const MAX_WALLPAPER_PATH_BYTES: usize = 4096;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackgroundService {
    current: Option<BackgroundState>,
    revision: u64,
}

impl BackgroundService {
    #[must_use]
    pub fn current(&self) -> Option<&BackgroundState> {
        self.current.as_ref()
    }

    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub fn apply<P: BackgroundPort>(
        &mut self,
        port: &mut P,
        state: BackgroundState,
    ) -> FlameResult<()> {
        if state.wallpaper_path.trim().is_empty() {
            return Err(FlameError::new(
                ErrorCode::InvalidArgument,
                "wallpaper path is empty",
            ));
        }
        // A real file path never exceeds PATH_MAX and never holds NUL; the value is projected into
        // the persisted background state and re-read by the desktop on every reload.
        if state.wallpaper_path.len() > MAX_WALLPAPER_PATH_BYTES
            || state.wallpaper_path.contains('\0')
        {
            return Err(FlameError::new(
                ErrorCode::InvalidArgument,
                "wallpaper path is not a valid file path",
            ));
        }
        if self.current.as_ref() == Some(&state) {
            return Ok(());
        }
        port.project_background(&state)?;
        port.reload_background()?;
        self.current = Some(state);
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use flamewm_api::background::WallpaperFit;

    use super::*;

    #[derive(Default)]
    struct CountingPort {
        projected: usize,
        reloaded: usize,
    }

    impl BackgroundPort for CountingPort {
        fn project_background(&mut self, _: &BackgroundState) -> FlameResult<()> {
            self.projected += 1;
            Ok(())
        }
        fn reload_background(&mut self) -> FlameResult<()> {
            self.reloaded += 1;
            Ok(())
        }
    }

    fn state(path: &str) -> BackgroundState {
        BackgroundState {
            wallpaper_path: path.to_owned(),
            fit: WallpaperFit::Fill,
            show_flamewm_mark: false,
        }
    }

    #[test]
    fn revision_moves_only_when_the_applied_state_changes() {
        let mut service = BackgroundService::default();
        let mut port = CountingPort::default();
        service.apply(&mut port, state("/a.png")).expect("apply");
        assert_eq!(service.revision(), 1);
        service
            .apply(&mut port, state("/a.png"))
            .expect("same state");
        assert_eq!(service.revision(), 1, "an identical state is not a change");
        assert_eq!(
            (port.projected, port.reloaded),
            (1, 1),
            "no port work on a no-op"
        );
        service
            .apply(&mut port, state("/b.png"))
            .expect("new state");
        assert_eq!(service.revision(), 2);
    }

    #[test]
    fn empty_wallpaper_is_rejected_without_revision_or_port_work() {
        let mut service = BackgroundService::default();
        let mut port = CountingPort::default();
        assert!(service.apply(&mut port, state("   ")).is_err());
        assert_eq!(service.revision(), 0);
        assert_eq!((port.projected, port.reloaded), (0, 0));
    }
}
