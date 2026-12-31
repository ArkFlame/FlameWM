//! Taskbar hover tooltips: the task button under the pointer, its show delay, and the card above
//! the panel. The card is a passthrough overlay, so it never takes pointer input or focus.

use std::time::Instant;

use flamewm_api::{OutputId, Rect};
use flamewm_ui_x11::{SurfaceHandle, SurfaceRuntime, UiDocumentAccess};

use super::ShellLoop;
use crate::entry::settings_projection::{apply_surface_glass, surface_backdrop_percents};
use crate::runtime::{create_taskbar_tip_surface, panel_ui_scale, retained_source_rect};
use crate::taskbar::hover_preview::card_text;
use crate::taskbar::tooltip::{self, TipHover, TipStep};

/// Hover state, the panel the pointer is on, and the card that is up.
#[derive(Default)]
pub(crate) struct TaskbarTipStage {
    hover: TipHover,
    /// Panel surface and its output while a task button is hovered.
    panel: Option<(SurfaceHandle, OutputId)>,
    /// The overlay surface. Created on the first show and kept for later shows.
    surface: Option<SurfaceHandle>,
    /// The card on screen; `None` while it is hidden.
    shown: Option<ShownTip>,
}

/// One visible card: its button, the full tooltip text, and its device rect.
struct ShownTip {
    slot: usize,
    text: String,
    rect: Rect,
    window: Option<flamewm_api::WindowRef>,
    /// Card height in CSS px; taller once the picture is in.
    height: i32,
}

impl TaskbarTipStage {
    /// The next instant the shell must tick for, if a show or a hide is pending.
    pub(crate) fn wake_at(&self) -> Option<Instant> {
        self.hover.wake_at()
    }
}

impl ShellLoop {
    /// Hover on task button `slot` of `panel`. Enter starts the show delay; leave lets a shown card
    /// linger for a moment, so a move onto a neighbour reads as one hover.
    pub(crate) fn route_task_tip_hover(
        &mut self,
        runtime: &mut SurfaceRuntime,
        panel: SurfaceHandle,
        slot: usize,
        inside: bool,
        now: Instant,
    ) {
        // Motion over the same button repeats this hover; only a changed deadline needs a wake.
        let wake_before = self.taskbar_tip.wake_at();
        if !inside {
            self.taskbar_tip.hover.leave(slot, now);
        } else if self.task_drag.is_some() {
            self.dismiss_taskbar_tip(runtime);
        } else if let Some(output) = self.surfaces.input_output(panel) {
            self.taskbar_tip.panel = Some((panel, output));
            self.taskbar_tip.hover.enter(slot, now);
        }
        if self.taskbar_tip.wake_at() != wake_before {
            self.publish_wake(now);
        }
    }

    /// Press, drag start or a lost pointer: the card goes, and no show follows until the pointer
    /// re-enters a button.
    pub(crate) fn dismiss_taskbar_tip(&mut self, runtime: &mut SurfaceRuntime) {
        self.taskbar_tip.hover.dismiss();
        self.hide_taskbar_tip(runtime);
    }

    /// Steps the hover timers on the shell tick, and keeps a shown card in step with its button.
    pub(crate) fn tick_taskbar_tip(&mut self, runtime: &mut SurfaceRuntime, now: Instant) {
        if self.task_drag.is_some() {
            self.dismiss_taskbar_tip(runtime);
            return;
        }
        match self.taskbar_tip.hover.poll(now) {
            TipStep::Idle => self.refresh_taskbar_tip(runtime),
            TipStep::Show(slot) => self.show_taskbar_tip(runtime, slot),
            TipStep::Hide => self.hide_taskbar_tip(runtime),
        }
    }

    fn hide_taskbar_tip(&mut self, runtime: &mut SurfaceRuntime) {
        if self.taskbar_tip.shown.take().is_none() {
            return;
        }
        if let Some(surface) = self.taskbar_tip.surface {
            let _ = runtime.hide(surface);
        }
    }

