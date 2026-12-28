use flamewm_api::Point;
use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_desktop_core::model::DesktopItemKind;
use flamewm_desktop_core::presentation::desktop_label_lines;
use flamewm_integrations_linux::icon_service::{IconJob, IconPriority, IconService};
use flamewm_integrations_linux::icons::{
    IconKey, IconRequest, IconResolver, IconSize, Rgba8Raster,
};
use flamewm_ui_core::context_menu::{menu_surface, surface_fill};
use flamewm_ui_core::style::UiLayer;
use flamewm_ui_x11::{UiColor, UiDocumentAccess};

#[cfg(test)]
use crate::entry::icon_names::icon_name;
use crate::entry::icon_names::icon_semantic;
pub use crate::entry::icon_names::{file_icon_name, icon_purpose, launcher_icon_name};
use crate::entry::icon_raster::{ICON_TILE_PX, fade_ghost_pixels, flame_fallback_raster};
use crate::entry::wallpaper_loader::{WallpaperPresentation, WallpaperRaster};
use crate::entry::wallpaper_stamp::{
    WALLPAPER_STAMP, WallpaperStamp, wallpaper_matches, wallpaper_stamp,
};
use flamewm_ui_x11::RuntimeImage;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Snapshot of the canonical icon theme generation (`IconLookupIndex::generation`)
/// for [`ParallelIconService::icon_key`], which stays a static constructor for its
/// existing callers. It crosses the worker boundary into the static key path, so it
/// is kept as a mirror: written only by the install paths below, from
/// [`IconService::theme_generation`].
static THEME_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Current icon theme generation snapshot; a change invalidates every projected tile.
pub fn theme_generation() -> u64 {
    THEME_GENERATION.load(Ordering::Acquire)
}

const ICON_KINDS: [&str; 5] = ["directory", "desktop-launcher", "file", "symlink", "trash"];
const LABEL_WIDTH_PX: f32 = 76.0;
const LABEL_FONT_SIZE_PX: f32 = 13.0;
pub const DESKTOP_TILE_WIDTH: f32 = 82.0;
pub const DESKTOP_TILE_HEIGHT: f32 = 82.0;
pub const STICKY_SLOT_COUNT: usize = 16;
fn scaled_icon_px(scale: u16) -> u32 {
    (ICON_TILE_PX * u32::from(scale) + 50) / 100
}

pub fn project_background(
    document: &mut impl UiDocumentAccess,
    presentation: &WallpaperPresentation,
) -> Result<(), String> {
    let has_image = matches!(presentation, WallpaperPresentation::Image(_));
    let (background, watermark) = match presentation {
        WallpaperPresentation::Solid([r, g, b]) => (
            UiColor {
                r: *r,
                g: *g,
                b: *b,
                a: 255,
            },
            false,
        ),
        _ => (
            UiColor {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            },
            true,
        ),
    };
    document.background("desktop", background)?;
    document.visible("desktop-watermark", watermark)?;
    document.visible("desktop-wallpaper-selection", has_image)?;
    let mut stamp = WALLPAPER_STAMP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match presentation {
        WallpaperPresentation::Image(raster) => {
            project_wallpaper_image(document, &mut stamp, raster)?;
        }
        _ if stamp.is_some() => {
            // Keep the node's image revision advancing. Resetting the override would let the
            // next wallpaper reuse the revision of an old renderer pixmap at the same size.
            document.image_rgba8_shared(
                "desktop-wallpaper-selection",
                String::new(),
                1,
                1,
                Arc::new(vec![0; 4]),
            )?;
            *stamp = None;
        }
        _ => {}
    }
    Ok(())
}

pub fn project_global_font_defaults(
    document: &mut impl UiDocumentAccess,
    snapshot: &SettingsSnapshot,
) -> Result<(), String> {
    let (size_offset, bold) = global_font_defaults(snapshot);
    document.ui_font_defaults(size_offset, bold)?;
    document.ui_text_scale(text_scale(snapshot))?;
    document.ui_text_shadow(text_shadow_enabled(snapshot))
}

/// `textScalePercent` (100..=200, default 100) as a font-size factor.
fn text_scale(snapshot: &SettingsSnapshot) -> f32 {
    match snapshot.values.get("textScalePercent") {
        Some(SettingValue::Integer(value)) => (*value).clamp(100, 200) as f32 / 100.0,
        _ => 1.0,
    }
}

