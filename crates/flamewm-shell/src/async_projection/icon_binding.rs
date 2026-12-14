//! Icon target bindings: exact node binding, epochs and worker-result application.
use std::borrow::Cow;

use super::*;

/// Start and task slot ranges; prewarm sentinels past the range never bind a node.
pub(super) fn target_in_range(target: IconTarget) -> bool {
    match target {
        IconTarget::StartSlot(n) => u32::from(n) < START_APP_SLOT_COUNT as u32,
        IconTarget::LauncherSlot(n) => usize::from(n) < crate::launcher::LAUNCHER_ROWS,
        IconTarget::TaskSlot(n) => u32::from(n) < TASK_SLOT_COUNT as u32,
        IconTarget::DockSlot(n) => usize::from(n) < crate::dock::MAX_SLOTS,
        IconTarget::TraySlot(n) => usize::from(n) < crate::tray_host::SLOT_COUNT,
        IconTarget::SwitcherRow(n) => (1..=crate::switcher::ROWS).contains(&usize::from(n)),
    }
}

/// Exact icon target binding. A worker completion mutates its node only
/// when the live binding still equals key + generation + view epoch;
/// otherwise it is a stale drop. `view_epoch` is domain-scoped: Start
/// slots use the start epoch (bumped on category/search/rebuild), task
/// slots use the task epoch (bumped on task-slot reprojection).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconBinding {
    pub key: IconCacheKey,
    pub target: IconTarget,
    pub generation: u64,
    pub view_epoch: u64,
}

/// Bindings are keyed by target and raster edge: per-output panels share one
/// target id but may request different edges (`HiDPI` mix), and each must keep
/// its own exact-size binding instead of overwriting the other's.
pub(super) type BindingKey = (IconTarget, u32);

pub(super) fn bindings() -> &'static std::sync::Mutex<HashMap<BindingKey, IconBinding>> {
    static B: OnceLock<std::sync::Mutex<HashMap<BindingKey, IconBinding>>> = OnceLock::new();
    B.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

pub(super) static START_EPOCH: AtomicU64 = AtomicU64::new(0);

pub(super) static TASK_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Launcher slot epoch. Separate from `START_EPOCH`: the launcher result list changes on its
/// own query, and typing there must not stale the Start submenu's in-flight icon results.
pub(super) static LAUNCHER_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Dock slot epoch. Separate from `TASK_EPOCH`: panel task projections bump
/// that counter on every reprojection, which must not drop dock icon results.
pub(super) static DOCK_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Switcher row epoch. Never bumped: a row's binding key (name, edge, generation) changes with
/// each paint, so a stale completion for an earlier key already fails the exact-binding match.
pub(super) static SWITCHER_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Bump the dock epoch: the dock re-requested its slot icons.
pub fn bump_dock_view_epoch() -> u64 {
    DOCK_EPOCH.fetch_add(1, Ordering::SeqCst) + 1
}

/// Bump the start view epoch: category, search query, or model rebuild.
pub fn bump_start_view_epoch() -> u64 {
    START_EPOCH.fetch_add(1, Ordering::SeqCst) + 1
}

/// Bump the launcher view epoch: launcher query change or a new result order.
pub fn bump_launcher_view_epoch() -> u64 {
    LAUNCHER_EPOCH.fetch_add(1, Ordering::SeqCst) + 1
}

/// Bump the task view epoch: task-slot reprojection.
pub fn bump_task_view_epoch() -> u64 {
    TASK_EPOCH.fetch_add(1, Ordering::SeqCst) + 1
}

pub(super) fn epoch_for_target(target: IconTarget) -> u64 {
    match target {
        IconTarget::StartSlot(_) => START_EPOCH.load(Ordering::SeqCst),
        IconTarget::LauncherSlot(_) => LAUNCHER_EPOCH.load(Ordering::SeqCst),
        IconTarget::TaskSlot(_) | IconTarget::TraySlot(_) => TASK_EPOCH.load(Ordering::SeqCst),
        IconTarget::DockSlot(_) => DOCK_EPOCH.load(Ordering::SeqCst),
        IconTarget::SwitcherRow(_) => SWITCHER_EPOCH.load(Ordering::SeqCst),
    }
}

