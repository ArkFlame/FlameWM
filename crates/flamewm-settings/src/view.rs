use std::env;

use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_api::settings_groups::DEFAULT_SURFACE_OPACITY;
use flamewm_ui_core::glass;
use flamewm_ui_x11::backdrop::WindowBackdrop;
use flamewm_ui_x11::{UiDocument, decode_document};

const COMPILED_UI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-settings.rwr"));

pub const SETTINGS_DEFAULT_WIDTH: u32 = 820;
pub const SETTINGS_DEFAULT_HEIGHT: u32 = 540;

/// The shipped settings document. Keyboard focus is opted in, so Tab walks its `data-action`
/// controls and paints the `:focus-visible` ring.
pub fn document() -> Result<UiDocument, String> {
    Ok(decode_document(COMPILED_UI)?.with_keyboard_focus())
}

/// The settings document with the window-level wallpaper backdrop under its surface fills.
pub fn document_with_backdrop(snapshot: Option<&SettingsSnapshot>) -> Result<UiDocument, String> {
    Ok(document()?.with_window_backdrop(window_backdrop(snapshot)))
}

/// Shared `surfaceBlurPercent` default, as Explorer's window material reads it.
const DEFAULT_SURFACE_BLUR_PERCENT: u8 = 80;

/// Window material of the Settings window, built from the same keys as Explorer
/// (`surfaceOpacity`, `surfaceBlurPercent`, shared `wallpaper*`), so both windows publish one material.
/// Reduce transparency resolves to opaque through the shared `window_backdrop_material` rule.
#[must_use]
pub fn window_backdrop(snapshot: Option<&SettingsSnapshot>) -> WindowBackdrop {
    let empty = SettingsSnapshot::new(0);
    let snapshot = snapshot.unwrap_or(&empty);
    let opacity = match snapshot.values.get("surfaceOpacity") {
        Some(SettingValue::Percent(percent)) => (*percent).min(100),
        _ => DEFAULT_SURFACE_OPACITY,
    };
    let blur = match snapshot.values.get("surfaceBlurPercent") {
        Some(SettingValue::Percent(percent)) => (*percent).min(100),
        _ => DEFAULT_SURFACE_BLUR_PERCENT,
    };
    let (opacity_percent, blur_percent) = glass::window_backdrop_material(snapshot, opacity, blur);
    WindowBackdrop {
        wallpaper: flamewm_ui_x11::backdrop::desktop_source(
            snapshot,
            &flamewm_api::paths::workspace_packaged_root(),
        ),
        opacity_percent,
        blur_percent,
    }
}