fn text_shadow_enabled(snapshot: &SettingsSnapshot) -> bool {
    !matches!(
        snapshot.values.get("textShadow"),
        Some(SettingValue::Boolean(false))
    )
}

fn global_font_defaults(snapshot: &SettingsSnapshot) -> (f32, bool) {
    let size_offset = match snapshot.values.get("fontSizeOffset") {
        Some(SettingValue::Integer(value)) => (*value).clamp(-2, 4) as f32,
        _ => 0.0,
    };
    let bold = matches!(
        snapshot.values.get("fontBold"),
        Some(SettingValue::Boolean(true))
    );
    (size_offset, bold)
}

/// Sends the image only when it differs from `cache`; the cache advances only
/// after the document accepts the image, so a failed write is retried.
fn project_wallpaper_image(
    document: &mut impl UiDocumentAccess,
    cache: &mut Option<WallpaperStamp>,
    raster: &WallpaperRaster,
) -> Result<(), String> {
    if cache
        .as_ref()
        .is_some_and(|stamp| wallpaper_matches(stamp, raster))
    {
        return Ok(());
    }
    document.image_rgba8_shared(
        "desktop-wallpaper-selection",
        raster.source.clone(),
        raster.width,
        raster.height,
        Arc::clone(&raster.pixels),
    )?;
    *cache = Some(wallpaper_stamp(raster));
    Ok(())
}

mod menu;

pub(crate) use menu::surface_blur_percent;
pub use menu::*;

/// Desktop slot budget; `state` owns the single authority so the two cannot drift.
const SLOT_COUNT: usize = super::state::SLOT_COUNT;
const ICON_KIND_COUNT: usize = ICON_KINDS.len();

/// Document ids one desktop slot owns, formatted once and shared for the life of the process.
/// A full rescan used to allocate roughly seventeen id strings per tile (and five more per
/// glyph apply), which was the largest allocation source in the projection path.
struct SlotIds {
    item: String,
    glyphs: [String; ICON_KIND_COUNT],
    label: String,
    label_lines: [String; 2],
}

impl SlotIds {
    fn new(index: usize) -> Self {
        Self {
            item: format!("desktop-item-{index}"),
            glyphs: ICON_KINDS.map(|kind| format!("desktop-glyph-{index}-{kind}")),
            label: format!("desktop-label-{index}"),
            label_lines: [
                format!("desktop-label-{index}-line-1"),
                format!("desktop-label-{index}-line-2"),
            ],
        }
    }
}

fn slot_ids_table() -> &'static [SlotIds; SLOT_COUNT] {
    static IDS: std::sync::OnceLock<Box<[SlotIds; SLOT_COUNT]>> = std::sync::OnceLock::new();
    IDS.get_or_init(|| Box::new(std::array::from_fn(SlotIds::new)))
}

/// Cached ids for one desktop slot; callers pass an index below [`SLOT_COUNT`].
fn slot_ids(index: usize) -> &'static SlotIds {
    &slot_ids_table()[index]
}

/// The tile node id of one desktop slot (`desktop-item-{index}`).
pub(crate) fn item_slot_id(index: usize) -> &'static str {
    &slot_ids(index).item
}

/// Position of an icon-kind name inside [`ICON_KINDS`].
fn icon_kind_position(kind: &str) -> Option<usize> {
    ICON_KINDS.iter().position(|candidate| *candidate == kind)
}

mod transient;
pub use transient::*;

/// Reusable parallel icon service: rows project immediately from the warm
/// cache (fallback = no stale glyph), visible misses submit async HIGH, and
/// completions apply only on exact [`IconKey`] identity match per slot.
pub struct ParallelIconService {
    service: IconService,
    /// Chain of the theme change still waiting on the rebuild thread (see `pending_theme_chain`).
    pending_chain: Option<(String, Vec<String>)>,
}

/// Chain for a theme change that is still pending. The UI turn asks again on every tick until the
/// rebuild lands, and resolving the chain reads the desktop's config files, so the chain built for
/// `theme` is kept in `pending` and reused. A different theme name resolves afresh.
fn pending_theme_chain(
    pending: &mut Option<(String, Vec<String>)>,
    theme: &str,
    resolve: impl FnOnce(&str) -> Vec<String>,
) -> Vec<String> {
    match pending.take() {
        Some((name, chain)) if name == theme => chain,
        _ => resolve(theme),
    }
}