    /// Puts the card for `slot` on screen above or below its panel, with the current text.
    fn show_taskbar_tip(&mut self, runtime: &mut SurfaceRuntime, slot: usize) {
        let Some((panel, output)) = self.taskbar_tip.panel.clone() else {
            self.dismiss_taskbar_tip(runtime);
            return;
        };
        let text = self.shell.task_tooltip_for_slot_on_output(slot, &output);
        let placed = self.task_tip_rect(runtime, panel, &output, slot, tooltip::CARD_HEIGHT);
        let (Some(text), Some((rect, scale))) = (text, placed) else {
            self.dismiss_taskbar_tip(runtime);
            return;
        };
        let Some(surface) = self.ensure_taskbar_tip_surface(runtime, rect) else {
            self.dismiss_taskbar_tip(runtime);
            return;
        };
        // The card document is laid out in CSS px; the rect above is device px at this scale.
        if let Err(error) = runtime.apply_output_scale(surface, scale) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: taskbar tip scale failed (nonfatal): {error:?}"
            );
            self.dismiss_taskbar_tip(runtime);
            return;
        }
        let _ = runtime.move_resize(
            surface,
            rect.x,
            rect.y,
            rect.width.max(1) as u32,
            rect.height.max(1) as u32,
        );
        let card = card_text(&text);
        let settings = self.settings_cache.as_ref();
        let outcome = runtime.with_document(surface, |document| {
            if let Some(settings) = settings {
                apply_surface_glass(document, settings, "taskbar-tip")?;
            }
            document.text("taskbar-tip-text", card)?;
            document.visible("taskbar-tip-preview", false)?;
            Ok(())
        });
        if let Err(error) = outcome {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: taskbar tip text failed (nonfatal): {error:?}"
            );
            self.dismiss_taskbar_tip(runtime);
            return;
        }
        let _ = runtime.show(surface);
        let _ = runtime.redraw(surface);
        let window = self.shell.task_window_for_slot_on_output(slot, &output);
        self.shell.tip_preview = None;
        if let Some(window) = window {
            self.submit(flamewm_control_core::ControlRequest::RequestWindowPreview(
                window,
            ));
        }
        self.taskbar_tip.shown = Some(ShownTip {
            slot,
            text,
            rect,
            window,
            height: tooltip::CARD_HEIGHT,
        });
    }

    /// A shown card follows its button. Changed text is written in place. A moved card is shown
    /// again. A card whose button, panel or output is gone is dismissed.
    fn refresh_taskbar_tip(&mut self, runtime: &mut SurfaceRuntime) {
        let Some(shown) = self.taskbar_tip.shown.as_ref() else {
            return;
        };
        let slot = shown.slot;
        let (Some(surface), Some((panel, output))) =
            (self.taskbar_tip.surface, self.taskbar_tip.panel.clone())
        else {
            self.dismiss_taskbar_tip(runtime);
            return;
        };
        let text = self.shell.task_tooltip_for_slot_on_output(slot, &output);
        let height = shown.height;
        let placed = self.task_tip_rect(runtime, panel, &output, slot, height);
        let (Some(text), Some((rect, _))) = (text, placed) else {
            self.dismiss_taskbar_tip(runtime);
            return;
        };
        let Some(shown) = self.taskbar_tip.shown.as_mut() else {
            return;
        };
        if rect != shown.rect {
            self.show_taskbar_tip(runtime, slot);
            return;
        }
        if text != shown.text {
            let card = card_text(&text);
            let _ =
                runtime.with_document(surface, |document| document.text("taskbar-tip-text", card));
            shown.text = text;
        }
        self.apply_tip_preview(runtime, surface, panel, &output, slot);
    }

    /// Grows the card and paints the picture once it arrives for the hovered window.
    fn apply_tip_preview(
        &mut self,
        runtime: &mut SurfaceRuntime,
        surface: SurfaceHandle,
        panel: SurfaceHandle,
        output: &OutputId,
        slot: usize,
    ) {
        let Some(window) = self
            .taskbar_tip
            .shown
            .as_ref()
            .filter(|shown| shown.height == tooltip::CARD_HEIGHT)
            .and_then(|shown| shown.window)
        else {
            return;
        };
        if self.shell.tip_preview.as_ref().map(|(id, _)| *id) != Some(window.id) {
            return;
        }
        let Some((_, picture)) = self.shell.tip_preview.take() else {
            return;
        };
        let height = picture.height as i32 + tooltip::CARD_PREVIEW_CHROME;
        let Some((rect, _)) = self.task_tip_rect(runtime, panel, output, slot, height) else {
            return;
        };
        let _ = runtime.move_resize(
            surface,
            rect.x,
            rect.y,
            rect.width.max(1) as u32,
            rect.height.max(1) as u32,
        );
        let outcome = runtime.with_document(surface, |document| {
            document.image_rgba8_shared(
                "taskbar-tip-preview",
                picture.source(),
                picture.width,
                picture.height,
                std::sync::Arc::clone(&picture.pixels),
            )?;
            document.size(
                "taskbar-tip-preview",
                picture.width as f32,
                picture.height as f32,
            )?;
            document.visible("taskbar-tip-preview", true)
        });
        if let Err(error) = outcome {
            flamewm_api::diag_eprintln!("flamewm-shell: taskbar tip preview failed: {error:?}");
            return;
        }
        let _ = runtime.redraw(surface);
        if let Some(shown) = self.taskbar_tip.shown.as_mut() {
            shown.rect = rect;
            shown.height = height;
        }
    }

    /// The overlay surface, created hidden on first use. Its popup backdrop is set before the
    /// first show, as the surface runtime requires.
    fn ensure_taskbar_tip_surface(
        &mut self,
        runtime: &mut SurfaceRuntime,
        rect: Rect,
    ) -> Option<SurfaceHandle> {
        if let Some(surface) = self.taskbar_tip.surface {
            return Some(surface);
        }
        let size = (rect.width.max(1) as u32, rect.height.max(1) as u32);
        let surface = match create_taskbar_tip_surface(runtime, (rect.x, rect.y, size.0, size.1)) {
            Ok(surface) => surface,
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-shell: taskbar tip create failed: {error}");
                return None;
            }
        };
        if let Some(settings) = self.settings_cache.as_ref() {
            let percents = surface_backdrop_percents(settings);
            if let Err(error) = runtime.set_popup_backdrop(surface, Some(percents)) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: taskbar tip backdrop failed (nonfatal): {error:?}"
                );
            }
        }
        self.taskbar_tip.surface = Some(surface);
        Some(surface)
    }

    /// Card rect (device px) and UI scale for task button `slot` of `panel`. `None` when the panel
    /// is hidden, the button has no retained layout yet, or the output is gone.
    fn task_tip_rect(
        &self,
        runtime: &SurfaceRuntime,
        panel: SurfaceHandle,
        output: &OutputId,
        slot: usize,
        height: i32,
    ) -> Option<(Rect, f32)> {
        let snapshot = self.shell.snapshot();
        let placement = snapshot
            .panels
            .panels
            .iter()
            .find(|candidate| &candidate.output == output)?;
        if !placement.visible {
            return None;
        }
        let button = retained_source_rect(runtime, panel, &format!("task-slot-{}", slot + 1))?;
        let strip = retained_source_rect(runtime, panel, "task-slots").unwrap_or(button);
        let display = snapshot
            .displays
            .outputs
            .iter()
            .find(|candidate| &candidate.id == output)?;
        let scale = panel_ui_scale(crate::runtime::x_px_scale_percent(
            display.shell_scale_percent,
        ));
        // `move_resize` takes logical px, so the card is sized at `logical_per_css` (the document
        // scale over the device factor). `button`, `strip` and `screen` are all logical (retained rects are converted).
        let size_scale = crate::runtime::logical_per_css(crate::runtime::x_px_scale_percent(
            display.shell_scale_percent,
        ));
        let screen = display.geometry;
        let rect = tooltip::card_rect(button, strip, placement.edge, screen, size_scale, height);
        Some((rect, scale))
    }
}
