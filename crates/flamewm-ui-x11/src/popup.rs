use crate::{SurfaceHandle, SurfaceRuntime, UiBackendError};

#[derive(Debug, Default)]
pub struct PopupState {
    open: Option<SurfaceHandle>,
}

impl PopupState {
    pub fn open(
        &mut self,
        runtime: &mut SurfaceRuntime,
        surface: SurfaceHandle,
    ) -> Result<(), UiBackendError> {
        if self.open == Some(surface) {
            return Ok(());
        }
        if let Some(previous) = self.open {
            runtime.hide(previous)?;
            self.open = None;
        }
        runtime.show(surface)?;
        self.open = Some(surface);
        Ok(())
    }

    pub fn close(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), UiBackendError> {
        let Some(surface) = self.open else {
            return Ok(());
        };
        runtime.hide(surface)?;
        self.open = None;
        Ok(())
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    #[must_use]
    pub fn active(&self) -> Option<SurfaceHandle> {
        self.open
    }
}
