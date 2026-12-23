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
        IconTarget::DockPreview(n) => usize::from(n) < flamewm_shell_core::dock::MAX_PREVIEW_CARDS,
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
    /// Raster name; its target, width and height are the map key.
    pub name: String,
    pub generation: u64,
    pub view_epoch: u64,
    /// The node's override revision observed right after this key was painted. The record alone
    /// is never proof the node shows the key: a skip also needs the document to report this value.
    /// `None` when unpainted or when the document cannot report a revision.
    pub painted_revision: Option<u64>,
}

/// Bindings are keyed by target and exact raster size: per-output panels share one
/// target id but may request different edges (`HiDPI` mix), and each must keep
/// its own exact-size binding instead of overwriting the other's. Height is part
/// of the key so a non-square request cannot overwrite a square binding for the
/// same target and width.
pub(super) type BindingKey = (IconTarget, u32, u32);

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
        IconTarget::DockSlot(_) | IconTarget::DockPreview(_) => DOCK_EPOCH.load(Ordering::SeqCst),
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
    dock_preview: [String; flamewm_shell_core::dock::MAX_PREVIEW_CARDS],
}

fn icon_node_ids() -> &'static IconNodeIds {
    static IDS: OnceLock<IconNodeIds> = OnceLock::new();
    IDS.get_or_init(|| IconNodeIds {
        start: std::array::from_fn(|i| format!("start-app-slot-{}-icon", i + 1)),
        launcher: std::array::from_fn(|i| format!("launcher-row-{}-icon", i + 1)),
        task: std::array::from_fn(|i| format!("task-slot-{}-icon", i + 1)),
        tray: std::array::from_fn(|i| format!("tray-sni-{}-icon", i + 1)),
        switcher: std::array::from_fn(|i| format!("switcher-row-{}-icon", i + 1)),
        dock_preview: std::array::from_fn(|i| format!("dock-preview-card-{}-icon", i + 1)),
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
        IconTarget::DockPreview(n) => ids.dock_preview.get(usize::from(n)),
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
        IconTarget::DockPreview(n) => format!("dock-preview-card-{}-icon", u32::from(n) + 1),
        IconTarget::TraySlot(n) => format!("tray-sni-{}-icon", u32::from(n) + 1),
        IconTarget::SwitcherRow(n) => format!("switcher-row-{n}-icon"),
    }
}

/// Records the live binding of an exact key. `painted_revision` is the node's override revision
/// observed after the paint (`None` for a key that is not painted yet).
pub(super) fn record_binding(
    target: IconTarget,
    name: &str,
    w: u32,
    h: u32,
    generation: u64,
    painted_revision: Option<u64>,
) {
    let binding = IconBinding {
        name: name.to_owned(),
        generation,
        view_epoch: epoch_for_target(target),
        painted_revision,
    };
    if let Ok(mut bindings) = bindings().lock() {
        bindings.insert((target, w, h), binding);
    }
}

/// Drops the live binding of one exact target key. A completion discarded without painting
/// leaves its node on the placeholder, so the binding must stop claiming the node shows the
/// key: `schedule_visible_reporting_cache` trusts a current binding and would skip the paint.
pub(crate) fn forget_binding(target: IconTarget, w: u32, h: u32) {
    if let Ok(mut bindings) = bindings().lock() {
        bindings.remove(&(target, w, h));
    }
}

/// Single choke point for a slot whose image is cleared: drops every exact-size binding of the
/// target, so no later projection can trust a record for a node that no longer shows that paint.
pub(crate) fn forget_target_bindings(target: IconTarget) {
    if let Ok(mut bindings) = bindings().lock() {
        bindings.retain(|(bound, _, _), _| *bound != target);
    }
}

/// Clears one slot's image and forgets its bindings. Every path that resets a slot node must go
/// through here, so the record and the node cannot disagree.
pub(crate) fn clear_slot_icon(
    document: &mut impl UiDocumentAccess,
    icon_id: &str,
    target: IconTarget,
) -> Result<(), String> {
    forget_target_bindings(target);
    document.image_reset(icon_id)
}

