//! A separate, reusable Wi-Fi credential surface. Only masked text reaches the renderer.
use super::*;

const DIALOG_WIDTH: i32 = 380;
const DIALOG_HEIGHT: i32 = 210;

fn dialog_rect(area: flamewm_api::Rect) -> Option<flamewm_api::Rect> {
    if area.width <= 0 || area.height <= 0 {
        return None;
    }
    let width = DIALOG_WIDTH.min(area.width);
    let height = DIALOG_HEIGHT.min(area.height);
    Some(flamewm_api::Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    ))
}

fn dialog_identity(snapshot: &QuickControlSnapshot) -> Option<(u64, u64)> {
    let network = &snapshot.system.network;
    network
        .pending_secret
        .as_ref()
        .map(|request| (request.request_id, network.generation))
}

fn project_dialog(
    runtime: &mut SurfaceRuntime,
    surface: SurfaceHandle,
    snapshot: &QuickControlSnapshot,
    focus: usize,
) -> Result<(), UiBackendError> {
    runtime.set_popup_backdrop(
        surface,
        Some(crate::settings_projection::surface_backdrop_percents(
            &snapshot.settings,
        )),
    )?;
    runtime.with_document(surface, |document| {
        crate::settings_projection::project_menu_background(
            document,
            &snapshot.settings,
            "wifi-dialog",
        )?;
        let network = &snapshot.system.network;
        let pending = network.pending_secret.as_ref();
        document.text_ref(
            "wifi-dialog-title",
            if pending.is_some_and(|p| p.authentication_retry) {
                "Wrong Password"
            } else {
                "Enter Password"
            },
        )?;
        let name = pending
            .and_then(|p| {
                network
                    .access_points
                    .iter()
                    .find(|ap| ap.path == p.access_point_path)
            })
            .map_or("Wi-Fi network", |ap| ap.ssid.as_str());
        document.text_ref("wifi-dialog-name", name)?;
        document.text(
            "wifi-dialog-mask",
            "*".repeat(snapshot.network_secret_masked_len),
        )?;
        document.text_ref(
            "wifi-dialog-error",
            if snapshot.network_secret_error {
                "Could not submit the password. Please try again."
            } else {
                ""
            },
        )?;
        let focus_id = ["wifi-dialog-field", "wifi-dialog-cancel", "wifi-dialog-ok"]
            .get(focus)
            .copied();
        UiDocumentAccess::set_focus_node(document, focus_id)?;
        Ok(())
    })
}

fn open_dialog(
    runtime: &mut SurfaceRuntime,
    dialog: SurfaceHandle,
    rect: flamewm_api::Rect,
    snapshot: &QuickControlSnapshot,
) -> Result<(), UiBackendError> {
    runtime.move_resize(
        dialog,
        rect.x,
        rect.y,
        rect.width as u32,
        rect.height as u32,
    )?;
    project_dialog(runtime, dialog, snapshot, 0)?;
    runtime.mark_full(dialog)?;
    runtime.show(dialog)?;
    runtime.take_keyboard_focus(dialog)?;
    runtime.grab_pointer(dialog)?;
    Ok(())
}

impl HelperSurfaces {
    pub(crate) fn hide_password_dialog(&mut self, runtime: &mut SurfaceRuntime) {
        if self.password_identity.take().is_some() {
            if let Some(surface) = self.password_dialog {
                let _ = runtime.ungrab_pointer(surface);
                let _ = runtime.release_keyboard_focus(surface);
                let _ = runtime.hide_now(surface);
            }
        }
        self.password_focus = 0;
    }
}

/// Reconcile the native surface with the current request. A submitted or cancelled
/// request is hidden immediately; a later request gets a fresh, empty field.
pub(crate) fn sync_password_dialog(
    runtime: &mut SurfaceRuntime,
    surfaces: &mut HelperSurfaces,
    snapshot: &QuickControlSnapshot,
    repaint: bool,
) {
    let identity = dialog_identity(snapshot).filter(|id| {
        surfaces.open == Some(QuickControlKind::Network)
            && surfaces.password_dismissed != Some(*id)
            && snapshot.network_secret_submit_id.is_none()
    });
    if surfaces.password_dismissed != dialog_identity(snapshot) {
        surfaces.password_dismissed = None;
    }
    if surfaces.password_identity != identity {
        surfaces.hide_password_dialog(runtime);
        if let Some(id) = identity {
            let Some(rect) = surfaces.network_work_area.and_then(dialog_rect) else {
                return;
            };
            let dialog = match surfaces.password_dialog {
                Some(surface) => surface,
                None => {
                    match create_surface(runtime, WIFI_PASSWORD_ARTIFACT, WIFI_PASSWORD_TITLE) {
                        Ok(surface) => {
                            surfaces.password_dialog = Some(surface);
                            surface
                        }
                        Err(error) => {
                            flamewm_api::diag_eprintln!(
                                "flamewm-quick-control: Wi-Fi dialog creation failed: {error}"
                            );
                            return;
                        }
                    }
                }
            };
            let popup = surfaces.handle(QuickControlKind::Network);
            if let Some(popup) = popup {
                let _ = runtime.ungrab_pointer(popup);
            }
            surfaces.password_focus = 0;
            match open_dialog(runtime, dialog, rect, snapshot) {
                Ok(()) => surfaces.password_identity = Some(id),
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-quick-control: Wi-Fi dialog open failed: {error:?}"
                    );
                    let _ = runtime.ungrab_pointer(dialog);
                    let _ = runtime.release_keyboard_focus(dialog);
                    let _ = runtime.hide_now(dialog);
                    if let Some(popup) = popup {
                        let _ = runtime.grab_pointer(popup);
                    }
                }
            }
        } else if let Some(popup) = surfaces.open.and_then(|kind| surfaces.handle(kind)) {
            let _ = runtime.grab_pointer(popup);
        }
    } else if repaint && identity.is_some() {
        if let Some(dialog) = surfaces.password_dialog {
            if let Err(error) = project_dialog(runtime, dialog, snapshot, surfaces.password_focus)
                .and_then(|()| runtime.redraw(dialog))
            {
                flamewm_api::diag_eprintln!(
                    "flamewm-quick-control: Wi-Fi dialog repaint failed: {error:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centers_on_the_owning_output_and_clamps_to_small_outputs() {
        let area = flamewm_api::Rect::new(-1920, 40, 1920, 1040);
        assert_eq!(
            dialog_rect(area),
            Some(flamewm_api::Rect::new(-1150, 455, 380, 210))
        );
        assert_eq!(
            dialog_rect(flamewm_api::Rect::new(10, 20, 200, 100)),
            Some(flamewm_api::Rect::new(10, 20, 200, 100))
        );
        assert_eq!(dialog_rect(flamewm_api::Rect::new(0, 0, 0, 10)), None);
    }
}
