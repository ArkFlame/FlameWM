use std::env;

use flamewm_api::settings::SettingsSnapshot;
use flamewm_ui_core::glass::{self, MaterialRole, RendererCaps};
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

/// The settings document with the window-level wallpaper backdrop under its translucent body glass.
/// Opacity is the resolved `GlassRegular` alpha, so Reduce transparency installs no backdrop.
pub fn document_with_backdrop(snapshot: Option<&SettingsSnapshot>) -> Result<UiDocument, String> {
    Ok(document()?.with_window_backdrop(window_backdrop(snapshot)))
}

fn window_backdrop(snapshot: Option<&SettingsSnapshot>) -> WindowBackdrop {
    let empty = SettingsSnapshot::new(0);
    let appearance = glass::appearance_from_settings(snapshot.unwrap_or(&empty));
    let body = glass::resolve(
        MaterialRole::GlassRegular,
        appearance,
        100,
        RendererCaps {
            backdrop_blur: true,
        },
    );
    WindowBackdrop {
        wallpaper: flamewm_ui_x11::backdrop::desktop_source(
            snapshot.unwrap_or(&empty),
            &flamewm_api::paths::workspace_packaged_root(),
        ),
        opacity_percent: u8::try_from(u32::from(body.alpha_permille.min(1000)) / 10).unwrap_or(100),
        blur_percent: glass::blur_percent_from_px(body.blur_px),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        "taskbar-size-value",
        "color-picker-hex",
        "color-picker-error",
        "taskbar-edge-value",
        "font-family-value",
        "font-size-value",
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

    const SETTINGS_PAGES: &[&str] = &[
        "theme",
        "start-menu",
        "surfaces",
        "animations",
        "lock-screen",
        "screensaver",
        "desktop",
        "taskbar",
        "dock",
        "displays",
        "mouse",
        "fonts",
        "accessibility",
        "hotkeys",
        "startup",
        "defaults",
        "assistant",
        "usage",
        "performance",
        "about",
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

    fn attr_values<'a>(html: &'a str, prefix: &str) -> Vec<&'a str> {
        html.split(prefix)
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .collect()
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
    fn scale_is_a_single_draggable_control_not_five_buckets() {
        assert!(HTML.contains("id=\"display-scale-track\" data-action=\"slider.display-scale\""));
        assert!(HTML.contains("id=\"display-scale-value\""));
        assert!(HTML.contains("role=\"slider\""));
        assert!(HTML.contains("aria-label=\"Display scale\""));
        assert!(HTML.contains("aria-valuemin=\"100\""));
        assert!(HTML.contains("aria-valuemax=\"200\""));
        assert!(!HTML.contains("in 25% steps"));
        assert!(!HTML.contains("Arrow keys after selecting the slider"));
        assert!(!HTML.contains("Reverts automatically after 15 seconds unless kept."));
        for old in [100, 125, 150, 175, 200] {
            assert!(!HTML.contains(&format!("id=\"display-scale-{old}\"")));
        }
    }

    #[test]
    fn display_confirmation_owns_the_countdown_and_actions() {
        let confirmation = include_str!("../../../ui/display-confirmation.html");
        assert!(confirmation.contains("id=\"display-countdown\""));
        assert!(confirmation.contains("data-action=\"display-confirm.keep\""));
        assert!(confirmation.contains("data-action=\"display-confirm.revert\""));
    }

    #[test]
    fn display_modes_use_one_clipped_current_page_column() {
        let grid = css_rule(CSS, ".mode-grid");
        assert_eq!(css_value(grid, "flex-direction"), Some("column"));
        assert_eq!(css_value(grid, "overflow"), Some("hidden"));
        assert!(!HTML.contains("display-mode-slot-4"));
        assert!(!HTML.contains("mode-column"));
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
    fn auto_location_toggle_shares_its_row_with_the_description() {
        // Right-aligned like the other switches; the description wraps inside the copy column.
        assert!(HTML.contains(
            "<div class=\"setting-block\"><div class=\"setting-copy\"><div class=\"setting-title\">Automatically detect my location</div>"
        ));
        assert!(HTML.contains("Approximate location from your IP address (ipwho.is, ipinfo.io, or the IP2Location.io IP geolocation web service). Only the city is stored."));
    }

    #[test]
    fn lock_preview_button_is_in_the_lock_screen_card() {
        assert!(HTML.contains(
            "id=\"lock-preview\" data-action=\"settings.lock.preview\">Preview lock screen</button>"
        ));
    }

    #[test]
    fn surface_colour_is_one_control_on_the_surfaces_page() {
        let surfaces = page_between(HTML, "page-surfaces", "page-animations");
        let taskbar = page_between(HTML, "page-taskbar", "page-displays");
        assert!(surfaces.contains("id=\"color-surface-wheel\""));
        assert!(surfaces.contains("data-action=\"settings.picker.open.surface\""));
        assert!(surfaces.contains("id=\"surface-opacity-value\""));
        assert!(surfaces.contains("id=\"surface-blur-value\""));
        assert!(
            !taskbar.contains("color-taskbar-"),
            "taskbar colour must not be exposed"
        );
        assert!(!taskbar.contains("taskbar-opacity-value"));
        assert!(!taskbar.contains("taskbar-blur-value"));
        assert!(!HTML.contains("taskbar-color-value"));
        assert!(!HTML.contains("settings.taskbar.color"));
        assert!(!HTML.contains("settings.taskbar-blur"));
        assert!(!HTML.contains("settings.taskbar-opacity"));
        assert_eq!(HTML.matches("id=\"color-surface-wheel\"").count(), 1);
    }

    #[test]
    fn dock_controls_live_on_their_own_page_behind_the_enable_switch() {
        let dock = page_between(HTML, "page-dock", "page-displays");
        let taskbar = page_between(HTML, "page-taskbar", "page-dock");
        assert!(
            !taskbar.contains("dock-"),
            "dock options must leave Taskbar"
        );
        let options = dock
            .split_once("id=\"dock-options\"")
            .map_or("", |(_, rest)| rest);
        assert!(options.contains("id=\"dock-autohide-on\""));
        assert!(options.contains("id=\"dock-reserve-row\""));
        assert!(options.contains("id=\"dock-corner-squared\""));
        assert!(options.contains("id=\"dock-surface-custom-on\""));
        assert!(options.contains("id=\"dock-surface-body\""));
        assert!(
            dock.contains("id=\"dock-enabled-on\""),
            "Enable dock switch must sit before dependent options"
        );
        assert!(
            dock.find("id=\"dock-enabled-on\"") < dock.find("id=\"dock-options\""),
            "dependent options must follow the Enable dock switch"
        );
        assert!(HTML.contains("data-action=\"settings.page.dock\""));
        assert!(HTML.contains("id=\"nav-dock\""));
    }

    #[test]
    fn settings_sidebar_scrolls_so_the_last_page_stays_reachable() {
        let scroll = css_rule(CSS, ".nav-scroll");
        assert_eq!(css_value(scroll, "overflow-y"), Some("auto"));
        let nav = css_rule(CSS, ".settings-nav");
        assert_eq!(css_value(nav, "overflow"), Some("hidden"));
        let wrapper = HTML
            .split_once("class=\"nav-scroll\"")
            .map_or("", |(_, rest)| rest);
        let end = wrapper.find("</nav>").unwrap_or(wrapper.len());
        let rows = wrapper[..end].matches("class=\"nav-row\"").count();
        // Sidebar grew past 18 pages (ARK AI and AI usage); NAV_PAGES owns the count.
        assert_eq!(
            rows,
            crate::nav::NAV_PAGES.len(),
            "every settings page row must sit inside the scroll wrapper"
        );
    }

    #[test]
    fn surface_and_titlebar_selectors_inherit_appearance_text_ink() {
        let surfaces = page_between(HTML, "page-surfaces", "page-animations");
        let button_rule = css_rule(CSS, "button");
        assert_eq!(css_value(button_rule, "color"), Some("var(--text)"));
        for id in [
            "taskbar-material-blur-only",
            "taskbar-material-inherit",
            "taskbar-material-custom-tint",
            "decoration-rounded",
            "decoration-squared",
            "appearance-style-default",
            "appearance-style-inir",
            "titlebar-button-style-circle",
            "titlebar-button-style-square",
        ] {
            let position = surfaces
                .find(&format!("id=\"{id}\""))
                .unwrap_or_else(|| panic!("selector {id} must be on the Surfaces page"));
            let button_start = surfaces[..position]
                .rfind("<button")
                .unwrap_or_else(|| panic!("selector {id} must be a button"));
            let button_end = surfaces[position..].find("</button>").map_or_else(
                || panic!("selector {id} must have a closing button"),
                |end| position + end + "</button>".len(),
            );
            assert!(
                surfaces[button_start..button_end].contains("class=\"segment"),
                "selector {id} must inherit the shared button text token"
            );
        }
    }

    #[test]
    fn glass_rows_bind_their_controls_on_the_surfaces_page() {
        let surfaces = page_between(HTML, "page-surfaces", "page-animations");
        for (id, action) in [
            (
                "reduce-transparency-on",
                "settings.toggle.reduceTransparency",
            ),
            (
                "reduce-transparency-off",
                "settings.toggle.reduceTransparency",
            ),
            (
                "taskbar-material-blur-only",
                "settings.taskbar.material.blur-only",
            ),
            (
                "taskbar-material-inherit",
                "settings.taskbar.material.inherit",
            ),
            (
                "taskbar-material-custom-tint",
                "settings.taskbar.material.custom-tint",
            ),
            ("glass-reset", "settings.glass.reset"),
            (
                "color-taskbarTint-wheel",
                "settings.picker.open.taskbarTint",
            ),
        ] {
            assert!(
                surfaces.contains(&format!("id=\"{id}\" data-action=\"{action}\"")),
                "{id} must bind {action} on the surfaces page"
            );
        }
        for (track, slug) in [
            ("slider.glass-opacity", "glass-opacity"),
            ("slider.glass-blur", "glass-blur"),
            ("slider.taskbar-opacity", "taskbar-opacity"),
        ] {
            assert!(surfaces.contains(&format!("data-action=\"{track}\"")));
            for suffix in ["value", "fill", "thumb"] {
                assert!(
                    surfaces.contains(&format!("id=\"{slug}-{suffix}\"")),
                    "{slug}-{suffix} must exist for the slider"
                );
            }
        }
        assert!(surfaces.contains("id=\"color-taskbarTint-current\""));
        assert!(surfaces.contains("id=\"color-taskbarTint-preset-5\""));
        assert!(surfaces.contains("id=\"color-taskbarTint-selected-5\""));
        assert!(surfaces.contains("id=\"taskbar-tint-live\""));
        assert!(surfaces.contains("Reset glass settings"));
    }

    #[test]
    fn taskbar_material_rows_are_hidden_when_not_applicable() {
        let surfaces = page_between(HTML, "page-surfaces", "page-animations");
        // Inherit and custom-tint modes each hide the row that does not apply; no disabled twins are drawn.
        assert!(!surfaces.contains("taskbar-opacity-off"));
        assert!(!surfaces.contains("taskbar-tint-off"));
        assert!(surfaces.contains("id=\"taskbar-opacity-row\""));
        assert!(surfaces.contains("id=\"taskbar-tint-row\""));
        let live = surfaces
            .split("id=\"taskbar-opacity-live\"")
            .nth(1)
            .expect("live taskbar opacity slider");
        assert!(live.contains("data-action=\"slider.taskbar-opacity\""));
    }

    #[test]
    fn glass_rows_draw_no_element_shadows() {
        let rest = HTML
            .split_once("id=\"glass-dark\"")
            .map(|(_, rest)| rest)
            .expect("glass preset row");
        let glass = rest
            .split_once("Window frame")
            .map_or(rest, |(glass, _)| glass);
        assert!(!glass.contains("shadow"), "glass rows must not use shadows");
    }

    #[test]
    fn sidebar_empty_state_is_one_hidden_status_node_under_the_rows() {
        assert_eq!(HTML.matches("id=\"nav-empty\"").count(), 1);
        let node = HTML
            .split_once("id=\"nav-empty\"")
            .and_then(|(_, rest)| rest.split_once("</div>"))
            .map(|(body, _)| body)
            .expect("nav-empty node");
        assert!(node.contains("No results"), "{node}");
        assert!(node.contains("role=\"status\""), "{node}");
        let about = HTML.find("id=\"nav-about\"").expect("about row");
        assert!(HTML.find("id=\"nav-empty\"").expect("empty node") > about);
        let rule = css_rule(CSS, ".nav-empty");
        assert_eq!(css_value(rule, "color"), Some("var(--text-secondary)"));
        assert_eq!(css_value(rule, "height"), Some("30px"));
    }

    #[test]
    fn appearance_tabs_are_six_pages_in_nav_order_with_unique_ids() {
        let nav = attr_values(HTML, "data-action=\"settings.page.");
        assert_eq!(nav, SETTINGS_PAGES);
        for page in nav {
            let id = format!("id=\"page-{page}\"");
            assert_eq!(HTML.matches(&id).count(), 1, "one section for nav {page}");
        }
        assert!(!HTML.contains("id=\"page-appearance\""));
    }

    #[test]
    fn appearance_sub_pages_have_no_duplicate_controls() {
        let mut ids = attr_values(HTML, "id=\"");
        let total = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(
            ids.len(),
            total,
            "every element id must be unique in settings.html"
        );
        assert!(!HTML.contains("id=\"accent-reset\""));
        assert!(!HTML.contains("settings.accent.reset"));
        assert!(!HTML.contains("Accent preset"));
    }

    #[test]
    fn screensaver_preview_is_labelled_and_uses_the_screensaver_action() {
        assert!(HTML.contains(
            "id=\"screensaver-preview\" data-action=\"settings.screensaver.preview\">Preview</button>"
        ));
    }

    #[test]
    fn start_icon_controls_are_on_the_start_menu_page() {
        let start = page_between(HTML, "page-start-menu", "page-surfaces");
        assert!(
            start.contains("id=\"start-icon-choose\" data-action=\"settings.start-icon.choose\"")
        );
        assert!(
            start.contains("id=\"start-icon-clear\" data-action=\"settings.start-icon.clear\"")
        );
        assert!(start.contains("id=\"start-icon-value\""));
    }

    #[test]
    fn settings_source_preserves_native_canvas_and_page_contract() {
        assert!(css_rule(CSS, "body").contains("width:100%"));
        assert!(css_rule(CSS, ".settings-nav").contains("width:187px"));
        assert!(CSS.contains(".nav-selection { position:absolute; left:8px; width:171px;"));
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

    /// Frozen W2 contract: paging controls, their stable ids and data-actions.
    /// Slot actions (`settings.display.select.N`, `settings.display.slot.N`)
    /// stay slot-relative; the controller maps slot N to page * width + N.
    const PAGER_CONTROLS: &[(&str, &str)] = &[
        ("display-output-prev", "settings.display.outputs.prev"),
        ("display-output-next", "settings.display.outputs.next"),
        ("display-mode-prev", "settings.display.modes.prev"),
        ("display-mode-next", "settings.display.modes.next"),
        (
            "display-resolution-prev",
            "settings.display.resolution.prev",
        ),
        (
            "display-resolution-next",
            "settings.display.resolution.next",
        ),
        ("display-refresh-prev", "settings.display.refresh.prev"),
        ("display-refresh-next", "settings.display.refresh.next"),
        ("taskbar-output-prev", "settings.display.outputs.prev"),
        ("taskbar-output-next", "settings.display.outputs.next"),
    ];

    const PAGER_DISABLED_TWINS: &[&str] = &[
        "display-output-prev-off",
        "display-output-next-off",
        "display-mode-prev-off",
        "display-mode-next-off",
        "display-resolution-prev-off",
        "display-resolution-next-off",
        "display-refresh-prev-off",
        "display-refresh-next-off",
        "taskbar-output-prev-off",
        "taskbar-output-next-off",
    ];

    const PAGER_LABEL_IDS: &[&str] = &[
        "display-output-page-label",
        "display-mode-page-label",
        "display-refresh-page-label",
        "taskbar-output-page-label",
    ];

    const STATE_CLASSES: &[&str] = &[
        "pager-row",
        "pager-step",
        "pager-off",
        "pager-label",
        "is-selected",
        "is-current",
        "is-disabled",
        "is-pending",
        "is-error",
    ];

    #[test]
    fn pager_controls_have_stable_ids_and_data_actions() {
        for (id, action) in PAGER_CONTROLS {
            assert!(
                HTML.contains(&format!("id=\"{id}\" data-action=\"{action}\"")),
                "pager control {id} must bind data-action {action}"
            );
        }
    }

    #[test]
    fn pager_action_names_in_markup_match_the_frozen_contract() {
        let markup_actions = attr_values(HTML, "data-action=\"")
            .into_iter()
            .filter(|action| {
                action.starts_with("settings.display.outputs.")
                    || action.starts_with("settings.display.modes.")
            });
        for action in markup_actions {
            assert!(
                PAGER_CONTROLS
                    .iter()
                    .any(|(_, expected)| *expected == action),
                "markup paging action {action} is not in the frozen contract"
            );
        }
    }

    #[test]
    fn pager_disabled_states_are_inert_non_button_twins() {
        for id in PAGER_DISABLED_TWINS {
            assert!(
                HTML.contains(&format!(
                    "<div class=\"pager-off is-disabled\" id=\"{id}\">"
                )),
                "disabled pager twin {id} must be an inert div with no data-action"
            );
        }
    }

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
    fn pager_actions_have_settings_dispatch_branches() {
        for (_, action) in PAGER_CONTROLS {
            assert!(
                DISPATCH.contains(&format!("\"{action}\"")),
                "pager action {action} must have a dispatch branch in lib.rs (W2)"
            );
        }
    }

    #[test]
    fn state_classes_are_styled_and_applied_in_the_markup() {
        for class in STATE_CLASSES {
            assert!(
                CSS.contains(&format!(".{class} {{")),
                "state class .{class} must be styled in settings.css"
            );
        }
        assert!(HTML.contains("class=\"settings-inline-error is-error\""));
        assert!(!HTML.contains("id=\"display-confirm\""));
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
    fn scroll_pages_have_auto_height_so_content_extent_is_measured() {
        // Render-core measures scroll extent from auto-height content; a
        // percent height resolves against an unbounded probe (~3e35 px) and
        // wheel scrolling never reaches a clamp.
        let page = css_rule(CSS, ".settings-page");
        assert_eq!(
            css_value(page, "height"),
            None,
            "page must not declare height"
        );
        assert_eq!(css_value(page, "bottom"), Some("0"));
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
    fn inline_error_footer_truncates_long_messages_with_an_ellipsis() {
        // Raw D-Bus errors are long single-line strings; without ellipsis the nowrap run spills
        // past the window edge in the X11 renderer.
        let footer = css_rule(CSS, ".settings-inline-error");
        assert_eq!(css_value(footer, "white-space"), Some("nowrap"));
        assert_eq!(css_value(footer, "overflow"), Some("hidden"));
        assert_eq!(css_value(footer, "text-overflow"), Some("ellipsis"));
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

    /// Acceleration is a two-choice segment control (Flat / Adaptive), labels only, and the
    /// segments are not a toggle or a select box.
    #[test]
    fn acceleration_profile_is_a_flat_adaptive_segment_pair() {
        let mouse = page_between(HTML, "page-mouse", "page-fonts");
        for (id, action) in [
            ("pointer-accel-flat", "settings.pointer.profile.flat"),
            (
                "pointer-accel-adaptive",
                "settings.pointer.profile.adaptive",
            ),
        ] {
            assert!(
                mouse.contains(&format!("id=\"{id}\" data-action=\"{action}\"")),
                "{id} must be a segment that writes its profile"
            );
        }
        assert!(
            !HTML.contains("id=\"pointer-acceleration-value\""),
            "the acceleration select box was replaced by the segment pair"
        );
        assert!(
            !PROJECTED_TEXT_IDS.contains(&"pointer-acceleration-value"),
            "the acceleration row is no longer a projected text target"
        );
        // Labels only, as on Plasma's pointer page: the row carries no explanatory note.
        let start = HTML
            .find("data-setting=\"pointerRawInput\"")
            .expect("acceleration row");
        let end = start
            + HTML[start..]
                .find("data-setting=\"pointerLeftHanded\"")
                .expect("next row");
        assert!(
            !HTML[start..end].contains("setting-note"),
            "the acceleration row must not carry an explanatory caption"
        );
    }
}
