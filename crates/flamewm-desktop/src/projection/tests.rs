use super::*;
use flamewm_integrations_linux::icons::{IconLookupPurpose, IconOrigin};
use flamewm_ui_x11::RuntimeImage;
use std::path::Path;

// No-op `UiDocumentAccess` methods shared by every probe below; each probe
// lists only the methods it records or overrides.
macro_rules! noop_document_common {
    () => {
        fn text(&mut self, _: &str, _: String) -> Result<(), String> {
            Ok(())
        }
        fn image_rgb8(&mut self, _: &str, _: RuntimeImage) -> Result<(), String> {
            Ok(())
        }
        fn toggle(&mut self, _: &str, _: &str, _: bool) -> Result<(), String> {
            Ok(())
        }
        fn position(&mut self, _: &str, _: f32, _: f32) -> Result<(), String> {
            Ok(())
        }
        fn size(&mut self, _: &str, _: f32, _: f32) -> Result<(), String> {
            Ok(())
        }
        fn border(&mut self, _: &str, _: UiColor) -> Result<(), String> {
            Ok(())
        }
        fn background_clear(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn border_clear(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn foreground(&mut self, _: &str, _: UiColor) -> Result<(), String> {
            Ok(())
        }
        fn foreground_clear(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn overflow(
            &mut self,
            _: &str,
            _: flamewm_ui_x11::Overflow,
            _: flamewm_ui_x11::Overflow,
        ) -> Result<(), String> {
            Ok(())
        }
        fn font_size(&mut self, _: &str, _: f32) -> Result<(), String> {
            Ok(())
        }
        fn font_weight(&mut self, _: &str, _: u16) -> Result<(), String> {
            Ok(())
        }
    };
}

#[test]
fn projection_caret_is_display_only_and_model_stays_raw() {
    assert_eq!(caret_text("abc", true), "abc|");
    assert_eq!(caret_text("abc", false), "abc");
    assert_eq!(caret_text("", true), "|");
}

#[test]
fn sticky_text_never_draws_horizontal_scrollbar() {
    let css = include_str!("../../../../ui/desktop/desktop.css");
    let rule = css
        .lines()
        .find(|line| line.starts_with(".sticky-text {"))
        .expect(".sticky-text rule");
    assert!(rule.contains("overflow-x:hidden"), "{rule}");
    assert!(
        rule.contains("overflow:auto"),
        "vertical scroll kept: {rule}"
    );
}

#[test]
fn sticky_resize_handles_centre_on_outer_corner() {
    // Handles are positioned against the padding box, which sits 1px inside
    // the note's border. A 10px handle centred on the outer corner therefore
    // needs a -6px offset on both edges it anchors to (1 + 5 = 6).
    let css = include_str!("../../../../ui/desktop/desktop.css");
    for (corner, horizontal, vertical) in [
        ("nw", "left", "top"),
        ("ne", "right", "top"),
        ("sw", "left", "bottom"),
        ("se", "right", "bottom"),
    ] {
        let selector = format!("sticky-resize-{corner}");
        assert_eq!(css_px(css, &selector, "width"), 10, "{selector} width");
        assert_eq!(css_px(css, &selector, "height"), 10, "{selector} height");
        assert_eq!(
            css_px(css, &selector, horizontal),
            -6,
            "{selector} {horizontal}"
        );
        assert_eq!(
            css_px(css, &selector, vertical),
            -6,
            "{selector} {vertical}"
        );
    }
}

#[test]
fn arbitrary_directory_keeps_generic_folder_semantic() {
    assert_eq!(icon_semantic(DesktopItemKind::Directory), "directory");
    assert_ne!(icon_semantic(DesktopItemKind::Directory), "home");
}

/// Resolver over the workspace packaged assets with no user icon data.
fn workspace_resolver() -> (PathBuf, IconResolver) {
    let packaged_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root");
    let missing_data = std::env::temp_dir().join("flamewm-projection-no-such-data-dir");
    let resolver = IconResolver::new(
        packaged_root.clone(),
        vec!["hicolor".to_owned()],
        vec![missing_data],
        0,
    );
    (packaged_root, resolver)
}

#[test]
fn slot_ids_are_cached_and_cover_every_glyph_kind() {
    assert_eq!(item_slot_id(0), "desktop-item-0");
    assert_eq!(item_slot_id(SLOT_COUNT - 1), "desktop-item-127");
    assert!(
        std::ptr::eq(slot_ids(3), slot_ids(3)),
        "node ids must be built once, not per projection"
    );
    let ids = slot_ids(2);
    assert_eq!(ids.glyphs.len(), ICON_KINDS.len());
    assert_eq!(ids.glyphs[0], "desktop-glyph-2-directory");
    assert_eq!(ids.label_lines[1], "desktop-label-2-line-2");
}

#[test]
fn file_item_semantic_icon_is_packaged_document_not_brand_fallback() {
    let (packaged_root, mut resolver) = workspace_resolver();
    let name = icon_name(DesktopItemKind::File);
    let raster = resolver
        .prepare_semantic(name, IconSize::new(ICON_TILE_PX, ICON_TILE_PX))
        .expect("file icon must resolve");
    assert_ne!(
        raster.origin,
        IconOrigin::PackagedFallback,
        "file icon must not fall through to the brand fallback"
    );
    assert_ne!(raster.origin, IconOrigin::PackagedFlame);
    assert_eq!(raster.origin, IconOrigin::PackagedBreeze);
    let expected = packaged_root
        .join("assets/web/breeze")
        .join(format!("{name}.svg"));
    assert!(
        expected.is_file(),
        "packaged document icon missing on disk: {}",
        expected.display()
    );
    assert_eq!(Path::new(&*raster.source), expected.as_path());
}

#[test]
fn directory_item_icon_resolves_to_packaged_folder_not_document_edit() {
    let (packaged_root, mut resolver) = workspace_resolver();
    let name = icon_name(DesktopItemKind::Directory);
    assert_eq!(name, "folder");
    let raster = resolver
        .prepare_semantic(name, IconSize::new(ICON_TILE_PX, ICON_TILE_PX))
        .expect("directory icon must resolve");
    assert_eq!(
        Path::new(&*raster.source),
        packaged_root.join("assets/web/breeze/folder.svg").as_path(),
        "directory must render folder.svg, not the file pencil"
    );
    assert_ne!(
        ParallelIconService::icon_key(DesktopItemKind::Directory, None),
        ParallelIconService::icon_key(DesktopItemKind::File, None),
        "directory and file slots must not share an icon cache key"
    );
}

#[test]
fn tile_geometry_stays_centered_in_generated_tile() {
    assert_eq!(DESKTOP_TILE_WIDTH, 82.0);
    assert_eq!(DESKTOP_TILE_HEIGHT, 82.0);
}

/// Reads an integer `prop:Npx` declaration from the body of `.<selector> { ... }`.
fn css_px(css: &str, selector: &str, prop: &str) -> i32 {
    let head = format!(".{selector} {{");
    let start = css
        .find(&head)
        .unwrap_or_else(|| panic!("missing rule {head}"))
        + head.len();
    let body = &css[start..start + css[start..].find('}').expect("unclosed rule")];
    let key = format!("{prop}:");
    let value_start = body
        .find(&key)
        .unwrap_or_else(|| panic!("missing {prop} in {selector}"))
        + key.len();
    let value: String = body[value_start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    value.parse().expect("integer px value")
}

#[test]
fn desktop_label_is_horizontally_centered_in_item_padding_box() {
    // The item is 82px with a 1px border, so its padding box is 80px wide.
    // A centered label satisfies left * 2 + width == padding box width.
    let css = include_str!("../../../../ui/desktop/desktop.css");
    let padding_box = DESKTOP_TILE_WIDTH as i32 - 2;
    let left = css_px(css, "desktop-label", "left");
    let width = css_px(css, "desktop-label", "width");
    assert_eq!(
        left * 2 + width,
        padding_box,
        "label box (left={left}, width={width}) is off-center in {padding_box}px item"
    );
}

#[test]
fn desktop_label_line_centers_text_within_its_box() {
    // The label line is overflow:hidden and sized to the label box; centering
    // keeps the text inside that box when the estimate fits (see text_layout).
    let css = include_str!("../../../../ui/desktop/desktop.css");
    let head = ".desktop-label-line {";
    let start = css.find(head).expect("missing .desktop-label-line") + head.len();
    let body = &css[start..start + css[start..].find('}').expect("unclosed rule")];
    assert!(
        body.contains("justify-content:center"),
        "label line must center text in its box, got: {body}"
    );
}

#[test]
fn launcher_metadata_prefers_icon_value_then_kind_default() {
    assert_eq!(
        launcher_icon_name(DesktopItemKind::File, Some("  ")),
        "document-edit"
    );
    assert_eq!(
        launcher_icon_name(DesktopItemKind::File, Some("editor")),
        "editor"
    );
}

struct LayerProbe {
    layers: Vec<(String, i32)>,
}

impl UiDocumentAccess for LayerProbe {
    noop_document_common!();
    fn image_rgba8(&mut self, _: &str, _: RuntimeImage) -> Result<(), String> {
        Ok(())
    }
    fn visible(&mut self, _: &str, _: bool) -> Result<(), String> {
        Ok(())
    }
    fn background(&mut self, _: &str, _: UiColor) -> Result<(), String> {
        Ok(())
    }
    fn layer(&mut self, id: &str, layer: UiLayer) -> Result<(), String> {
        self.layers.push((id.to_owned(), layer.z_index()));
        Ok(())
    }
}

#[derive(Default)]
struct MenuShapeProbe {
    corners: Vec<(String, f32)>,
    fills: Vec<(String, UiColor)>,
    backdrops: Vec<(String, Option<u8>)>,
}

impl UiDocumentAccess for MenuShapeProbe {
    noop_document_common!();
    fn image_rgba8(&mut self, _: &str, _: RuntimeImage) -> Result<(), String> {
        Ok(())
    }
    fn visible(&mut self, _: &str, _: bool) -> Result<(), String> {
        Ok(())
    }
    fn background(&mut self, id: &str, color: UiColor) -> Result<(), String> {
        self.fills.push((id.to_owned(), color));
        Ok(())
    }
    fn corner_radius(&mut self, id: &str, radius_px: f32) -> Result<(), String> {
        self.corners.push((id.to_owned(), radius_px));
        Ok(())
    }
    fn node_backdrop(&mut self, id: &str, blur_percent: Option<u8>) -> Result<(), String> {
        self.backdrops.push((id.to_owned(), blur_percent));
        Ok(())
    }
    fn layer(&mut self, _: &str, _: UiLayer) -> Result<(), String> {
        Ok(())
    }
}

fn menu_snapshot(decoration: Option<&str>, opacity: Option<u8>) -> SettingsSnapshot {
    let mut snapshot = SettingsSnapshot::new(1);
    // These cases pin the translucent glass path, so they opt out of the flat default.
    snapshot
        .values
        .insert("reduceTransparency".into(), SettingValue::Boolean(false));
    if let Some(value) = decoration {
        snapshot
            .values
            .insert("decoration".into(), SettingValue::Text(value.into()));
    }
    if let Some(percent) = opacity {
        snapshot
            .values
            .insert("surfaceOpacity".into(), SettingValue::Percent(percent));
    }
    snapshot
}

#[test]
fn every_desktop_menu_root_takes_decoration_radius_and_surface_fill() {
    let snapshot = menu_snapshot(Some("squared"), Some(50));
    let mut probe = MenuShapeProbe::default();
    for id in MENU_SURFACE_IDS {
        project_menu_surface(&mut probe, id, &snapshot).expect("project menu");
    }
    assert_eq!(probe.corners.len(), MENU_SURFACE_IDS.len());
    for (id, radius) in &probe.corners {
        let expected = if id == "desktop-convert-wheel" {
            164.0
        } else {
            0.0
        };
        assert_eq!(
            *radius, expected,
            "only the radial wheel keeps its circular shape: {id}"
        );
    }
    for (id, color) in &probe.fills {
        // 50% of 255 is 127.5; the surface alpha rounds half up (see surface_fill).
        assert_eq!(color.a, 128, "surfaceOpacity 50% must reach {id}");
    }
}

#[test]
fn every_desktop_menu_root_gets_node_backdrop_from_surface_blur() {
    let mut snapshot = menu_snapshot(None, None);
    snapshot
        .values
        .insert("surfaceBlurPercent".into(), SettingValue::Percent(40));
    let mut probe = MenuShapeProbe::default();
    for id in MENU_SURFACE_IDS {
        project_menu_surface(&mut probe, id, &snapshot).expect("project menu");
    }
    assert_eq!(probe.backdrops.len(), MENU_SURFACE_IDS.len());
    for (id, blur) in &probe.backdrops {
        assert_eq!(*blur, Some(40), "surfaceBlurPercent must reach {id}");
    }
}

#[test]
fn zero_surface_blur_and_hidden_menu_clear_node_backdrop() {
    let mut snapshot = menu_snapshot(None, None);
    snapshot
        .values
        .insert("surfaceBlurPercent".into(), SettingValue::Percent(0));
    let mut probe = MenuShapeProbe::default();
    project_menu_surface(&mut probe, "desktop-menu", &snapshot).expect("project menu");
    clear_menu_backdrop(&mut probe, "desktop-confirm").expect("clear");
    assert_eq!(
        probe.backdrops,
        vec![
            ("desktop-menu".to_owned(), Some(0)),
            ("desktop-confirm".to_owned(), None),
        ]
    );
}

#[test]
fn desktop_menu_radius_defaults_to_rounded_twelve() {
    for snapshot in [
        menu_snapshot(None, None),
        menu_snapshot(Some("rounded"), None),
    ] {
        let mut probe = MenuShapeProbe::default();
        project_menu_surface(&mut probe, "desktop-menu", &snapshot).expect("project menu");
        assert_eq!(probe.corners, vec![("desktop-menu".to_owned(), 12.0)]);
    }
}

fn layer_of(probe: &LayerProbe, id: &str) -> i32 {
    probe
        .layers
        .iter()
        .find(|(entry, _)| entry == id)
        .map(|(_, z)| *z)
        .expect("layer assigned")
}

#[test]
fn document_layers_order_wallpaper_below_item_below_menu_below_modal() {
    let mut probe = LayerProbe { layers: Vec::new() };
    assign_document_layers(&mut probe).expect("assign layers");
    let root = layer_of(&probe, "desktop");
    let wallpaper = layer_of(&probe, "desktop-wallpaper-selection");
    let watermark = layer_of(&probe, "desktop-watermark");
    let item = layer_of(&probe, "desktop-item-0");
    let selection = layer_of(&probe, "desktop-selection");
    let sticky_preview = layer_of(&probe, "sticky-move-preview");
    let sticky = layer_of(&probe, "sticky-1");
    // The blank, entry, sticky and wheel menus are popup windows now; the desktop-hosted popover
    // layer is the inline rename editor.
    let menu = layer_of(&probe, "desktop-rename");
    let modal = layer_of(&probe, "desktop-confirm");
    let rename = layer_of(&probe, "desktop-rename");
    assert_eq!(root, UiLayer::SurfaceBackground.z_index());
    assert_eq!(wallpaper, UiLayer::Background.z_index());
    assert_eq!(watermark, UiLayer::Content.z_index());
    assert!(root < wallpaper);
    assert!(wallpaper < watermark);
    assert!(watermark <= item);
    assert!(wallpaper < item);
    assert!(item < selection);
    assert!(selection < menu);
    assert!(menu < modal);
    assert_eq!(sticky, UiLayer::Floating.z_index());
    assert_eq!(sticky_preview, sticky);
    // Menu hit-test wins: popover layer above content/selection.
    assert!(menu > item && menu > selection);
    // The inline rename editor paints above the items it edits, like the menus.
    assert!(rename > item && rename > selection);
    assert_eq!(rename, menu);
}

#[derive(Default)]
struct VisibilityProbe {
    hidden: Vec<String>,
    shown: Vec<String>,
    pixels: Option<Arc<Vec<u8>>>,
}

#[test]
fn default_and_custom_image_presentations_project_independent_of_setting_text() {
    let image = WallpaperPresentation::Image(WallpaperRaster {
        source: "packaged/default.webp".to_owned(),
        width: 1,
        height: 1,
        pixels: Arc::new(vec![0, 0, 0, 255]),
    });
    let mut probe = VisibilityProbe::default();
    project_background(&mut probe, &image).expect("project image");
    assert!(
        probe
            .shown
            .contains(&"desktop-wallpaper-selection".to_owned())
    );
    assert!(probe.shown.contains(&"desktop-watermark".to_owned()));
    assert!(!probe.hidden.contains(&"desktop-watermark".to_owned()));

    let retired = Arc::downgrade(probe.pixels.as_ref().expect("projected pixels"));
    drop(image);
    project_background(&mut probe, &WallpaperPresentation::DefaultBlackWatermark)
        .expect("project reset fallback");
    assert!(
        probe
            .hidden
            .contains(&"desktop-wallpaper-selection".to_owned())
    );
    assert!(
        retired.upgrade().is_none(),
        "hidden wallpaper pixels are released",
    );
}

impl UiDocumentAccess for VisibilityProbe {
    noop_document_common!();
    fn image_rgba8(&mut self, _: &str, _: RuntimeImage) -> Result<(), String> {
        Ok(())
    }
    fn image_rgba8_shared(
        &mut self,
        _: &str,
        _: String,
        _: u32,
        _: u32,
        pixels: Arc<Vec<u8>>,
    ) -> Result<(), String> {
        self.pixels = Some(pixels);
        Ok(())
    }
    fn visible(&mut self, id: &str, visible: bool) -> Result<(), String> {
        if visible {
            self.shown.push(id.to_owned());
        } else {
            self.hidden.push(id.to_owned());
        }
        Ok(())
    }
    fn background(&mut self, _: &str, _: UiColor) -> Result<(), String> {
        Ok(())
    }
    fn layer(&mut self, _: &str, _: UiLayer) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Default)]
struct WallpaperImageProbe {
    sent: Vec<Vec<u8>>,
    shared: Vec<Arc<Vec<u8>>>,
    fail_next: bool,
}

impl UiDocumentAccess for WallpaperImageProbe {
    noop_document_common!();
    fn image_rgba8(&mut self, _: &str, image: RuntimeImage) -> Result<(), String> {
        if std::mem::take(&mut self.fail_next) {
            return Err("rejected".to_owned());
        }
        self.sent.push(image.pixels);
        Ok(())
    }
    fn image_rgba8_shared(
        &mut self,
        _: &str,
        _: String,
        _: u32,
        _: u32,
        pixels: Arc<Vec<u8>>,
    ) -> Result<(), String> {
        if std::mem::take(&mut self.fail_next) {
            return Err("rejected".to_owned());
        }
        self.sent.push(pixels.as_ref().clone());
        self.shared.push(pixels);
        Ok(())
    }
    fn visible(&mut self, _: &str, _: bool) -> Result<(), String> {
        Ok(())
    }
    fn background(&mut self, _: &str, _: UiColor) -> Result<(), String> {
        Ok(())
    }
    fn layer(&mut self, _: &str, _: UiLayer) -> Result<(), String> {
        Ok(())
    }
}

fn wallpaper_raster(fill: u8) -> WallpaperRaster {
    WallpaperRaster {
        source: "custom.webp".to_owned(),
        width: 1,
        height: 1,
        pixels: Arc::new(vec![fill, fill, fill, 255]),
    }
}

#[test]
fn unchanged_wallpaper_skips_clone_and_changed_wallpaper_resends() {
    let first = wallpaper_raster(10);
    let same = wallpaper_raster(10);
    let changed = wallpaper_raster(200);
    let mut cache = None;
    let mut probe = WallpaperImageProbe::default();

    project_wallpaper_image(&mut probe, &mut cache, &first).expect("first projection");
    assert_eq!(probe.sent, vec![vec![10, 10, 10, 255]]);
    assert!(
        Arc::ptr_eq(&probe.shared[0], &first.pixels),
        "projection must hand over the loader buffer, not a copy"
    );

    // Same loader raster: no image write, document keeps the prior pixels.
    project_wallpaper_image(&mut probe, &mut cache, &first).expect("unchanged projection");
    assert_eq!(probe.sent.len(), 1, "unchanged wallpaper must not resend");

    // Equal content in a new buffer is a new raster and resends.
    project_wallpaper_image(&mut probe, &mut cache, &same).expect("reloaded projection");
    assert_eq!(probe.sent.len(), 2, "replaced raster must resend");

    project_wallpaper_image(&mut probe, &mut cache, &changed).expect("changed projection");
    assert_eq!(probe.sent.last(), Some(&vec![200, 200, 200, 255]));
    assert_eq!(probe.sent.len(), 3);
}

#[test]
fn rejected_wallpaper_write_is_retried_on_next_projection() {
    let raster = wallpaper_raster(42);
    let mut cache = None;
    let mut probe = WallpaperImageProbe {
        fail_next: true,
        ..WallpaperImageProbe::default()
    };
    assert!(project_wallpaper_image(&mut probe, &mut cache, &raster).is_err());
    project_wallpaper_image(&mut probe, &mut cache, &raster).expect("retry");
    assert_eq!(probe.sent.len(), 1);
}

#[test]
fn transient_visibility_hides_all_transient_nodes_before_first_paint() {
    let mut probe = VisibilityProbe::default();
    initialize_transient_visibility(&mut probe).expect("hide transients");
    for id in TRANSIENT_HIDDEN_IDS {
        assert!(probe.hidden.contains(&id.to_owned()), "hides {id}");
    }
    assert_eq!(probe.shown, [] as [std::string::String; 0]);
    // Showing one restores its authored display; unrelated nodes untouched.
    probe
        .visible("desktop-menu", true)
        .expect("show restores authored display");
    assert_eq!(probe.shown, vec!["desktop-menu".to_owned()]);
}

#[test]
fn transient_ids_exist_in_compiled_document_and_every_authored_overlay_is_covered() {
    // Overlays authored without `hidden` in ui/desktop/index.html or build.rs. Each must be in
    // the startup guard, or it paints at the origin on the first frame.
    const AUTHORED_OVERLAYS: [&str; 2] = ["widget-gallery", "widget-config"];
    let mut document = flamewm_ui_x11::decode_document(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/flamewm-desktop.rwr"
    )))
    .expect("decode compiled desktop document");
    for id in TRANSIENT_HIDDEN_IDS {
        assert!(
            document.visible(id, false).is_ok(),
            "TRANSIENT_HIDDEN_IDS entry {id} is missing from the compiled desktop document"
        );
    }
    for id in AUTHORED_OVERLAYS {
        assert!(
            TRANSIENT_HIDDEN_IDS.contains(&id),
            "authored overlay {id} is not hidden at startup"
        );
    }
}

#[test]
fn compiled_desktop_document_has_only_canonical_sticky_slots() {
    let mut document = flamewm_ui_x11::decode_document(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/flamewm-desktop.rwr"
    )))
    .expect("decode compiled desktop document");

    assert!(
        document.visible("sticky-note", false).is_err(),
        "compiled desktop document must not contain the legacy sticky-note node"
    );

    for slot in 1..=STICKY_SLOT_COUNT {
        let note_id = format!("sticky-{slot}");
        assert!(
            document.visible(&note_id, false).is_ok(),
            "compiled desktop document must contain canonical sticky note {slot}"
        );
        let text_id = format!("sticky-{slot}-text");
        assert!(
            document.text(&text_id, String::new()).is_ok(),
            "compiled desktop document must contain canonical sticky text target {slot}"
        );
    }
    assert!(
        document
            .visible(&format!("sticky-{}", STICKY_SLOT_COUNT + 1), false)
            .is_err(),
        "compiled desktop document must not contain a slot beyond the canonical count"
    );
}

