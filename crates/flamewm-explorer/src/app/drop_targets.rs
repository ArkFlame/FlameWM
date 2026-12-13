use super::super::*;
use super::scroll::spawn_frame_ticker;
use flamewm_explorer::dropzone::{self, DropZone, SPRING_OPEN_DELAY};
use std::io::Write;

impl ExplorerApp {
    /// Rebuilds the sidebar and breadcrumb drop boxes from the layout engine. Called once per pointer
    /// event while a row drag is active, so a sidebar that scrolled or a path that grew is hit correctly.
    /// Boxes that the template hides (no layout box) produce no zone.
    pub(crate) fn refresh_drop_zones(&mut self, doc: &impl UiDocumentAccess) {
        let viewport = self.window;
        self.drop_zones.clear();
        for (slot, row) in sidebar_rows(&self.places)
            .iter()
            .enumerate()
            .take(SIDEBAR_SLOTS)
        {
            let SidebarRow::Place(index) = row else {
                continue;
            };
            let Some(place) = self.places.get(*index) else {
                continue;
            };
            // An unmounted device has no folder to drop into; its row offers only the mount button.
            if place.path.as_os_str().is_empty() || !place.mounted() {
                continue;
            }
            if let Some(rect) = doc.layout_box(&format!("place-{slot}"), viewport) {
                self.drop_zones.push(DropZone {
                    rect,
                    path: place.path.clone(),
                });
            }
        }
        for (slot, (_, path)) in breadcrumbs(self.model.tab().path())
            .iter()
            .enumerate()
            .take(BREADCRUMB_SLOTS)
        {
            if let Some(rect) = doc.layout_box(&format!("breadcrumb-{slot}"), viewport) {
                self.drop_zones.push(DropZone {
                    rect,
                    path: path.clone(),
                });
            }
        }
    }

    /// Folder a row drag would drop into at `(x, y)`: a folder row in the list, else a sidebar place or breadcrumb.
    pub(crate) fn drop_target_at(&self, x: f32, y: f32) -> Option<PathBuf> {
        self.folder_at(x, y)
            .or_else(|| dropzone::zone_at(&self.drop_zones, x, y).map(Path::to_path_buf))
    }

    /// Files a row drag carries: the snapshot taken when a spring-loaded folder first opened, else the
    /// current selection rule.
    pub(crate) fn drag_files(&self, drag: &RowDrag) -> Vec<PathBuf> {
        drag.sources
            .clone()
            .unwrap_or_else(|| self.dragged_sources(&drag.source))
    }

    /// The pointer moved to `target`. Starts the spring-open timer when the folder under it changed.
    /// Remote folders are never opened by a hover (opening one clears the drag), and the folder already
    /// shown is not "opened" again.
    pub(crate) fn spring_hover(&mut self, target: Option<PathBuf>) {
        let target = target
            .filter(|path| !remote::is_remote(path) && path.as_path() != self.model.tab().path());
        if let Some(generation) = self.spring.hover(target.as_deref(), Instant::now()) {
            self.arm_spring(generation);
        }
    }

    /// One-shot timer on the shared ticker: after `SPRING_OPEN_DELAY` it posts `SpringLoadDue` and
    /// wakes the event loop. A superseded timer still posts, but its generation is stale and ignored.
    fn arm_spring(&self, generation: u64) {
        let Some((tx, wake)) = self
            .events
            .as_ref()
            .and_then(|(tx, wake)| Some((tx.clone(), wake.try_clone().ok()?)))
        else {
            return;
        };
        let ticker = spawn_frame_ticker(SPRING_OPEN_DELAY, move || {
            if tx.send(WorkerResult::SpringLoadDue { generation }).is_ok()
                && let Ok(mut wake) = wake.try_clone()
            {
                let _ = wake.write_all(&[1]);
            }
            false
        });
        // The ticker thread exits after its single tick; dropping the sender here is fine.
        let _ = ticker.send(());
    }

    /// The open timer fired. Opens the folder only while the same drag is still over it; the drag
    /// stays alive across the navigation so the drop lands in the folder the user reached.
    pub(crate) fn spring_due(&mut self, generation: u64) {
        let Some(folder) = self.spring.due(generation, Instant::now()) else {
            return;
        };
        if !self.row_drag.as_ref().is_some_and(|drag| drag.dragging) {
            return;
        }
        // Freeze the dragged files while the folder being left still lists them.
        if let Some(source) = self
            .row_drag
            .as_ref()
            .filter(|drag| drag.sources.is_none())
            .map(|drag| drag.source.clone())
        {
            let sources = self.dragged_sources(&source);
            if let Some(drag) = self.row_drag.as_mut() {
                drag.sources = Some(sources);
            }
        }
        let name = folder.file_name().map_or_else(
            || folder.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        self.model.status = format!("Opened {name} for the drop");
        self.navigate(folder);
    }
}