/// Per-family icon node ids, built once. Index 0 is the first slot (or switcher row 1).
struct IconNodeIds {
    start: [String; START_APP_SLOT_COUNT],
    launcher: [String; crate::launcher::LAUNCHER_ROWS],
    task: [String; TASK_SLOT_COUNT],
    tray: [String; crate::tray_host::SLOT_COUNT],
    switcher: [String; crate::switcher::ROWS],
}

fn icon_node_ids() -> &'static IconNodeIds {
    static IDS: OnceLock<IconNodeIds> = OnceLock::new();
    IDS.get_or_init(|| IconNodeIds {
        start: std::array::from_fn(|i| format!("start-app-slot-{}-icon", i + 1)),
        launcher: std::array::from_fn(|i| format!("launcher-row-{}-icon", i + 1)),
        task: std::array::from_fn(|i| format!("task-slot-{}-icon", i + 1)),
        tray: std::array::from_fn(|i| format!("tray-sni-{}-icon", i + 1)),
        switcher: std::array::from_fn(|i| format!("switcher-row-{}-icon", i + 1)),
    })
}

/// Exact image node id for one icon target, using source ids only. In-range ids borrow the
/// once-built table; a target past its table formats the same text as before.
#[must_use]
pub fn icon_node_id_for_target(target: IconTarget) -> Cow<'static, str> {
    let ids = icon_node_ids();
    let cached = match target {
        IconTarget::StartSlot(n) => ids.start.get(usize::from(n)),
        IconTarget::LauncherSlot(n) => ids.launcher.get(usize::from(n)),
        IconTarget::TaskSlot(n) => ids.task.get(usize::from(n)),
        IconTarget::DockSlot(n) => return dock_node_id(usize::from(n)),
        IconTarget::TraySlot(n) => ids.tray.get(usize::from(n)),
        IconTarget::SwitcherRow(n) => usize::from(n)
            .checked_sub(1)
            .and_then(|index| ids.switcher.get(index)),
    };
    match cached {
        Some(id) => Cow::Borrowed(id.as_str()),
        None => Cow::Owned(formatted_icon_node_id(target)),
    }
}

/// Dock slot ids come from the dock's own table (`dock-slot-N-icon`), shared with `app/dock.rs`.
fn dock_node_id(index: usize) -> Cow<'static, str> {
    match crate::dock::icon_node_id(index) {
        Some(id) => Cow::Borrowed(id),
        None => Cow::Owned(format!("dock-slot-{}-icon", index + 1)),
    }
}

/// Formatting fallback for a target past its table; keeps the exact id text for every value.
fn formatted_icon_node_id(target: IconTarget) -> String {
    match target {
        IconTarget::StartSlot(n) => format!("start-app-slot-{}-icon", u32::from(n) + 1),
        IconTarget::LauncherSlot(n) => format!("launcher-row-{}-icon", u32::from(n) + 1),
        IconTarget::TaskSlot(n) => format!("task-slot-{}-icon", u32::from(n) + 1),
        IconTarget::DockSlot(n) => format!("dock-slot-{}-icon", u32::from(n) + 1),
        IconTarget::TraySlot(n) => format!("tray-sni-{}-icon", u32::from(n) + 1),
        IconTarget::SwitcherRow(n) => format!("switcher-row-{n}-icon"),
    }
}

pub(super) fn record_binding(target: IconTarget, name: &str, w: u32, h: u32, generation: u64) {
    let binding = IconBinding {
        key: (name.to_owned(), w, h),
        target,
        generation,
        view_epoch: epoch_for_target(target),
    };
    if let Ok(mut bindings) = bindings().lock() {
        bindings.insert((target, w), binding);
    }
}

/// Validate-and-refresh in one lock: when the live binding already names this
/// exact key (name, width, height) under `generation`, update only its view
/// epoch in place and return `true`. This is the common projection case, so it
/// avoids the second lock, the key `String` allocation and the map insert that
/// `shows_key` + `record_binding` used to take. A miss returns `false` and
/// leaves the binding untouched for the caller to paint and re-record.
pub(super) fn refresh_binding(
    target: IconTarget,
    name: &str,
    w: u32,
    h: u32,
    generation: u64,
) -> bool {
    let epoch = epoch_for_target(target);
    let Ok(mut bindings) = bindings().lock() else {
        return false;
    };
    let Some(binding) = bindings.get_mut(&(target, w)) else {
        return false;
    };
    if binding.generation != generation
        || binding.key.0 != name
        || binding.key.1 != w
        || binding.key.2 != h
    {
        return false;
    }
    binding.view_epoch = epoch;
    true
}