impl ParallelIconService {
    #[must_use]
    pub fn spawn(packaged_root: PathBuf) -> Self {
        // One generation-scoped index build shared by both workers.
        let base = IconResolver::from_environment(packaged_root, 0);
        let index = std::sync::Arc::clone(base.shared_index());
        let base = std::sync::Arc::new(base);
        let service = IconService::with_index(2, 128, move || base.fork_worker(), index);
        Self {
            service,
            pending_chain: None,
        }
    }

    #[must_use]
    pub fn icon_key(kind: DesktopItemKind, icon_override: Option<&str>) -> IconKey {
        Self::icon_key_scaled(kind, icon_override, 100)
    }

    pub fn icon_key_scaled(
        kind: DesktopItemKind,
        icon_override: Option<&str>,
        scale: u16,
    ) -> IconKey {
        let override_name = icon_override.map(str::trim).filter(|icon| !icon.is_empty());
        IconKey::new(
            icon_purpose(kind, override_name.is_some()),
            IconRequest::name(launcher_icon_name(kind, icon_override)),
            IconSize::new(scaled_icon_px(scale), scaled_icon_px(scale)),
            THEME_GENERATION.load(Ordering::Acquire),
            0,
        )
    }

    /// UI-thread, non-blocking. Requests the `theme` chain off-thread and installs the finished
    /// index. Returns `true` only once the installed index uses that chain, so the caller keeps
    /// retrying each tick until then.
    pub fn apply_icon_theme(&mut self, theme: &str) -> bool {
        let wanted = pending_theme_chain(&mut self.pending_chain, theme, |name| {
            flamewm_integrations_linux::icons::theme_chain(Some(name))
        });
        if self.service.shared_index().theme_names == wanted {
            return true;
        }
        self.service.request_theme_change(wanted.clone());
        if let Some(next) = self.service.poll_theme_rebuild() {
            self.service.install_theme_index(next);
            THEME_GENERATION.store(self.service.theme_generation(), Ordering::Release);
        }
        let installed = self.service.shared_index().theme_names == wanted;
        if !installed {
            self.pending_chain = Some((theme.to_owned(), wanted));
        }
        installed
    }

    /// UI-thread, non-blocking theme watch. Queues a check on the rebuild
    /// thread (no-op when one is already in flight), then installs any finished
    /// replacement index. Returns true when a new generation was installed.
    /// The mirror takes the generation returned by `install_theme_index`.
    pub fn refresh_theme(&mut self) -> bool {
        self.service.request_theme_rebuild();
        self.install_watched_theme()
    }

    /// UI-thread, non-blocking. Installs a replacement index the theme watch already parked,
    /// without queuing a new check. The rebuild thread parks its result until it is polled and
    /// wakes the reactor on the icon pipe, so the live turn must install it. Waiting for the next
    /// directory sync left a changed icon theme unapplied. Returns true when a new generation was
    /// installed.
    pub fn install_watched_theme(&mut self) -> bool {
        let Some(next) = self.service.poll_theme_rebuild() else {
            return false;
        };
        self.service.install_theme_index(next);
        THEME_GENERATION.store(self.service.theme_generation(), Ordering::Release);
        true
    }

    /// Raw FD readable whenever a worker result completes. Register with
    /// the Desktop Reactor; the callback only calls `wake_drain` and the
    /// next reactor tick repaints through the normal flush path.
    #[must_use]
    pub fn wake_fd(&self) -> Option<std::os::unix::io::RawFd> {
        self.service.wake_fd()
    }

    /// Non-blocking drain of pending wake bytes (call after `wake_fd` readable).
    pub fn wake_drain(&mut self) {
        self.service.wake_drain();
    }