#[test]
fn drag_threshold_gates_selection_overlay_show_hide() {
    use flamewm_desktop_core::layout::threshold_passed;
    use flamewm_desktop_core::selection::rubber_visible;
    // Below 5px Euclidean threshold: overlay stays hidden.
    assert!(!threshold_passed(3.0, 3.9));
    assert!(!rubber_visible(3.0, 3.9));
    // At/above threshold: overlay shows.
    assert!(threshold_passed(3.0, 4.0));
    assert!(rubber_visible(3.0, 4.0));
    assert!(rubber_visible(-6.0, 0.0));
}

#[test]
fn entry_menu_is_a_popup_window_not_a_desktop_document_layer() {
    // The entry and sticky menus live in the menu popup window, so the desktop document owns no
    // layer or first-paint guard for them.
    let mut probe = VisibilityProbe::default();
    initialize_transient_visibility(&mut probe).expect("hide transients");
    assert!(
        !probe.hidden.contains(&"sticky-menu".to_owned()),
        "sticky-menu is a popup node"
    );
    assert!(
        !probe.hidden.contains(&"desktop-entry-menu".to_owned()),
        "entry menu is not a desktop node"
    );
    let mut layers = LayerProbe { layers: Vec::new() };
    assign_document_layers(&mut layers).expect("assign layers");
    assert!(
        layers
            .layers
            .iter()
            .all(|(entry, _)| entry != "desktop-entry-menu"),
        "entry menu must not be assigned a desktop layer"
    );
}