/// Verify-then-apply one worker completion against the live binding.
/// The caller inserts the raster into the icon cache first (cache is
/// view-independent); this only gates node mutation. On match: mutates
/// exactly the one image node for `target` (existing invalidation drives
/// node/surface dirtiness). On mismatch: stale drop, counted, document
/// untouched. Out-of-range prewarm sentinels (`StartSlot(n)` at or above
/// the slot count, never bound to a node) are cache-only: no counter, no
/// mutation. Returns true when the node was mutated.
pub fn apply_icon_result(
    document: &mut impl UiDocumentAccess,
    target: IconTarget,
    name: &str,
    w: u32,
    h: u32,
    generation: u64,
    raster: impl Into<IconRaster>,
) -> Result<bool, String> {
    if !target_in_range(target) {
        return Ok(false);
    }
    let expected_epoch = epoch_for_target(target);
    // Compare the live binding field by field: no per-result key allocation and
    // no full binding clone just to test equality.
    let matches = bindings().lock().ok().is_some_and(|bindings| {
        bindings.get(&(target, w)).is_some_and(|current| {
            current.target == target
                && current.generation == generation
                && current.view_epoch == expected_epoch
                && current.key.0 == name
                && current.key.1 == w
                && current.key.2 == h
        })
    });
    if !matches {
        stale_counter().increment();
        return Ok(false);
    }
    paint_raster(document, &icon_node_id_for_target(target), raster.into())?;
    Ok(true)
}

/// Hands the shared pixel buffer to the document; no per-document copy.
pub(super) fn paint_raster(
    document: &mut impl UiDocumentAccess,
    id: &str,
    raster: IconRaster,
) -> Result<(), String> {
    document.image_rgba8_shared(
        id,
        raster.source.as_ref().to_owned(),
        raster.width,
        raster.height,
        raster.pixels,
    )
}

/// Repaints one target's node from the view-independent cache when its live
/// binding names a key whose raster is already cached. Covers a completion
/// dropped as stale after an epoch bump: the raster is cached, so the node
/// must be repainted without waiting for another projection.
pub fn apply_cached_binding(
    document: &mut impl UiDocumentAccess,
    target: IconTarget,
    edge: u32,
) -> Result<bool, String> {
    if !target_in_range(target) {
        return Ok(false);
    }
    let bound = bindings().lock().ok().and_then(|bindings| {
        bindings
            .get(&(target, edge))
            .map(|binding| binding.key.clone())
    });
    let Some((name, w, h)) = bound else {
        return Ok(false);
    };
    let Some(raster) = cached_image(&name, w, h) else {
        return Ok(false);
    };
    paint_raster(document, &icon_node_id_for_target(target), raster)?;
    Ok(true)
}

#[cfg(test)]
pub fn test_record_binding(target: IconTarget, name: &str, w: u32, h: u32, generation: u64) {
    record_binding(target, name, w, h, generation);
}

#[cfg(test)]
pub(crate) fn icon_test_lock() -> &'static std::sync::Mutex<()> {
    static M: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    M.get_or_init(|| std::sync::Mutex::new(()))
}

#[cfg(test)]
pub fn test_reset_icon_bindings() {
    START_EPOCH.store(0, Ordering::SeqCst);
    TASK_EPOCH.store(0, Ordering::SeqCst);
    LAUNCHER_EPOCH.store(0, Ordering::SeqCst);
    if let Ok(mut bindings) = bindings().lock() {
        bindings.clear();
    }
    if let Ok(mut cache) = icon_cache().lock() {
        cache.clear();
    }
}

