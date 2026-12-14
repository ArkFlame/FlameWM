use super::*;

/// Width of the battery menu progress track: `.battery-track` is `width:260px`
/// in `ui/shell/battery.html`. The fill height is [`crate::projection::BATTERY_PROGRESS_HEIGHT`].
const BATTERY_TRACK_WIDTH: f32 = 260.0;

pub(crate) fn project_snapshot(
    runtime: &mut SurfaceRuntime,
    surface: SurfaceHandle,
    snapshot: &QuickControlSnapshot,
    kind: QuickControlKind,
) -> Result<(), String> {
    let shell = crate::runtime::ShellSnapshot {
        displays: flamewm_api::display::DisplaySnapshot {
            generation: 0,
            outputs: Vec::new(),
            pending: None,
        },
        panels: flamewm_api::panels::PanelsSnapshot {
            revision: 0,
            panels: Vec::new(),
            tasks: Vec::new(),
            pinned_apps: Vec::new(),
        },
        windows: Vec::new(),
        applications: Vec::new(),
        workspaces: None,
        session: flamewm_api::session::SessionCapabilities::default(),
        system: std::rc::Rc::clone(&snapshot.system),
    };
    runtime
        .with_document(surface, |document| {
            let root = match kind {
                QuickControlKind::Audio => "audio-popup",
                QuickControlKind::Network => "wifi-popup",
                QuickControlKind::Calendar => "clock-popup",
                QuickControlKind::Battery => "battery-popup",
                QuickControlKind::Weather => "weather-popup",
            };
            crate::settings_projection::project_menu_background(
                document,
                &snapshot.settings,
                root,
            )?;
            match kind {
                QuickControlKind::Audio => crate::projection::project_audio_full(
                    document,
                    &shell,
                    snapshot.audio_tab,
                    snapshot.audio_settings,
                    snapshot.audio_scroll_offset,
                )
                .and_then(|()| {
                    crate::projection::project_audio_focus(
                        document,
                        snapshot.audio_focus_slot,
                        audio_row_count(snapshot),
                    )
                }),
                QuickControlKind::Network => {
                    let query = &snapshot.network_query;
                    document.visible(
                        "network-wifi-content",
                        snapshot.network_tab == NetworkTab::Wifi,
                    )?;
                    document.visible(
                        "network-bluetooth-content",
                        snapshot.network_tab == NetworkTab::Bluetooth,
                    )?;
                    document.visible(
                        "network-tab-wifi-selected",
                        snapshot.network_tab == NetworkTab::Wifi,
                    )?;
                    document.visible(
                        "network-tab-bluetooth-selected",
                        snapshot.network_tab == NetworkTab::Bluetooth,
                    )?;
                    // APG tab semantics the visual indicator alone cannot convey: the
                    // selected tab carries aria-selected and the roving tabindex, and
                    // each pane is labelled by its tab (UI reference, tablist lines).
                    let wifi_selected = snapshot.network_tab == NetworkTab::Wifi;
                    document.attribute("network-tab-wifi", "role", "tab")?;
                    document.attribute(
                        "network-tab-wifi",
                        "aria-selected",
                        if wifi_selected { "true" } else { "false" },
                    )?;
                    document.attribute(
                        "network-tab-wifi",
                        "aria-controls",
                        "network-wifi-content",
                    )?;
                    document.attribute(
                        "network-tab-wifi",
                        "tabindex",
                        if wifi_selected { "0" } else { "-1" },
                    )?;
                    document.attribute("network-tab-bluetooth", "role", "tab")?;
                    document.attribute(
                        "network-tab-bluetooth",
                        "aria-selected",
                        if wifi_selected { "false" } else { "true" },
                    )?;
                    document.attribute(
                        "network-tab-bluetooth",
                        "aria-controls",
                        "network-bluetooth-content",
                    )?;
                    document.attribute(
                        "network-tab-bluetooth",
                        "tabindex",
                        if wifi_selected { "-1" } else { "0" },
                    )?;
                    document.attribute("network-wifi-content", "role", "tabpanel")?;
                    document.attribute(
                        "network-wifi-content",
                        "aria-labelledby",
                        "network-tab-wifi",
                    )?;
                    document.attribute("network-bluetooth-content", "role", "tabpanel")?;
                    document.attribute(
                        "network-bluetooth-content",
                        "aria-labelledby",
                        "network-tab-bluetooth",
                    )?;
                    crate::projection::project_network_full(
                        document,
                        &shell,
                        query,
                        snapshot.network_scroll_offset,
                    )?;
                    // The header scan action is a Wi-Fi scan; Bluetooth discovery
                    // starts automatically with the tab instead, so the Wi-Fi scan
                    // button must not stay visible on the Bluetooth pane.
                    // The password prompt is Wi-Fi-only too: it sits outside the Wi-Fi
                    // pane in the template, so hide it with the pane it belongs to.
                    if snapshot.network_tab == NetworkTab::Bluetooth {
                        document.visible("network-scan", false)?;
                        document.visible("network-secret", false)?;
                    }
                    crate::projection::project_network_details(
                        document,
                        &shell,
                        query,
                        snapshot.network_scroll_offset,
                        snapshot.network_details_path.as_deref(),
                    )?;
                    crate::projection::project_network_focus(document, snapshot.network_focus)?;
                    crate::projection::project_bluetooth_power(
                        document,
                        &snapshot.system.bluetooth,
                    )?;
                    crate::projection::project_bluetooth_row(document, &snapshot.system.bluetooth)?;
                    // Discovery state comes only from the confirmed snapshot: while the
                    // adapter is searching, the status line says so instead of the
                    // no-paired-devices fallback. A connected device still leads.
                    let bluetooth = &snapshot.system.bluetooth;
                    if bluetooth.discovering
                        && bluetooth.available
                        && !bluetooth.devices.iter().any(|device| device.connected)
                    {
                        document.visible("network-bluetooth-row", true)?;
                        document.text_ref("network-bluetooth-status", "Searching for devices…")?;
                    }
                    crate::projection::project_bluetooth_devices(
                        document,
                        &snapshot.system.bluetooth,
                        snapshot.bluetooth_forget_confirmation.as_ref(),
                        snapshot.system.revision,
                    )?;
                    crate::projection::project_vpn_rows(document, &snapshot.system.network)?;
                    crate::projection::project_network_status(
                        document,
                        snapshot.network_action_error.as_deref(),
                    )?;
                    crate::projection::project_network_secret(
                        document,
                        &"*".repeat(snapshot.network_secret_masked_len),
                    )?;
                    document.attribute(
                        "network-secret-input",
                        "type",
                        if snapshot.network_secret_visible {
                            "text"
                        } else {
                            "password"
                        },
                    )?;
                    document.text_ref(
                        "network-secret-visibility",
                        if snapshot.network_secret_visible {
                            "Hide"
                        } else {
                            "Show"
                        },
                    )?;
                    document.text_ref(
                        "network-secret-error",
                        if snapshot.network_secret_error {
                            "Could not connect. Check the password and try again."
                        } else {
                            ""
                        },
                    )
                }
                QuickControlKind::Calendar => crate::projection::project_calendar(
                    document,
                    &snapshot.calendar,
                    crate::projection::local_date(),
                ),
                QuickControlKind::Battery => {
                    crate::projection::project_battery_menu(
                        document,
                        &snapshot.system.power,
                        BATTERY_TRACK_WIDTH,
                    )?;
                    crate::projection::project_power_profile_row(
                        document,
                        &snapshot.system.power_profiles,
                    )?;
                    crate::projection::project_brightness_row(
                        document,
                        &snapshot.system.brightness,
                    )?;
                    crate::projection::project_input_row(document, &snapshot.system.audio)?;
                    project_power_focus(document, snapshot.power_focus)
                }
                QuickControlKind::Weather => project_weather_popup(
                    document,
                    &snapshot.weather.state,
                    &snapshot.weather.settings,
                    &snapshot.weather_search,
                    crate::settings_projection::surface_background(&snapshot.settings),
                ),
            }
        })
        .map_err(|error| format!("{error:?}"))
}