#[test]
fn icon_purpose_routes_launcher_override_to_application() {
    assert_eq!(
        icon_purpose(DesktopItemKind::DesktopLauncher, true),
        IconLookupPurpose::Application
    );
    assert_eq!(
        icon_purpose(DesktopItemKind::DesktopLauncher, false),
        IconLookupPurpose::Semantic
    );
    assert_eq!(
        icon_purpose(DesktopItemKind::Directory, true),
        IconLookupPurpose::Semantic
    );
    assert_eq!(
        icon_purpose(DesktopItemKind::File, false),
        IconLookupPurpose::Semantic
    );
    assert_eq!(
        icon_purpose(DesktopItemKind::TrashPseudo, false),
        IconLookupPurpose::Semantic
    );
}

/// Polls `apply_icon_theme` until the requested chain is installed.
/// `THEME_GENERATION` is process-global and each service numbers its own generations, so
/// parallel theme tests race on it. Tests that read or bump it take this lock.
static THEME_STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn await_icon_theme(icons: &mut ParallelIconService, theme: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !icons.apply_icon_theme(theme) {
        assert!(
            std::time::Instant::now() < deadline,
            "requested icon theme must install within deadline"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn apply_icon_theme_installs_requested_chain_and_bumps_generation() {
    let _theme_guard = THEME_STATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut icons = ParallelIconService::spawn(
        std::env::temp_dir().join("flamewm-projection-apply-theme-no-such-root"),
    );
    // Generations number per service, while the mirror is process-wide and keeps the value
    // left by whichever test ran before. Compare against this service's own generation.
    let before = icons.service.shared_index().generation;
    await_icon_theme(&mut icons, "flame-apply-no-such-theme");
    let installed = icons.service.shared_index().generation;
    assert!(installed > before);
    assert_eq!(THEME_GENERATION.load(Ordering::Acquire), installed);
    assert_eq!(
        icons.service.shared_index().theme_names,
        flamewm_integrations_linux::icons::theme_chain(Some("flame-apply-no-such-theme"))
    );
}

#[test]
fn pending_theme_chain_resolves_once_per_theme_until_it_changes() {
    let calls = std::cell::Cell::new(0_u32);
    let resolve = |name: &str| {
        calls.set(calls.get() + 1);
        vec![name.to_owned(), "hicolor".to_owned()]
    };
    let mut pending = None;

    let first = pending_theme_chain(&mut pending, "alpha", resolve);
    assert_eq!(first, ["alpha", "hicolor"]);
    // The caller stores the chain while the rebuild is pending; the next tick reuses it.
    pending = Some(("alpha".to_owned(), first.clone()));
    let again = pending_theme_chain(&mut pending, "alpha", resolve);
    assert_eq!(again, first);
    assert_eq!(
        calls.get(),
        1,
        "a pending theme must not resolve its chain again"
    );
    assert!(
        pending.is_none(),
        "taking the chain empties the slot until the caller stores it"
    );

    pending = Some(("alpha".to_owned(), again));
    let other = pending_theme_chain(&mut pending, "beta", resolve);
    assert_eq!(other, ["beta", "hicolor"]);
    assert_eq!(calls.get(), 2, "a different theme name resolves afresh");
}

#[test]
fn apply_icon_theme_stays_satisfied_after_watch_refresh() {
    let _theme_guard = THEME_STATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A watch refresh rebuilds from the installed chain, so the pending icon theme request
    // must still read as satisfied; otherwise icon_theme_pending would stay true and retry
    // request_theme_change on every tick.
    let mut icons = ParallelIconService::spawn(
        std::env::temp_dir().join("flamewm-projection-watch-after-apply-no-such-root"),
    );
    await_icon_theme(&mut icons, "flame-watch-after-apply-no-such-theme");
    for _ in 0..3 {
        icons.refresh_theme();
        assert!(icons.apply_icon_theme("flame-watch-after-apply-no-such-theme"));
    }
}

#[test]
fn refresh_theme_unchanged_index_returns_false_and_keeps_mirror() {
    let _theme_guard = THEME_STATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut icons = ParallelIconService::spawn(
        std::env::temp_dir().join("flamewm-projection-refresh-theme-no-such-root"),
    );
    let before = THEME_GENERATION.load(Ordering::Acquire);
    assert!(!icons.refresh_theme());
    assert_eq!(THEME_GENERATION.load(Ordering::Acquire), before);
}

#[test]
fn images_documents_archives_use_distinct_icons() {
    assert_eq!(file_icon_name(Path::new("tree.PNG")), "image-png");
    assert_eq!(file_icon_name(Path::new("tree.webp")), "image-webp");
    assert_eq!(file_icon_name(Path::new("report.pdf")), "application-pdf");
    assert_eq!(file_icon_name(Path::new("notes.md")), "text-markdown");
    assert_eq!(file_icon_name(Path::new("data.zip")), "application-zip");
    assert_eq!(file_icon_name(Path::new("untitled")), "text-x-generic");
}

#[test]
fn ghost_alpha_fades_actual_pixels_without_colorkey() {
    let mut pixels = vec![17, 29, 47, 255, 101, 67, 23, 128, 1, 2, 3, 0];
    fade_ghost_pixels(&mut pixels);
    assert_eq!(pixels, vec![17, 29, 47, 128, 101, 67, 23, 64, 1, 2, 3, 0]);
}

#[test]
fn text_shadow_setting_defaults_on_and_only_false_turns_it_off() {
    let mut settings = SettingsSnapshot::new(1);
    assert!(text_shadow_enabled(&settings));
    settings
        .values
        .insert("textShadow".into(), SettingValue::Boolean(false));
    assert!(!text_shadow_enabled(&settings));
    settings
        .values
        .insert("textShadow".into(), SettingValue::Text("false".into()));
    assert!(text_shadow_enabled(&settings));
}

#[test]
fn global_font_defaults_read_typed_live_values_and_bound_size_offset() {
    let mut settings = SettingsSnapshot::new(1);
    settings
        .values
        .insert("fontSizeOffset".into(), SettingValue::Integer(3));
    settings
        .values
        .insert("fontBold".into(), SettingValue::Boolean(true));
    assert_eq!(global_font_defaults(&settings), (3.0, true));

    settings
        .values
        .insert("fontSizeOffset".into(), SettingValue::Integer(99));
    assert_eq!(global_font_defaults(&settings), (4.0, true));
    settings
        .values
        .insert("fontBold".into(), SettingValue::Text("true".into()));
    assert_eq!(global_font_defaults(&settings), (4.0, false));
}