/// Whether the live binding already names this key under the current loader generation.
/// Every paint path records its binding, so a match means the node already shows this key.
pub(crate) fn shows_key(target: IconTarget, name: &str, w: u32, h: u32, generation: u64) -> bool {
    bindings()
        .lock()
        .ok()
        .and_then(|bindings| {
            bindings.get(&(target, w)).map(|binding| {
                binding.generation == generation
                    && binding.key.1 == w
                    && binding.key.2 == h
                    && binding.key.0 == name
            })
        })
        .unwrap_or(false)
}

/// Visible-row request: cache hit applies now; miss applies the neutral
/// packaged/system image when a worker already resolved it, else the
/// transparent empty placeholder, and queues one HIGH worker request.
/// Miss order: last-valid (caller cache) -> neutral packaged/system ->
/// empty/transparent. Generic app misses never show brand artwork: the
/// worker drops brand fallback rasters to None, and the caller keeps the
/// last valid image or the transparent placeholder. Never flame-red, never
/// retains a stale icon.
pub(crate) fn schedule_visible(
    document: &mut impl UiDocumentAccess,
    icon_id: &str,
    loader: &mut Option<&mut IconLoader>,
    target: IconTarget,
    name: &str,
    w: u32,
    h: u32,
) -> Result<(), String> {
    schedule_visible_reporting_cache(document, icon_id, loader, target, name, w, h).map(|_| ())
}

