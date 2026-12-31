//! A separate, reusable Wi-Fi credential surface. Only masked text reaches the renderer.
use super::*;

const DIALOG_WIDTH: i32 = 380;
const DIALOG_HEIGHT: i32 = 210;
/// The hidden-network dialog adds the name row and its gap: 38 + 10 logical px.
const HIDDEN_DIALOG_HEIGHT: i32 = DIALOG_HEIGHT + 48;
/// Longest hidden-network name in bytes, the 802.11 SSID limit.
const MAX_HIDDEN_SSID_BYTES: usize = 32;
/// Identity of the hidden-network dialog. `NetworkManager` secret requests start at 1, so 0 is free.
const HIDDEN_JOIN_REQUEST: u64 = 0;

/// Tab stops of the dialog. A secret prompt has the password field, Cancel and OK; the
/// hidden-network dialog puts its name field in front.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PasswordStop {
    Ssid,
    Secret,
    Cancel,
    Submit,
}

static SECRET_STOPS: [PasswordStop; 3] = [
    PasswordStop::Secret,
    PasswordStop::Cancel,
    PasswordStop::Submit,
];
static HIDDEN_STOPS: [PasswordStop; 4] = [
    PasswordStop::Ssid,
    PasswordStop::Secret,
    PasswordStop::Cancel,
    PasswordStop::Submit,
];

pub(crate) fn password_stops(hidden: bool) -> &'static [PasswordStop] {
    if hidden {
        &HIDDEN_STOPS[..]
    } else {
        &SECRET_STOPS[..]
    }
}

/// The stop at `focus`; an out-of-range index falls back to the password field.
pub(crate) fn password_stop(hidden: bool, focus: usize) -> PasswordStop {
    password_stops(hidden)
        .get(focus)
        .copied()
        .unwrap_or(PasswordStop::Secret)
}

/// Index of `stop` in this mode's stops. A stop the mode lacks maps to the first stop.
pub(crate) fn password_stop_index(hidden: bool, stop: PasswordStop) -> usize {
    password_stops(hidden)
        .iter()
        .position(|candidate| *candidate == stop)
        .unwrap_or(0)
}

/// True while the hidden-network dialog owns the surface. A pending `NetworkManager` secret request
/// takes precedence: its prompt is the one the user must answer first.
pub(crate) fn hidden_join_active(snapshot: &QuickControlSnapshot) -> bool {
    snapshot.network_hidden_join && snapshot.system.network.pending_secret.is_none()
}

/// Appends typed text to the hidden-network name while the total stays within 32 bytes. Only whole
/// characters are taken. Returns whether anything was appended.
pub(crate) fn push_hidden_ssid(snapshot: &mut QuickControlSnapshot, text: &str) -> bool {
    let room = MAX_HIDDEN_SSID_BYTES.saturating_sub(snapshot.network_hidden_ssid.len());
    let end = text
        .char_indices()
        .map(|(index, ch)| index + ch.len_utf8())
        .take_while(|end| *end <= room)
        .last()
        .unwrap_or(0);
    if end == 0 {
        return false;
    }
    snapshot.network_hidden_ssid.push_str(&text[..end]);
    true
}

/// Opens the hidden-network dialog from the Wi-Fi popup with empty name and password drafts.
pub(crate) fn open_hidden_join(snapshot: &mut QuickControlSnapshot) {
    close_hidden_join(snapshot);
    snapshot.network_hidden_join = true;
}

/// Closes the hidden-network dialog and wipes its password draft.
pub(crate) fn close_hidden_join(snapshot: &mut QuickControlSnapshot) {
    snapshot.network_hidden_join = false;
    snapshot.network_hidden_ssid.clear();
    snapshot.network_secret.clear();
    snapshot.network_secret_masked_len = 0;
    snapshot.network_secret_error = false;
}

/// Sends the hidden-network join with the typed name and optional password. An empty or oversized
/// name keeps the dialog open with an error. A join that the backend refuses is reported on the
/// popup's action line, so the dialog closes once the request is queued.
pub(crate) fn submit_hidden_join(
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
) {
    let name = snapshot.network_hidden_ssid.as_str();
    if name.is_empty() || name.len() > MAX_HIDDEN_SSID_BYTES {
        snapshot.network_secret_error = true;
        return;
    }
    let password = snapshot.network_secret.as_str();
    let secret = (!password.is_empty()).then(|| password.to_owned());
    let request = ControlRequest::SystemAction {
        action: flamewm_api::system::SystemAction::JoinHiddenWifi {
            ssid: name.to_owned(),
            secret,
            generation: snapshot.system.network.generation,
        },
        expected_revision: snapshot.system.revision,
    };
    close_hidden_join(snapshot);
    snapshot.network_action_error = None;
    crate::control_actions::enqueue_network_action(dispatcher, "Join", request);
}