    /// Projects row chrome + label immediately; the glyph comes from the warm
    /// cache when present, otherwise the Flame fallback paints synchronously
    /// (never a stale glyph, never blank) and a HIGH request is queued.
    /// Returns the key for slot identity tracking.
    #[allow(clippy::too_many_arguments)]
    pub fn project_row(
        &mut self,
        document: &mut impl UiDocumentAccess,
        index: usize,
        kind: DesktopItemKind,
        label: &str,
        point: Point,
        icon_override: Option<&str>,
        scale: u16,
    ) -> Result<IconKey, String> {
        if index >= SLOT_COUNT {
            return Err(format!(
                "desktop slot index {index} exceeds slot count {SLOT_COUNT}"
            ));
        }
        let ids = slot_ids(index);
        let item_id = ids.item.as_str();
        document.visible(item_id, true)?;
        document.position(item_id, point.x as f32, point.y as f32)?;
        let factor = f32::from(scale) / 100.0;
        document.size(
            item_id,
            DESKTOP_TILE_WIDTH * factor,
            DESKTOP_TILE_HEIGHT * factor,
        )?;
        // Only the selected glyph is ever visible (`apply_raster` shows exactly that one), so
        // it is the only glyph that needs geometry; the four hidden ones used to get two
        // writes each per projected tile.
        if let Some(position) = icon_kind_position(icon_semantic(kind)) {
            let id = ids.glyphs[position].as_str();
            document.position(id, 18.0 * factor, 5.0 * factor)?;
            document.size(id, 44.0 * factor, 44.0 * factor)?;
        }
        let label_id = ids.label.as_str();
        document.position(label_id, 2.0 * factor, 52.0 * factor)?;
        document.size(label_id, 76.0 * factor, 30.0 * factor)?;
        for id in &ids.label_lines {
            document.size(id, 76.0 * factor, 15.0 * factor)?;
            document.font_size(id, LABEL_FONT_SIZE_PX * factor)?;
        }
        // The theme watch runs once per `sync_document`; `project_slots` only projects tiles
        // whose inputs changed, so a redundant per-row check would be paid on every changed tile.
        // `THEME_GENERATION` is the canonical generation snapshot, so the key compares one number.
        let key = Self::icon_key_scaled(kind, icon_override, scale);
        match self.service.cached(&key) {
            Some(Ok(raster)) => apply_raster(document, index, kind, raster)?,
            // A cached failure is final for this theme tree (the service purges failures when a
            // theme installs), so paint the fallback without queuing another decode.
            Some(Err(_)) => apply_raster(document, index, kind, flame_fallback_raster())?,
            None => {
                // Miss: Flame fallback paints synchronously so the tile never
                // shows blank/stale; the worker result replaces it on drain.
                apply_raster(document, index, kind, flame_fallback_raster())?;
                self.request_high(key.clone());
            }
        }
        project_item_label(document, index, label, scale)?;
        Ok(key)
    }

    /// Applies one completed raster only when the slot still expects its key.
    /// Returns false without insert/apply on any identity mismatch.
    pub fn apply_if_current(
        &mut self,
        document: &mut impl UiDocumentAccess,
        index: usize,
        kind: DesktopItemKind,
        expected: &IconKey,
        actual: &IconKey,
        raster: Rgba8Raster,
    ) -> Result<bool, String> {
        if expected != actual {
            return Ok(false);
        }
        if index >= SLOT_COUNT {
            return Err(format!(
                "desktop slot index {index} exceeds slot count {SLOT_COUNT}"
            ));
        }
        apply_raster(document, index, kind, raster)?;
        Ok(true)
    }

    /// Drains completed HIGH jobs; [`IconService`] retains successful rasters
    /// in its bounded shared cache. Callers reproject only slots whose tracked
    /// identity still equals the result key.
    pub fn drain_ready(&mut self) -> Vec<(IconKey, Option<Rgba8Raster>)> {
        self.service
            .drain_ready()
            .into_iter()
            .map(|result| {
                (
                    std::sync::Arc::unwrap_or_clone(result.key),
                    result.result.ok(),
                )
            })
            .collect()
    }

    #[must_use]
    pub fn cached(&self, key: &IconKey) -> Option<Rgba8Raster> {
        self.service.cached(key).and_then(Result::ok)
    }

    pub fn request_high(&mut self, key: IconKey) {
        if let Err(error) = self.service.submit(IconJob {
            key,
            priority: IconPriority::High,
        }) {
            static LOGGED: AtomicBool = AtomicBool::new(false);
            if !LOGGED.swap(true, Ordering::Relaxed) {
                flamewm_api::diag_eprintln!(
                    "desktop: icon request dropped ({error:?}); further drops not logged"
                );
            }
        }
    }

    #[must_use]
    pub fn memory_estimate_bytes(&self) -> usize {
        // IconService owns the bounded shared result cache; this facade retains no rasters.
        self.service.result_cache_bytes()
    }
}

fn apply_raster(
    document: &mut impl UiDocumentAccess,
    index: usize,
    kind: DesktopItemKind,
    raster: Rgba8Raster,
) -> Result<(), String> {
    let selected = icon_semantic(kind);
    let ids = slot_ids(index);
    let image = icon_kind_position(selected).map_or(ids.glyphs[0].as_str(), |position| {
        ids.glyphs[position].as_str()
    });
    document.image_rgba8(image, RuntimeImage::from(raster))?;
    set_glyph_visibility(document, index, Some(selected))
}