/// `schedule_visible` that also reports whether the node now shows a cached raster for this
/// key (`true`) or the placeholder path ran (`false`).
pub(crate) fn schedule_visible_reporting_cache(
    document: &mut impl UiDocumentAccess,
    icon_id: &str,
    loader: &mut Option<&mut IconLoader>,
    target: IconTarget,
    name: &str,
    w: u32,
    h: u32,
) -> Result<bool, String> {
    if let Some(hit) = cached_image(name, w, h) {
        let generation = loader.as_deref().map(IconLoader::generation);
        // One lock proves the key current and refreshes its view epoch. Only a
        // changed key needs the paint and the full re-record below.
        let current =
            generation.is_some_and(|generation| refresh_binding(target, name, w, h, generation));
        if !current {
            paint_raster(document, icon_id, hit)?;
            // The node now shows this key: bind it so a late completion for an
            // earlier key cannot overwrite it.
            if let Some(generation) = generation {
                record_binding(target, name, w, h, generation);
            }
        }
        return Ok(true);
    }
    // Miss: last-valid is absent (caller cache missed); pending worker
    // results arrive as neutral packaged/system rasters via
    // `note_icon_result`. Until then apply transparent empty so the row
    // never shows a stale icon and never a flame-red square.
    //
    // A row that kept the same key since the previous projection already shows this key's
    // placeholder and its one worker request is still in flight: repainting would allocate
    // the same transparent buffer again and dirty the surface for no visible change.
    // A view epoch change does not invalidate an icon request: its identity is
    // target + key + loader generation. Re-record the live binding before
    // returning so a completion for an unchanged row remains applicable.
    if let Some(loader) = loader.as_deref_mut() {
        let generation = loader.generation();
        if loader.is_pending(target, name, w, h) && refresh_binding(target, name, w, h, generation)
        {
            return Ok(false);
        }
    }
    document.image_rgb8(icon_id, empty_image(w, h))?;
    fallback_counter().increment();
    if let Some(loader) = loader.as_deref_mut() {
        let generation = loader.generation();
        loader.request(target, name, w, h);
        request_counter().increment();
        // Bind this node to key + generation + view epoch; only the
        // matching completion may mutate it.
        record_binding(target, name, w, h, generation);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::async_projection::tests::*;

    #[test]
    fn icon_binding_match_mutates_exact_node_only() {
        let _guard = icon_test_lock().lock();
        test_reset_icon_bindings();
        let mut doc = FakeDoc::default();
        test_record_binding(IconTarget::StartSlot(0), "icon-a", 20, 20, 7);
        let applied = apply_icon_result(
            &mut doc,
            IconTarget::StartSlot(0),
            "icon-a",
            20,
            20,
            7,
            sized_test_image("a", 20),
        )
        .expect("apply ok");
        assert!(applied, "live binding must mutate");
        assert_eq!(doc.images, vec!["start-app-slot-1-icon".to_owned()]);
    }

    #[test]
    fn dock_slot_miss_paints_the_transparent_placeholder_on_its_own_node() {
        // Regression: the dock used to request + apply_cached_binding only, so a miss left the
        // node on its HTML default (brand gear). A miss must repaint the slot's own node.
        let _guard = icon_test_lock().lock();
        test_reset_icon_bindings();
        let mut doc = FakeDoc::default();
        let target = IconTarget::DockSlot(0);
        schedule_visible(
            &mut doc,
            &icon_node_id_for_target(target),
            &mut None,
            target,
            "",
            44,
            44,
        )
        .expect("miss ok");
        assert_eq!(
            doc.images,
            vec![icon_node_id_for_target(target).into_owned()]
        );
    }

    #[test]
    fn icon_binding_stale_on_epoch_bump_touches_nothing() {
        let _guard = icon_test_lock().lock();
        test_reset_icon_bindings();
        let mut doc = FakeDoc::default();
        test_record_binding(IconTarget::StartSlot(0), "icon-a", 20, 20, 7);
        bump_start_view_epoch();
        let applied = apply_icon_result(
            &mut doc,
            IconTarget::StartSlot(0),
            "icon-a",
            20,
            20,
            7,
            sized_test_image("a", 20),
        )
        .expect("stale check ok");
        assert!(!applied, "epoch bump must stale the completion");
        assert!(doc.images.is_empty(), "stale drop touches no node");
    }

    #[test]
    fn icon_binding_stale_on_key_or_generation_mismatch() {
        let _guard = icon_test_lock().lock();
        test_reset_icon_bindings();
        let mut doc = FakeDoc::default();
        test_record_binding(IconTarget::TaskSlot(1), "icon-a", 25, 25, 3);
        let wrong_name = apply_icon_result(
            &mut doc,
            IconTarget::TaskSlot(1),
            "icon-b",
            25,
            25,
            3,
            sized_test_image("b", 25),
        )
        .expect("stale check ok");
        assert!(!wrong_name, "key mismatch must stale");
        let wrong_gen = apply_icon_result(
            &mut doc,
            IconTarget::TaskSlot(1),
            "icon-a",
            25,
            25,
            4,
            sized_test_image("b", 25),
        )
        .expect("stale check ok");
        assert!(!wrong_gen, "generation mismatch must stale");
        assert!(doc.images.is_empty(), "stale drops touch no node");
    }

    #[test]
    fn icon_ready_after_epoch_bump_repaints_bound_node() {
        let _guard = icon_test_lock().lock();
        test_reset_icon_bindings();
        let mut doc = FakeDoc::default();
        test_record_binding(IconTarget::TaskSlot(1), "icon-a", 25, 25, 3);
        // A projection bumps the task epoch without re-binding this slot.
        bump_task_view_epoch();
        note_icon_result("icon-a", 25, 25, sized_test_image("a", 20));
        let completed = apply_icon_result(
            &mut doc,
            IconTarget::TaskSlot(1),
            "icon-a",
            25,
            25,
            3,
            sized_test_image("a", 20),
        )
        .expect("stale check ok");
        assert!(!completed, "epoch bump stales the late completion");
        assert_eq!(doc.images.len(), 0);
        let repainted =
            apply_cached_binding(&mut doc, IconTarget::TaskSlot(1), 25).expect("cached repaint ok");
        assert!(repainted, "cached raster for the bound key must repaint");
        assert_eq!(doc.images, vec!["task-slot-2-icon".to_owned()]);
    }

    #[test]
    fn visible_row_miss_applies_fallback_now() {
        let _guard = icon_test_lock().lock();
        let model = StartModel::new(vec![flamewm_api::applications::DesktopApplication {
            id: flamewm_api::DesktopAppId::new("org.example.x"),
            name: "X".to_owned(),
            generic_name: String::new(),
            comment: String::new(),
            startup_wm_class: String::new(),
            argv: Vec::new(),
            keywords: Vec::new(),
            icon_name: "missing-icon".to_owned(),
            categories: Vec::new(),
        }]);
        let doc = project_start_doc(&model, StartCategory::Utilities, "");
        assert!(
            doc.images.contains(&"start-app-slot-1-icon".to_owned()),
            "miss applies Flame fallback now, never retains old icon"
        );
    }
}