/// Whether the window backdrop must be re-requested: the snapshot revision differs from the one last
/// applied. `None` (no snapshot yet) never requests, so the startup document stands until it arrives.
#[must_use]
pub fn backdrop_refresh_due(applied: Option<u64>, snapshot_revision: Option<u64>) -> bool {
    snapshot_revision.is_some_and(|revision| applied != Some(revision))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_material_follows_the_explorer_surface_keys() {
        let mut snapshot = SettingsSnapshot::new(7);
        snapshot
            .values
            .insert("surfaceOpacity".into(), SettingValue::Percent(75));
        snapshot
            .values
            .insert("surfaceBlurPercent".into(), SettingValue::Percent(70));
        let backdrop = window_backdrop(Some(&snapshot));
        assert_eq!((backdrop.opacity_percent, backdrop.blur_percent), (75, 70));
        // Defaults with no snapshot yet: the shared surface opacity and the 80% blur.
        let defaults = window_backdrop(None);
        assert_eq!(
            (defaults.opacity_percent, defaults.blur_percent),
            (DEFAULT_SURFACE_OPACITY, DEFAULT_SURFACE_BLUR_PERCENT)
        );
    }

    #[test]
    fn backdrop_refreshes_once_per_snapshot_revision() {
        assert!(!backdrop_refresh_due(None, None));
        assert!(backdrop_refresh_due(None, Some(3)));
        assert!(!backdrop_refresh_due(Some(3), Some(3)));
        assert!(backdrop_refresh_due(Some(3), Some(4)));
    }

    const HTML: &str = include_str!("../../../ui/settings.html");
    const CSS: &str = include_str!("../../../ui/settings.css");
    const DISPATCH: &str = crate::APP_SOURCE;

    #[test]
    fn assistant_key_actions_align_with_settings_content_at_narrow_and_wide_sizes() {
        let mut document = document().expect("settings artifact must decode");
        document
            .visible("page-assistant", true)
            .expect("ARK AI page");
        document
            .text("assistant-api-key", "ark_1234••••".to_owned())
            .expect("masked API key");

        for viewport in [(760.0, 540.0), (820.0, 540.0), (960.0, 640.0)] {
            let rect = |id| {
                document
                    .layout_box_by_id(id, viewport)
                    .unwrap_or_else(|| panic!("missing {id} at {viewport:?}"))
            };
            let (group_x, _, group_w, _) = rect("assistant-api-key-actions");
            let (field_x, _, field_w, _) = rect("assistant-api-key-field");
            let (reset_x, _, reset_w, _) = rect("assistant-api-key-reset");
            let (open_x, _, open_w, _) = rect("assistant-open");
            let reset_right = reset_x + reset_w;
            assert!(field_w > 0.0 && reset_w > 0.0 && open_w > 0.0);
            assert!(
                field_x + field_w <= reset_x + 0.5,
                "key overlap at {viewport:?}"
            );
            assert!(
                reset_right <= group_x + group_w + 0.5,
                "key action overhang at {viewport:?}"
            );
            assert!(
                (reset_right - (open_x + open_w)).abs() <= 0.5,
                "key action must align with the next row at {viewport:?}"
            );
        }
    }

    const PROJECTED_TEXT_IDS: &[&str] = &[
        "display-mode-slot-0",
        "display-mode-slot-1",
        "display-mode-slot-2",
        "display-mode-slot-3",
        "display-mode-overflow",
        "display-output-name-0",
        "display-output-size-0",
        "display-output-name-1",
        "display-output-size-1",
        "display-output-name-2",
        "display-output-size-2",
        "display-output-name-3",
        "display-output-size-3",
        "display-canvas-status",
        "display-selected-resolution",
        "display-scale-value",
        "display-brightness-value",
        "icon-theme-selected-name",
        "selection-opacity-value",
        "snap-opacity-value",
        "desktop-entry-size-value",
        "surface-blur-value",
        "surface-saturation-value",
        "surface-opacity-value",
        "start-icon-value",
        "file-manager-value",
        "keyboard-layout-us",
        "keyboard-layout-gb",
        "keyboard-layout-de",
        "keyboard-layout-fr",
        "keyboard-layout-es",
        "keyboard-layout-it",
        "keyboard-layout-pt",
        "keyboard-layout-br",
        "window-margin-value",
        "text-scale-value",
        "zoom-level-value",
        "repeat-delay-value",
        "repeat-rate-value",
        "taskbar-floating-margin-value",
        "taskbar-floating-radius-value",
        "wallpaper-fit-value",
        "wallpaper-clear",
        "wallpaper-default",
        "lock-background-default",
        "screensaver-after-lock-value",
        "screensaver-ribbons-value",
        "screensaver-ribbon-width-value",
        "screensaver-display-off-value",
        "idle-display-off-value",
        "cursor-theme-value",
        "theme-install-status",
        "theme-icon-count",
        "theme-cursor-count",
        "accent-opacity-value",
        "animation-speed-value",
        "lock-background-image-value",
        "avatar-value",
        "weather-location-value",
        "weather-refresh-value",
        "lock-bg-blur-value",
        "lock-bg-dim-value",
        "color-picker-hex",
        "color-picker-error",
        "taskbar-edge-value",
        "font-family-value",
        "font-size-value",
        "taskbar-size-value",
        "settings-error",
        "about-version",
        "taskbar-output-title",
        "taskbar-output-0",
        "taskbar-output-1",
        "taskbar-output-2",
        "taskbar-output-3",
        "display-output-page-label",
        "display-mode-page-label",
        "display-refresh-page-label",
        "taskbar-output-page-label",
        "hotkey-key-start",
        "hotkey-key-left",
        "hotkey-key-right",
        "hotkey-key-up",
        "hotkey-key-down",
    ];

    fn css_rule<'a>(css: &'a str, selector: &str) -> &'a str {
        css.split_once(&format!("{selector} {{"))
            .and_then(|(_, rule)| rule.split_once('}').map(|(rule, _)| rule))
            .unwrap_or_else(|| panic!("settings CSS must define {selector}"))
    }

    fn css_value<'a>(rule: &'a str, property: &str) -> Option<&'a str> {
        rule.split(';').find_map(|declaration| {
            let (name, value) = declaration.trim().split_once(':')?;
            (name.trim() == property).then_some(value.trim())
        })
    }

    fn page_between<'a>(html: &'a str, from: &str, to: &str) -> &'a str {
        html.split_once(&format!("id=\"{from}\""))
            .and_then(|(_, rest)| rest.split_once(&format!("id=\"{to}\"")))
            .map_or_else(
                || panic!("settings page {from} must precede {to}"),
                |(body, _)| body,
            )
    }

    fn seed_text(document: &mut UiDocument, id: &str, text: &str) {
        document
            .text(id, text.to_owned())
            .unwrap_or_else(|error| panic!("compiled text target {id}: {error}"));
    }

    fn assert_action_control(id: &str, action: &str) {
        assert!(
            HTML.contains(&format!("id=\"{id}\" data-action=\"{action}\"")),
            "control {id} must retain its production action {action}"
        );
        assert!(
            DISPATCH.contains(&format!("\"{action}\" =>")),
            "action {action} must have a production dispatch branch"
        );
    }

    #[test]
    fn display_outputs_are_compact_numbered_entries_without_duplicate_previews() {
        assert!(CSS.contains(
            ".display-output-selector { width:100%; display:flex; flex-direction:column;"
        ));
        assert!(!HTML.contains("display-topology-map"));
        assert!(!HTML.contains("monitor-screen"));
        assert!(!CSS.contains(".display-layout"));
        for slot in 0..4 {
            assert!(HTML.contains(&format!(
                "id=\"display-output-{slot}\" data-action=\"settings.display.select.{slot}\""
            )));
            assert!(HTML.contains(&format!("id=\"display-output-name-{slot}\"")));
            assert!(HTML.contains(&format!("id=\"display-output-size-{slot}\"")));
        }
    }

    #[test]
    fn compiled_display_output_name_slots_are_mutable_text_targets() {
        let mut document = document().expect("settings artifact must decode");
        for slot in 0..4 {
            seed_text(
                &mut document,
                &format!("display-output-name-{slot}"),
                &format!("output-{slot}"),
            );
        }
    }

    #[test]
    fn native_settings_window_matches_the_authored_root_geometry() {
        assert_eq!(SETTINGS_DEFAULT_WIDTH, 820);
        assert_eq!(SETTINGS_DEFAULT_HEIGHT, 540);

        let authored_root = css_rule(CSS, "body");
        assert!(
            css_value(authored_root, "width") == Some("100%")
                && css_value(authored_root, "height") == Some("100%"),
            "T01 native/authored geometry mismatch: native default is {SETTINGS_DEFAULT_WIDTH}x{SETTINGS_DEFAULT_HEIGHT}, but authored root is {authored_root}"
        );
    }

    #[test]
    fn settings_root_is_not_fixed_across_the_resize_viewport_matrix() {
        let root = css_rule(CSS, "body");
        let nav = css_rule(CSS, ".settings-nav");
        let main = css_rule(CSS, ".settings-main");
        let page = css_rule(CSS, ".settings-page");

        for (width, height) in [(760, 500), (820, 540), (960, 640)] {
            assert!(
                css_value(root, "width") == Some("100%")
                    && css_value(root, "height") == Some("100%"),
                "T02 root does not match {width}x{height} viewport: {root}"
            );
            assert!(
                css_value(nav, "width") == Some("187px")
                    && css_value(nav, "height") == Some("100%")
            );
            assert!(
                css_value(main, "flex") == Some("1")
                    && css_value(main, "width") == Some("auto")
                    && css_value(main, "min-width") == Some("0")
                    && css_value(main, "height") == Some("100%"),
                "T02 main does not fill remaining viewport at {width}x{height}: {main}"
            );
            assert!(
                css_value(page, "width") == Some("100%")
                    && css_value(page, "top") == Some("0")
                    && css_value(page, "bottom") == Some("0"),
                "page must fill main via top/bottom, not percent height: {page}"
            );
        }
    }

    #[test]
    fn theme_picker_preview_and_row_targets_are_compiled() {
        let mut document = document().expect("settings artifact must decode");
        for (kind, node) in [
            (crate::theme_picker::PickerKind::Icon, "theme-icon"),
            (crate::theme_picker::PickerKind::Cursor, "theme-cursor"),
        ] {
            let images = match kind {
                crate::theme_picker::PickerKind::Icon => crate::theme_picker::ICON_ROW_IMAGES,
                crate::theme_picker::PickerKind::Cursor => 1,
            };
            for slot in 0..crate::theme_picker::THEME_ROW_SLOTS {
                for index in 0..images {
                    let id = crate::theme_picker::preview_node(kind, slot, index);
                    document
                        .image_rgba8(
                            &id,
                            flamewm_ui_x11::RuntimeImage {
                                source: "fixture".to_owned(),
                                width: 1,
                                height: 1,
                                pixels: vec![0, 0, 0, 255],
                            },
                        )
                        .unwrap_or_else(|error| panic!("compiled {node} preview {id}: {error}"));
                }
                document
                    .visible(&format!("{node}-row-{slot}"), true)
                    .unwrap_or_else(|error| panic!("compiled {node} row {slot}: {error}"));
            }
            document
                .visible(&format!("{node}-picker"), true)
                .unwrap_or_else(|error| panic!("compiled {node} picker: {error}"));
        }
    }

    #[test]
    fn every_projection_text_target_is_seeded_for_strict_document_updates() {
        let mut document = document().expect("settings artifact must decode");
        for id in PROJECTED_TEXT_IDS {
            seed_text(&mut document, id, "projection-seed");
        }
    }

    #[test]
    fn compiled_wallpaper_controls_are_addressable_and_use_production_actions() {
        let mut document = document().expect("settings artifact must decode");

        for (id, action, label) in [
            ("wallpaper-choose", "settings.wallpaper.choose", "Choose…"),
            ("wallpaper-clear", "settings.wallpaper.clear", "Clear"),
            ("wallpaper-default", "settings.wallpaper.default", "Default"),
            (
                "lock-background-default",
                "settings.lock.background.default",
                "Default",
            ),
            (
                "lock-background-clear",
                "settings.lock.background.clear",
                "Clear",
            ),
        ] {
            assert_action_control(id, action);
            seed_text(&mut document, id, label);
        }
    }

    #[test]
    fn compiled_application_appearance_selector_is_addressable_and_labelled() {
        let mut document = document().expect("settings artifact must decode");
        assert!(!HTML.contains("Applies to newly opened applications."));
        for (id, action, label) in [
            (
                "appearance-apps-dark",
                "settings.appearance.apps.dark",
                "Dark",
            ),
            (
                "appearance-apps-light",
                "settings.appearance.apps.light",
                "Light",
            ),
        ] {
            assert_action_control(id, action);
            seed_text(&mut document, id, label);
            document
                .background(
                    id,
                    flamewm_ui_x11::UiColor {
                        r: 0x3d,
                        g: 0x3d,
                        b: 0x3d,
                        a: 0xff,
                    },
                )
                .unwrap_or_else(|error| panic!("compiled appearance selected state {id}: {error}"));
        }
    }

    #[test]
    fn compiled_accent_swatches_have_action_ancestors_and_measurable_client_points() {
        let document = document().expect("settings artifact must decode");
        let viewport = (820.0, 540.0);

        for (name, action, label) in [
            ("blue", "settings.accent.blue", "Blue"),
            ("teal", "settings.accent.teal", "Teal"),
        ] {
            let selected_dot = format!("accent-selected-{name}");
            let (x, y, width, height) = document
                .layout_box_by_id(&selected_dot, viewport)
                .unwrap_or_else(|| panic!("compiled accent target {selected_dot} is missing"));
            assert!(
                width > 0.0 && height > 0.0,
                "{selected_dot} must be hit-testable"
            );
            let center = (x + width / 2.0, y + height / 2.0);
            assert!(center.0 >= 0.0 && center.0 < viewport.0);
            assert!(center.1 >= 0.0 && center.1 < viewport.1);
            assert!(
                HTML.contains(&format!(
                    "<button class=\"accent-swatch swatch-{name}\" aria-label=\"{label}\" data-action=\"{action}\"><span id=\"{selected_dot}\""
                )),
                "compiled hit target {selected_dot} must be nested under the {action} button"
            );
        }

        assert!(
            !HTML.contains("settings.accent.reset"),
            "the accent preset reset is removed; the saved accent stays"
        );
    }

    const PAGER_LABEL_IDS: &[&str] = &[
        "display-output-page-label",
        "display-mode-page-label",
        "display-refresh-page-label",
        "taskbar-output-page-label",
    ];

    #[test]
    fn pager_label_targets_are_projected_and_compiled() {
        let mut document = document().expect("settings artifact must decode");
        for id in PAGER_LABEL_IDS {
            assert!(
                PROJECTED_TEXT_IDS.contains(id),
                "{id} must be listed as a projected text target"
            );
            seed_text(&mut document, id, "1-4 of 5");
        }
    }

    #[test]
    fn settings_omit_redundant_subtitles() {
        // Display, animation and hotkey pages are owned by their focused changes.
        let mut html = HTML.to_owned();
        for page in ["displays", "animations", "hotkeys"] {
            let start = html
                .find(&format!("<section id=\"page-{page}\""))
                .expect("page");
            let end =
                start + html[start..].find("</section>").expect("section end") + "</section>".len();
            html.replace_range(start..end, "");
        }
        // Setting notes are not banned: the Alt+Tab and taskbar toggles carry an On/Off explanation
        // that their titles do not state. Only the repeated page copy below is redundant.
        for copy in [
            "class=\"page-subtitle\"",
            "Selected: ",
            "Changes are reversible",
            "Panels and new windows open on the primary display",
            "Dims this monitor in software",
            "Stretch fills the output",
        ] {
            assert!(!html.contains(copy), "redundant Settings copy: {copy}");
        }
    }

    #[test]
    fn settings_css_uses_no_unsupported_pseudo_states_or_attribute_selectors() {
        // `:focus-visible` is supported (ui/base/base.css uses it and the settings document
        // compiles); plain `:focus` is not. Strip the supported form before the substring scan.
        let css = CSS.replace(":focus-visible", "");
        for unsupported in [":focus", ":disabled", ":checked", "["] {
            assert!(
                !css.contains(unsupported),
                "settings CSS must not use {unsupported}; the render compiler does not support it"
            );
        }
    }

    #[test]
    fn scroll_pages_reserve_room_above_the_inline_footer_at_760x500() {
        let footer = css_rule(CSS, ".settings-inline-error");
        let footer_height = css_value(footer, "height")
            .and_then(|value| value.strip_suffix("px"))
            .and_then(|value| value.parse::<u32>().ok())
            .expect("footer must declare a pixel height");
        let scroll = css_rule(CSS, ".page-scroll");
        let reserved = css_value(scroll, "padding-bottom")
            .and_then(|value| value.strip_suffix("px"))
            .and_then(|value| value.parse::<u32>().ok())
            .expect("scroll pages must declare pixel bottom padding");
        assert!(
            reserved >= footer_height,
            "scroll content must clear the {footer_height}px footer at 760x500"
        );
        assert_eq!(css_value(scroll, "overflow-y"), Some("auto"));
        assert!(HTML.contains("id=\"page-displays\" class=\"settings-page page-scroll\""));
    }

    #[test]
    fn every_keyboard_layout_segment_is_offered_and_dispatchable() {
        // The HTML segment list and the platform allow-list must agree: a segment with no allowed
        // layout is dead, and an allowed layout with no segment is unreachable from Settings.
        // The dispatch is a prefix match, so the branch is asserted once rather than per layout.
        assert!(
            DISPATCH.contains("settings.keyboard.layout."),
            "keyboard layout actions must have a dispatch branch in lib.rs"
        );
        for layout in flamewm_api::settings::KEYBOARD_LAYOUT_CHOICES {
            let id = format!("keyboard-layout-{layout}");
            let action = format!("settings.keyboard.layout.{layout}");
            assert!(
                HTML.contains(&format!("id=\"{id}\" data-action=\"{action}\"")),
                "control {id} must retain its production action {action}"
            );
        }
    }

    /// Pointer speed and scroll speed are real range sliders on the Mouse page, with the Plasma
    /// ranges as their accessible bounds, and their drag actions parse to the integer slider.
    #[test]
    fn pointer_speed_and_scroll_are_range_sliders_on_the_mouse_page() {
        let mouse = page_between(HTML, "page-mouse", "page-fonts");
        for (track, label, min, max, action) in [
            (
                "pointer-speed-track",
                "Pointer speed",
                "-100",
                "100",
                "slider.pointer-speed",
            ),
            (
                "pointer-scroll-track",
                "Scroll speed",
                "10",
                "1000",
                "slider.pointer-scroll",
            ),
        ] {
            let marker = format!("id=\"{track}\"");
            let start = mouse
                .find(&marker)
                .unwrap_or_else(|| panic!("{track} must sit on the mouse page"));
            let tag = &mouse[start..start + mouse[start..].find('>').expect("track tag")];
            assert!(
                tag.contains(&format!("data-action=\"{action}\"")),
                "{track}: {tag}"
            );
            assert!(tag.contains("role=\"slider\""), "{track} must be a slider");
            assert!(
                tag.contains(&format!("aria-label=\"{label}\"")),
                "{track}: {tag}"
            );
            assert!(
                tag.contains(&format!("aria-valuemin=\"{min}\"")),
                "{track}: {tag}"
            );
            assert!(
                tag.contains(&format!("aria-valuemax=\"{max}\"")),
                "{track}: {tag}"
            );
            assert!(
                matches!(
                    crate::parse_action(action),
                    Ok(crate::SettingsAction::IntegerSlider)
                ),
                "{action} must parse to the integer slider"
            );
        }
        // The old segment markup is gone: no pointer-speed or pointer-scroll segment buttons.
        assert!(
            !HTML.contains("settings.pointer.speed."),
            "speed segments were replaced"
        );
        assert!(
            !HTML.contains("settings.pointer.scroll."),
            "scroll segments were replaced"
        );
    }

    /// Double-click segments: each offered value has its markup in the mouse card and parses to
    /// its own key, and the markup offers nothing else.
    #[test]
    fn pointer_double_click_segments_exist_and_parse() {
        let mouse = page_between(HTML, "page-mouse", "page-fonts");
        let mut offered = 0;
        for value in flamewm_api::settings::DOUBLE_CLICK_MS_CHOICES {
            let id = format!("pointer-double-click-{value}");
            let action = format!("settings.pointer.doubleClick.{value}");
            assert!(
                mouse.contains(&format!("id=\"{id}\" data-action=\"{action}\"")),
                "segment {id} must sit in the mouse card"
            );
            match crate::parse_action(&action) {
                Ok(crate::SettingsAction::IntegerSelect { key, value: parsed }) => {
                    assert_eq!(key, "pointerDoubleClickMs");
                    assert_eq!(parsed, i64::from(value));
                }
                Ok(_) => panic!("{action} must select pointerDoubleClickMs"),
                Err(error) => panic!("{action} must parse: {error}"),
            }
            offered += 1;
        }
        assert_eq!(
            HTML.matches("data-action=\"settings.pointer.doubleClick.")
                .count(),
            offered
        );
    }
}