/// Logical dialog rect centred on `area` (logical px). `logical_per_css` is the logical px per CSS
/// px of the dialog's document, so the design size scales with the output like every other shell
/// surface without a second device-factor multiply.
fn dialog_rect(
    area: flamewm_api::Rect,
    logical_per_css: f32,
    design_height: i32,
) -> Option<flamewm_api::Rect> {
    if area.width <= 0 || area.height <= 0 {
        return None;
    }
    let width = ((DIALOG_WIDTH as f32 * logical_per_css).round() as i32).min(area.width);
    let height = ((design_height as f32 * logical_per_css).round() as i32).min(area.height);
    Some(flamewm_api::Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    ))
}

fn dialog_identity(snapshot: &QuickControlSnapshot) -> Option<(u64, u64)> {
    let network = &snapshot.system.network;
    if let Some(request) = network.pending_secret.as_ref() {
        return Some((request.request_id, network.generation));
    }
    hidden_join_active(snapshot).then_some((HIDDEN_JOIN_REQUEST, network.generation))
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
    let hidden = hidden_join_active(snapshot);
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
            if hidden {
                "Join Hidden Network"
            } else if pending.is_some_and(|p| p.authentication_retry) {
                "Wrong Password"
            } else {
                "Enter Password"
            },
        )?;
        let name = if hidden {
            "Hidden network"
        } else {
            pending
                .and_then(|p| {
                    network
                        .access_points
                        .iter()
                        .find(|ap| ap.path == p.access_point_path)
                })
                .map_or("Wi-Fi network", |ap| ap.ssid.as_str())
        };
        document.text_ref("wifi-dialog-name", name)?;
        document.visible("wifi-dialog-ssid-field", hidden)?;
        document.text_ref(
            "wifi-dialog-ssid",
            if hidden {
                snapshot.network_hidden_ssid.as_str()
            } else {
                ""
            },
        )?;
        document.text(
            "wifi-dialog-mask",
            "*".repeat(snapshot.network_secret_masked_len),
        )?;
        let error = match (snapshot.network_secret_error, hidden) {
            (false, _) => "",
            (true, true) => "Check the network name and password.",
            (true, false) => "Could not submit the password. Please try again.",
        };
        document.text_ref("wifi-dialog-error", error)?;
        let focus_id = match password_stop(hidden, focus) {
            PasswordStop::Ssid => "wifi-dialog-ssid-field",
            PasswordStop::Secret => "wifi-dialog-field",
            PasswordStop::Cancel => "wifi-dialog-cancel",
            PasswordStop::Submit => "wifi-dialog-ok",
        };
        UiDocumentAccess::set_focus_node(document, Some(focus_id))?;
        Ok(())
    })
}

fn open_dialog(
    runtime: &mut SurfaceRuntime,
    dialog: SurfaceHandle,
    rect: flamewm_api::Rect,
    scale: f32,
    snapshot: &QuickControlSnapshot,
) -> Result<(), UiBackendError> {
    // Before the layout turn: the document lays out at the output scale, so the
    // logical rect and the fields inside it grow together.
    runtime.apply_output_scale(dialog, scale)?;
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

/// Shows the dialog for request `id` on the owning output. Returns `false` when it cannot be
/// shown (no work area, surface creation or open failure), leaving the dialog hidden.
fn show_password_dialog(
    runtime: &mut SurfaceRuntime,
    surfaces: &mut HelperSurfaces,
    snapshot: &QuickControlSnapshot,
    id: (u64, u64),
) -> bool {
    let percent = surfaces.network_scale_percent.unwrap_or(100);
    let scale = crate::runtime::panel_ui_scale(percent);
    let design_height = if hidden_join_active(snapshot) {
        HIDDEN_DIALOG_HEIGHT
    } else {
        DIALOG_HEIGHT
    };
    let Some(rect) = surfaces.network_work_area.and_then(|area| {
        dialog_rect(
            area,
            crate::runtime::logical_per_css(percent),
            design_height,
        )
    }) else {
        flamewm_api::diag_eprintln!(
            "flamewm-quick-control: Wi-Fi password dialog has no work area to open on"
        );
        return false;
    };
    let dialog = match surfaces.password_dialog {
        Some(surface) => surface,
        None => match create_surface(runtime, WIFI_PASSWORD_ARTIFACT, WIFI_PASSWORD_TITLE) {
            Ok(surface) => {
                surfaces.password_dialog = Some(surface);
                surface
            }
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-quick-control: Wi-Fi dialog creation failed: {error}"
                );
                return false;
            }
        },
    };
    let popup = surfaces.handle(QuickControlKind::Network);
    if let Some(popup) = popup {
        let _ = runtime.ungrab_pointer(popup);
    }
    surfaces.password_focus = 0;
    match open_dialog(runtime, dialog, rect, scale, snapshot) {
        Ok(()) => {
            surfaces.password_identity = Some(id);
            true
        }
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
            false
        }
    }
}