/// Selects the audio tab named by a released tab action and resets the list
/// window. Returns true when the projected tab or window changed, so the open
/// popup must be reprojected to show the new selection.
pub(crate) fn select_audio_tab(snapshot: &mut QuickControlSnapshot, action: &str) -> bool {
    let tab = match action {
        "audio.tab.devices" => AudioTab::Devices,
        "audio.tab.apps" => AudioTab::Applications,
        _ => return false,
    };
    let changed = snapshot.audio_tab != tab || snapshot.audio_scroll_offset != 0;
    snapshot.audio_tab = tab;
    snapshot.audio_scroll_offset = 0;
    changed
}

pub(crate) fn select_network_tab(snapshot: &mut QuickControlSnapshot, action: &str) -> bool {
    let tab = match action {
        "network.tab.wifi" => NetworkTab::Wifi,
        "network.tab.bluetooth" => NetworkTab::Bluetooth,
        _ => return false,
    };
    let changed = snapshot.network_tab != tab;
    snapshot.network_tab = tab;
    snapshot.network_focus = None;
    // The filter field and the password prompt live in the Wi-Fi pane: leaving
    // that pane must end their focus, or keystrokes keep editing an invisible
    // field on the Bluetooth tab.
    snapshot.network_filter_focused = false;
    snapshot.network_secret_focused = false;
    changed
}
