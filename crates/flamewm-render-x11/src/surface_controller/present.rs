use super::*;

/// Single-present stage order for first show: project -> measure ->
/// anchor -> prepare -> paint -> shape -> commit -> present ->
/// map+raise -> grab -> flush. The frame is copied before the map so the first
/// mapped frame is the finished document. Each stage runs at most once per
/// cycle; the cycle owns show/raise/present/grab with no feature redraw.
pub const PRESENT_STAGE_ORDER: [&str; 10] = [
    "project",
    "measure",
    "anchor",
    "prepare",
    "paint",
    "shape",
    "commit",
    "present",
    "map_raise",
    "grab_flush",
];

/// Pure single-cycle recorder for the present operation. X calls stay in
/// the controller methods; this enforces one ordered pass per surface.
#[derive(Debug, Default)]
pub struct PresentCycle {
    done: [bool; 10],
}

impl PresentCycle {
    pub fn new() -> Self {
        Self { done: [false; 10] }
    }

    /// Advance exactly one stage in order. Rejects skips, repeats, and
    /// unknown stage names so a frame can never double-present.
    pub fn advance(&mut self, stage: &str) -> Result<(), String> {
        let index = PRESENT_STAGE_ORDER
            .iter()
            .position(|known| *known == stage)
            .ok_or_else(|| format!("unknown present stage {stage}"))?;
        if self.done[index] {
            return Err(format!("present stage {stage} already ran this cycle"));
        }
        if (0..index).any(|earlier| !self.done[earlier]) {
            return Err(format!("present stage {stage} ran out of order"));
        }
        self.done[index] = true;
        Ok(())
    }

    pub fn run_full_cycle(&mut self) -> Result<(), String> {
        for stage in PRESENT_STAGE_ORDER {
            self.advance(stage)?;
        }
        Ok(())
    }

    pub fn is_complete(&self) -> bool {
        self.done.iter().all(|done| *done)
    }
}

impl SurfaceController {
    /// Re-latches one Full frame for every surface whose live window backdrop stayed stale while
    /// game mode paused capture. The paused paint path leaves `stale` set without repainting, and
    /// `redraw_if_dirty` skips clean surfaces, so the exit edge needs this explicit damage: without
    /// it translucent windows keep their pre-game backdrop until unrelated damage arrives.
    pub fn resume_stale_backdrops(&mut self) {
        for instance in self.surfaces.values_mut() {
            if instance
                .app
                .window_backdrop
                .as_ref()
                .is_some_and(|state| state.stale)
            {
                instance.app.mark_dirty(SurfaceDamage::Full);
            }
        }
    }

    pub fn redraw(&mut self, id: SurfaceId) -> Result<(), String> {
        let _guard = flamewm_profiler::start("render.present");
        let flight = self.slides.kind(id.get());
        let dock = self.dock_rect();
        let instance = self.instance_mut(id)?;
        // Dirty-gated: a mutation that left the document and its damage unchanged paints nothing
        // and presents nothing. Otherwise every reconcile at idle commits an identical frame.
        let result = unsafe {
            instance
                .app
                .redraw_if_dirty(&mut instance.document)
                .inspect_err(|_| mark_x_error_seen())
        };
        if let Ok(painted) = result {
            if let Some(active) = flight.filter(|_| instance.overlay.is_none() && instance.shown) {
                Self::refresh_moving_mask(instance, dock, active.edge);
            }
            if painted {
                flamewm_profiler::record_present();
            }
        }
        result.map(|_| ())
    }

    pub fn redraw_dirty(&mut self) -> Result<(), String> {
        let _guard = flamewm_profiler::start("render.present");
        // Idle reactor turns call this with nothing to paint: return before
        // scanning for the dock rect. The loop would be empty.
        if self.surfaces.is_empty() {
            return Ok(());
        }
        // The dock rect clips only an active slide, and a redraw never starts or resizes one. It is
        // resolved once for the batch, and only while a transition runs: the idle path scans nothing.
        let dock = if self.slides.is_empty() {
            None
        } else {
            self.dock_rect()
        };
        // Iterates the map in place, so no id Vec is built. Splitting the borrow lets the loop hold
        // the surfaces while it reads the timeline; `dock` was resolved above, before the loop.
        let slides = &self.slides;
        for (id, instance) in self.surfaces.iter_mut() {
            let flight = slides.kind(id.get());
            // SAFETY: instance owns a live display + app resources.
            let painted = unsafe {
                instance
                    .app
                    .redraw_if_dirty(&mut instance.document)
                    .inspect_err(|_| mark_x_error_seen())?
            };
            if painted {
                // SAFETY: display/window live; mask follows repaint. Active
                // native slide owns the clipping region, not the redraw.
                if let Some(active) =
                    flight.filter(|_| instance.shown && instance.overlay.is_none())
                {
                    Self::refresh_moving_mask(instance, dock, active.edge);
                } else {
                    unsafe { instance.app.refresh_shape_mask(&instance.document) };
                }
                flamewm_profiler::record_present();
            }
        }
        Ok(())
    }
}