/// Reconcile the native surface with the current request. A submitted or cancelled
/// request is hidden immediately; a later request gets a fresh, empty field. A request that
/// cannot be shown is cancelled at once: `NetworkManager` waits for an answer, and a silent
/// return would leave its agent request open forever.
pub(crate) fn sync_password_dialog(
    runtime: &mut SurfaceRuntime,
    surfaces: &mut HelperSurfaces,
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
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
            if !show_password_dialog(runtime, surfaces, snapshot, id) {
                // Dismiss this request so it is not retried each tick, then answer NetworkManager
                // with UserCanceled through the same path the Cancel button uses.
                surfaces.password_dismissed = Some(id);
                if hidden_join_active(snapshot) {
                    // No NetworkManager request exists for a hidden join yet: drop the draft only.
                    close_hidden_join(snapshot);
                } else {
                    helper_events::cancel_network_secret(snapshot, dispatcher);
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
            dialog_rect(area, 1.0, DIALOG_HEIGHT),
            Some(flamewm_api::Rect::new(-1150, 455, 380, 210))
        );
        assert_eq!(
            dialog_rect(flamewm_api::Rect::new(10, 20, 200, 100), 1.0, DIALOG_HEIGHT),
            Some(flamewm_api::Rect::new(10, 20, 200, 100))
        );
        assert_eq!(
            dialog_rect(flamewm_api::Rect::new(0, 0, 0, 10), 1.0, DIALOG_HEIGHT),
            None
        );
    }

    #[test]
    fn dialog_size_follows_the_output_scale() {
        // 150%: 380x210 logical becomes 570x315, centred on the same output.
        let area = flamewm_api::Rect::new(-1920, 40, 1920, 1040);
        assert_eq!(
            dialog_rect(area, 1.5, DIALOG_HEIGHT),
            Some(flamewm_api::Rect::new(-1245, 402, 570, 315))
        );
    }

    #[test]
    fn hidden_join_dialog_is_taller_by_the_name_row() {
        let area = flamewm_api::Rect::new(0, 0, 1920, 1080);
        let secret = dialog_rect(area, 1.0, DIALOG_HEIGHT).expect("secret dialog fits");
        let hidden = dialog_rect(area, 1.0, HIDDEN_DIALOG_HEIGHT).expect("hidden dialog fits");
        assert_eq!(hidden.height - secret.height, 48);
    }

    #[test]
    fn password_stops_put_the_name_field_first_only_for_hidden_joins() {
        assert_eq!(
            password_stops(false),
            &[
                PasswordStop::Secret,
                PasswordStop::Cancel,
                PasswordStop::Submit
            ][..]
        );
        assert_eq!(password_stop(true, 0), PasswordStop::Ssid);
        assert_eq!(password_stop(true, 1), PasswordStop::Secret);
        assert_eq!(password_stop(false, 0), PasswordStop::Secret);
        assert_eq!(password_stop_index(true, PasswordStop::Submit), 3);
        assert_eq!(password_stop_index(false, PasswordStop::Ssid), 0);
    }

    #[test]
    fn hidden_name_keeps_whole_characters_within_32_bytes() {
        let mut snapshot =
            QuickControlSnapshot::new(flamewm_api::system::SystemSnapshot::default());
        // Sixteen two-byte characters fill the limit exactly; a seventeenth is refused whole.
        assert!(push_hidden_ssid(&mut snapshot, &"é".repeat(16)));
        assert!(!push_hidden_ssid(&mut snapshot, "é"));
        assert_eq!(snapshot.network_hidden_ssid.len(), 32);
        close_hidden_join(&mut snapshot);
        assert_eq!(snapshot.network_hidden_ssid, "");
    }
}