/// Stores the node's post-paint revision on the live binding of an exact key.
fn note_painted_revision(
    document: &impl UiDocumentAccess,
    icon_id: &str,
    target: IconTarget,
    w: u32,
    h: u32,
) {
    let revision = document.image_revision_of(icon_id);
    if let Ok(mut bindings) = bindings().lock() {
        if let Some(binding) = bindings.get_mut(&(target, w, h)) {
            binding.painted_revision = revision;
        }
    }
}

/// Validate-and-refresh in one lock: the skip test for a projection. It returns `true` only when
/// the live binding names this exact key (name, width, height) under `generation`, AND the node
/// still reports the revision recorded after its paint. The record alone is not trusted: a
/// rebuilt document or a cleared node reports no matching revision and must be repainted.
/// On `true` it updates only the view epoch in place (one lock, no key allocation).
pub(super) fn refresh_binding(
    document: &impl UiDocumentAccess,
    icon_id: &str,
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
    let Some(binding) = bindings.get_mut(&(target, w, h)) else {
        return false;
    };
    if binding.generation != generation || binding.name != name {
        return false;
    }
    let Some(painted) = binding.painted_revision else {
        return false;
    };
    if document.image_revision_of(icon_id) != Some(painted) {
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
    let matches = bindings().lock().is_ok_and(|bindings| {
        bindings.get(&(target, w, h)).is_some_and(|current| {
            current.generation == generation
                && current.view_epoch == expected_epoch
                && current.name == name
        })
    });
    if !matches {
        stale_counter().increment();
        return Ok(false);
    }
    let node = icon_node_id_for_target(target);
    paint_raster(document, &node, raster.into())?;
    note_painted_revision(&*document, &node, target, w, h);
    Ok(true)
}

/// Hands the shared pixel buffer to the document; no per-document copy.
pub(super) fn paint_raster(
    document: &mut impl UiDocumentAccess,
    id: &str,
    raster: IconRaster,
) -> Result<(), String> {
    document.image_rgba8_shared_slice(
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
    w: u32,
    h: u32,
) -> Result<bool, String> {
    if !target_in_range(target) {
        return Ok(false);
    }
    let bound = bindings().lock().ok().and_then(|bindings| {
        bindings
            .get(&(target, w, h))
            .map(|binding| binding.name.clone())
    });
    let Some(name) = bound else {
        return Ok(false);
    };
    let Some(raster) = cached_image(&name, w, h) else {
        return Ok(false);
    };
    let node = icon_node_id_for_target(target);
    paint_raster(document, &node, raster)?;
    note_painted_revision(&*document, &node, target, w, h);
    Ok(true)
}

#[cfg(test)]
pub fn test_record_binding(target: IconTarget, name: &str, w: u32, h: u32, generation: u64) {
    record_binding(target, name, w, h, generation, None);
}

/// Serialises tests that touch the process-wide icon bindings and caches. Lock order: a test
/// that also takes `taskbar_scale::test_lock` must take that one first; the reverse order is an
/// AB/BA deadlock between two concurrently running tests.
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
        // One lock proves the key current AND that the node still shows its recorded paint.
        // Only a changed key or a lost paint needs the paint and the full re-record below.
        let current = generation.is_some_and(|generation| {
            refresh_binding(&*document, icon_id, target, name, w, h, generation)
        });
        if !current {
            paint_raster(document, icon_id, hit)?;
            // The node now shows this key: bind it so a late completion for an
            // earlier key cannot overwrite it.
            if let Some(generation) = generation {
                let revision = document.image_revision_of(icon_id);
                record_binding(target, name, w, h, generation, revision);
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
        if loader.is_pending(target, name, w, h)
            && refresh_binding(&*document, icon_id, target, name, w, h, generation)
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
        let revision = document.image_revision_of(icon_id);
        record_binding(target, name, w, h, generation, revision);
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
    fn forgotten_start_binding_repaints_the_cached_raster_on_next_projection() {
        // Regression: a Start completion dropped while the menu was closed left the node on the
        // placeholder while its binding still matched, so the next hit skipped the paint.
        let _guard = icon_test_lock().lock();
        test_reset_icon_bindings();
        let mut doc = FakeDoc::default();
        let target = IconTarget::StartSlot(0);
        test_record_binding(target, "icon-a", 20, 20, 7);
        note_icon_result("icon-a", 20, 20, sized_test_image("a", 20));
        forget_binding(target, 20, 20);
        let painted = schedule_visible_reporting_cache(
            &mut doc,
            "start-app-slot-1-icon",
            &mut None,
            target,
            "icon-a",
            20,
            20,
        )
        .expect("hit ok");
        assert!(painted);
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
        let repainted = apply_cached_binding(&mut doc, IconTarget::TaskSlot(1), 25, 25)
            .expect("cached repaint ok");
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

    #[test]
    fn skip_needs_the_node_to_still_show_the_recorded_paint() {
        // Regression: a record alone let a rebuilt or cleared node skip its paint and stay blank.
        let _guard = icon_test_lock().lock();
        test_reset_icon_bindings();
        let mut doc = FakeDoc::default();
        let target = IconTarget::StartSlot(0);
        let node = "start-app-slot-1-icon";
        doc.image_rgb8(node, test_image("a")).expect("paint ok");
        record_binding(target, "icon-a", 20, 20, 7, doc.image_revision_of(node));
        assert!(refresh_binding(&doc, node, target, "icon-a", 20, 20, 7));
        doc.image_reset(node).expect("reset ok");
        assert!(
            !refresh_binding(&doc, node, target, "icon-a", 20, 20, 7),
            "a node with no override must never be skipped"
        );
    }

    #[test]
    fn unpainted_record_is_never_a_skip() {
        let _guard = icon_test_lock().lock();
        test_reset_icon_bindings();
        let doc = FakeDoc::default();
        let target = IconTarget::StartSlot(0);
        record_binding(target, "icon-a", 20, 20, 7, None);
        assert!(!refresh_binding(
            &doc,
            "start-app-slot-1-icon",
            target,
            "icon-a",
            20,
            20,
            7
        ));
    }

    #[test]
    fn clear_slot_icon_resets_node_and_forgets_every_size() {
        let _guard = icon_test_lock().lock();
        test_reset_icon_bindings();
        let mut doc = FakeDoc::default();
        let target = IconTarget::StartSlot(0);
        let node = "start-app-slot-1-icon";
        doc.image_rgb8(node, test_image("a")).expect("paint ok");
        record_binding(target, "icon-a", 20, 20, 7, doc.image_revision_of(node));
        record_binding(target, "icon-a", 44, 44, 7, doc.image_revision_of(node));
        let other = IconTarget::StartSlot(1);
        doc.image_rgb8("start-app-slot-2-icon", test_image("b"))
            .expect("paint ok");
        record_binding(
            other,
            "icon-b",
            20,
            20,
            7,
            doc.image_revision_of("start-app-slot-2-icon"),
        );
        clear_slot_icon(&mut doc, node, target).expect("clear ok");
        assert_eq!(doc.image_revision_of(node), None, "node image is reset");
        assert!(!refresh_binding(&doc, node, target, "icon-a", 20, 20, 7));
        assert!(!refresh_binding(&doc, node, target, "icon-a", 44, 44, 7));
        assert!(
            refresh_binding(&doc, "start-app-slot-2-icon", other, "icon-b", 20, 20, 7),
            "clearing one slot leaves the other slot's binding intact"
        );
    }

    #[test]
    fn cached_repaint_records_the_revision_it_painted() {
        let _guard = icon_test_lock().lock();
        test_reset_icon_bindings();
        let mut doc = FakeDoc::default();
        let target = IconTarget::TaskSlot(1);
        note_icon_result("icon-a", 25, 25, sized_test_image("a", 20));
        record_binding(target, "icon-a", 25, 25, 3, None);
        assert!(apply_cached_binding(&mut doc, target, 25, 25).expect("repaint ok"));
        assert!(refresh_binding(
            &doc,
            "task-slot-2-icon",
            target,
            "icon-a",
            25,
            25,
            3
        ));
    }
}