/// Shows only the glyph named by `selected`; `None` hides every glyph of the slot.
fn set_glyph_visibility(
    document: &mut impl UiDocumentAccess,
    index: usize,
    selected: Option<&str>,
) -> Result<(), String> {
    let ids = slot_ids(index);
    for (position, icon_kind) in ICON_KINDS.iter().enumerate() {
        document.visible(&ids.glyphs[position], Some(*icon_kind) == selected)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn project_item(
    document: &mut impl UiDocumentAccess,
    icons: &mut ParallelIconService,
    index: usize,
    kind: DesktopItemKind,
    label: &str,
    point: Point,
    icon_override: Option<&str>,
    scale: u16,
) -> Result<IconKey, String> {
    icons.project_row(document, index, kind, label, point, icon_override, scale)
}

pub fn clear_item(document: &mut impl UiDocumentAccess, index: usize) -> Result<(), String> {
    if index >= SLOT_COUNT {
        return Err(format!(
            "desktop slot index {index} exceeds slot count {SLOT_COUNT}"
        ));
    }
    document.visible(item_slot_id(index), false)?;
    set_glyph_visibility(document, index, None)?;
    project_item_label(document, index, "", 100)
}

pub fn project_drag_ghost_icon_scaled(
    document: &mut impl UiDocumentAccess,
    icons: &mut ParallelIconService,
    kind: DesktopItemKind,
    icon_override: Option<&str>,
    scale: u16,
) -> Result<bool, String> {
    let key = ParallelIconService::icon_key_scaled(kind, icon_override, scale);
    // Miss: Flame fallback now, HIGH request queued, drain replaces it.
    let cached = icons.cached(&key);
    let miss = cached.is_none();
    let mut raster = cached.unwrap_or_else(flame_fallback_raster);
    // Runtime paint currently applies opacity to each primitive, not as a
    // composited subtree. Parent CSS opacity alone never fades an Image node.
    // Fade the RGBA pixels of this drag-only copy, never the icon cache.
    let mut faded = raster.pixels.to_vec();
    fade_ghost_pixels(&mut faded);
    raster.pixels = faded.into();
    document.image_rgba8("desktop-drag-ghost-icon", RuntimeImage::from(raster))?;
    document.visible("desktop-drag-ghost-icon", true)?;
    if miss {
        icons.request_high(key);
    }
    Ok(!miss)
}

pub fn project_conversion_preview_icon_scaled(
    document: &mut impl UiDocumentAccess,
    icons: &mut ParallelIconService,
    output: &std::path::Path,
    scale: u16,
) -> Result<(), String> {
    let key = ParallelIconService::icon_key_scaled(
        DesktopItemKind::File,
        Some(file_icon_name(output)),
        scale,
    );
    let cached = icons.cached(&key);
    let miss = cached.is_none();
    document.image_rgba8(
        "desktop-convert-preview-icon",
        RuntimeImage::from(cached.unwrap_or_else(flame_fallback_raster)),
    )?;
    if miss {
        icons.request_high(key);
    }
    Ok(())
}

/// Projection-only caret: appends a thin `|` glyph to the edit buffer for
/// display/sync output while a sticky edit is active. A glyph is used because
/// `UiDocumentAccess` has no text-position query, so a separate element cannot
/// be placed at the insertion point of wrapped text. Never persisted to the
/// model; callers pass the raw buffer and render the return value.
#[must_use]
pub fn caret_text(buffer: &str, editing: bool) -> String {
    if editing {
        format!("{buffer}|")
    } else {
        buffer.to_owned()
    }
}

fn project_item_label(
    document: &mut impl UiDocumentAccess,
    index: usize,
    label: &str,
    scale: u16,
) -> Result<(), String> {
    let factor = f32::from(scale) / 100.0;
    let font_size = LABEL_FONT_SIZE_PX * factor;
    let [first, second] = desktop_label_lines(label, LABEL_WIDTH_PX * factor, font_size);
    // The 76px line stays full width; its flex `justify-content:center` centers
    // the text node, which is measured with the renderer's own 0.49em metric.
    // Do not shrink the line to that estimate: real glyphs (notably W) are
    // wider, and a tight box clips the last character.
    let lines = &slot_ids(index).label_lines;
    document.text(&lines[0], first)?;
    document.text(&lines[1], second)
}

#[cfg(test)]
mod tests;
