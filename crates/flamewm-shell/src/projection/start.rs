//! Start menu projection: visible results, category filter, error line and slot lookups.

use std::cell::RefCell;

use super::*;
use flamewm_shell_core::start_menu::StartView;

/// The single Start result owner: every projection and click path reads this.
/// A non-empty query searches ALL categories; an empty query shows the selected
/// presentation category, or the flat All Programs list in that view.
#[must_use]
pub fn start_visible_results<'a>(
    model: &'a StartModel,
    category: StartCategory,
    query: &str,
) -> Vec<&'a flamewm_api::applications::DesktopApplication> {
    if !query.trim().is_empty() {
        return model.query_view(query);
    }
    if model.view == StartView::AllPrograms {
        return model.results_view();
    }
    match category {
        // No flyout until a category is chosen: All is the closed state in the KDE-style rail.
        StartCategory::All => Vec::new(),
        StartCategory::Power => Vec::new(),
        StartCategory::Favorites => {
            model.category_view(flamewm_shell_core::start_menu::StartCategory::Favorites)
        }
        _ => {
            // One pass over the sorted order: the bucket check and the collect share one iterator.
            let applications = model.applications();
            model
                .sorted_order()
                .iter()
                .filter(|&&index| index_matches_category(model, index, category))
                .map(|&index| &applications[index])
                .collect()
        }
    }
}

/// `application_matches_category` by application index. Reads the bucket cached in the model
/// at set build, so the hot paths never re-derive it from the raw desktop categories.
fn index_matches_category(model: &StartModel, index: usize, category: StartCategory) -> bool {
    match category_bucket(category) {
        None => category == StartCategory::All,
        Some(bucket) => model.bucket_at(index) == bucket,
    }
}

/// Number of applications [`start_visible_results`] would list, without collecting
/// them. Pointer motion and keyboard steps read only the count.
#[must_use]
fn start_visible_count(model: &StartModel, category: StartCategory, query: &str) -> usize {
    if !query.trim().is_empty() {
        return model.filtered_count(flamewm_shell_core::start_menu::StartCategory::All, query);
    }
    if model.view == StartView::AllPrograms {
        return model.applications().len();
    }
    match category {
        StartCategory::All => 0,
        StartCategory::Power => 0,
        StartCategory::Favorites => {
            model.filtered_count(flamewm_shell_core::start_menu::StartCategory::Favorites, "")
        }
        _ => (0..model.applications().len())
            .filter(|&index| index_matches_category(model, index, category))
            .count(),
    }
}

/// Application at `index` of [`start_visible_results`], stopping at the match instead
/// of collecting the whole list.
#[must_use]
fn start_visible_nth<'a>(
    model: &'a StartModel,
    category: StartCategory,
    query: &str,
    index: usize,
) -> Option<&'a DesktopApplication> {
    if !query.trim().is_empty() {
        return model.filtered_nth(
            flamewm_shell_core::start_menu::StartCategory::All,
            query,
            index,
        );
    }
    if model.view == StartView::AllPrograms {
        return model
            .sorted_order()
            .get(index)
            .map(|&sorted| &model.applications()[sorted]);
    }
    match category {
        StartCategory::All => None,
        StartCategory::Power => None,
        StartCategory::Favorites => model.filtered_nth(
            flamewm_shell_core::start_menu::StartCategory::Favorites,
            "",
            index,
        ),
        _ => model
            .sorted_order()
            .iter()
            .filter(|&&sorted| index_matches_category(model, sorted, category))
            .nth(index)
            .map(|&sorted| &model.applications()[sorted]),
    }
}

/// Whether the rail lists `category` for this catalog and session. Application categories use
/// the same predicate as the flyout list, so a category row exists exactly when it would have
/// rows; Favorites needs a star and Power needs a session action.
#[must_use]
pub fn start_category_visible(
    category: StartCategory,
    model: &StartModel,
    session: &SessionCapabilities,
) -> bool {
    match category {
        StartCategory::Power => session_available(*session),
        StartCategory::Favorites => !model.favorites().is_empty(),
        StartCategory::All => true,
        _ => model
            .applications()
            .iter()
            .any(|application| application_matches_category(application, category)),
    }
}

/// Identity of one catalog projection. Audit (E50): `StartModel::generation()` is drawn,
/// never from a per-instance counter that could reset across replacements, from the
/// process-global `NEXT_MODEL_GENERATION` (`AtomicU64` starting at 1, advanced by
/// `fetch_add`) in `flamewm-shell-core/src/start_menu.rs`. `StartModel::new`, its `Clone`
/// impl, `rebuild` (application-set replacement) and `set_favorites` each allocate a fresh
/// value there, so a freed model whose address is recycled by a new allocation cannot reuse
/// the old `ptr + generation` pair (absent a 2^64 counter wrap). Session flags are the only
/// other visibility input and are part of the key. No settings revision reaches this
/// projection: favorites arrive through `set_favorites`, which allocates a fresh
/// generation, so favorites/session changes are exhaustively covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CategoryCacheKey {
    model: *const StartModel,
    applications: *const DesktopApplication,
    generation: u64,
    session: SessionCapabilities,
    application_count: usize,
    favorite_count: usize,
}

struct CategoryCache {
    key: CategoryCacheKey,
    categories: Vec<StartCategory>,
}

thread_local! {
    /// Memoized category rail for one [`CategoryCacheKey`]. Audit (E49): unlike
    /// the audio projection digest, this cache stores computed data, not a
    /// write-skip digest, so a recreated document cannot inherit stale output
    /// from it. A hit returns the category list and the caller still paints it
    /// unconditionally ([`project_start`] writes every category row), so no
    /// reset hook is needed at any document-creation site; a reset would only
    /// force a catalog rescan. Correctness rests on the key: the model
    /// generation is globally unique and fresh on every change (see
    /// [`CategoryCacheKey`]), so a hit can only serve data computed from the
    /// same model and session the caller is painting.
    static CATEGORY_CACHE: RefCell<Option<CategoryCache>> = const { RefCell::new(None) };
    #[cfg(test)]
    static CATEGORY_CACHE_TEST_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    #[cfg(test)]
    static CATEGORY_SCAN_COUNT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn category_cache_enabled() -> bool {
    CATEGORY_CACHE_TEST_ENABLED.with(std::cell::Cell::get)
}

#[cfg(not(test))]
fn category_cache_enabled() -> bool {
    true
}

fn cached_categories(key: CategoryCacheKey) -> Option<Vec<StartCategory>> {
    CATEGORY_CACHE.with(|cache| {
        let cache = cache.borrow();
        cache
            .as_ref()
            .filter(|entry| entry.key == key)
            .map(|entry| entry.categories.clone())
    })
}

fn remember_categories(key: CategoryCacheKey, categories: &[StartCategory]) {
    CATEGORY_CACHE.with(|cache| {
        *cache.borrow_mut() = Some(CategoryCache {
            key,
            categories: categories.to_vec(),
        });
    });
}

/// Rail categories in presentation order, computed from the installed catalog. Empty groups are
/// hidden (KDE Application Menu does the same) instead of rendering a fixed category list.
/// The scan is memoized for one model generation and session, so repeated rail/flyout opens
/// reuse the small category list instead of rescanning every application per category.
#[must_use]
pub fn start_visible_categories(
    model: &StartModel,
    session: &SessionCapabilities,
) -> Vec<StartCategory> {
    let key = CategoryCacheKey {
        model: std::ptr::from_ref::<StartModel>(model),
        applications: model.applications().as_ptr(),
        generation: model.generation(),
        session: *session,
        application_count: model.applications().len(),
        favorite_count: model.favorites().len(),
    };
    if category_cache_enabled() {
        if let Some(categories) = cached_categories(key) {
            return categories;
        }
    }
    let categories = visible_categories_uncached(model, session);
    if category_cache_enabled() {
        remember_categories(key, &categories);
    }
    categories
}

#[allow(clippy::trivially_copy_pass_by_ref)] // kept by reference to match the cached caller
fn visible_categories_uncached(
    model: &StartModel,
    session: &SessionCapabilities,
) -> Vec<StartCategory> {
    #[cfg(test)]
    CATEGORY_SCAN_COUNT.with(|count| count.set(count.get() + 1));
    PRESENTATION_CATEGORIES
        .iter()
        .map(|(_, category)| *category)
        .filter(|category| start_category_visible(*category, model, session))
        .collect()
}

/// Test-only probe: enables the production cache path on this thread and counts full scans.
#[cfg(test)]
struct CategoryCacheProbe {
    scans_at_start: u64,
}

#[cfg(test)]
impl CategoryCacheProbe {
    fn new() -> Self {
        CATEGORY_CACHE.with(|cache| *cache.borrow_mut() = None);
        CATEGORY_CACHE_TEST_ENABLED.with(|enabled| enabled.set(true));
        Self {
            scans_at_start: CATEGORY_SCAN_COUNT.with(std::cell::Cell::get),
        }
    }

    fn scans(&self) -> u64 {
        CATEGORY_SCAN_COUNT.with(std::cell::Cell::get) - self.scans_at_start
    }
}

#[cfg(test)]
impl Drop for CategoryCacheProbe {
    fn drop(&mut self) {
        CATEGORY_CACHE_TEST_ENABLED.with(|enabled| enabled.set(false));
        CATEGORY_CACHE.with(|cache| *cache.borrow_mut() = None);
    }
}

/// The one selected-row style of the Start menu: the category hover. Its wash is the row
/// fill and its edge is the row ring. Every Start row kind (rail category, app row, session
/// row) paints it for hover, keyboard and the open category alike, so there is one look.
/// Owned by `flamewm_ui_core::context_menu`, shared with `ui/shared/menu.css`.
pub const SELECTED_ROW_WASH_ALPHA: u8 = flamewm_ui_core::context_menu::MENU_SELECT_WASH_ALPHA;
/// Edge alpha of the shared selected-row style (see [`SELECTED_ROW_WASH_ALPHA`]).
pub const SELECTED_ROW_EDGE_ALPHA: u8 = flamewm_ui_core::context_menu::MENU_SELECT_EDGE_ALPHA;

/// Wash of the shared selected-row style.
#[must_use]
pub fn selected_row_wash() -> UiColor {
    UiColor {
        a: SELECTED_ROW_WASH_ALPHA,
        ..task_accent()
    }
}

/// Edge of the shared selected-row style.
#[must_use]
pub fn selected_row_edge() -> UiColor {
    UiColor {
        a: SELECTED_ROW_EDGE_ALPHA,
        ..task_accent()
    }
}

/// Row fill for a Start row: the shared selected-row wash whenever the row is highlighted by
/// hover or keyboard, otherwise none.
#[must_use]
pub fn start_row_fill(
    highlight: Option<flamewm_shell_core::selection::Highlight>,
) -> Option<UiColor> {
    highlight.map(|_| selected_row_wash())
}

/// Row ring for a Start row: the shared selected-row edge whenever the row is highlighted.
#[must_use]
pub fn start_row_ring(
    highlight: Option<flamewm_shell_core::selection::Highlight>,
) -> Option<UiColor> {
    highlight.map(|_| selected_row_edge())
}

#[cfg(test)]
mod selected_row_style_tests {
    use super::{selected_row_edge, selected_row_wash, start_row_fill, start_row_ring};
    use flamewm_shell_core::selection::Highlight;

    #[test]
    fn hover_and_keyboard_rows_share_the_category_selection_style() {
        for highlight in [Highlight::Hover(3), Highlight::Keyboard(3)] {
            assert_eq!(start_row_fill(Some(highlight)), Some(selected_row_wash()));
            assert_eq!(start_row_ring(Some(highlight)), Some(selected_row_edge()));
        }
    }

    #[test]
    fn unhighlighted_row_paints_nothing() {
        assert_eq!(start_row_fill(None), None);
        assert_eq!(start_row_ring(None), None);
    }
}

/// Rail, search field and flyout chrome. Runs after the app window, so it never filters the
/// application list a second time.
#[allow(clippy::too_many_arguments)]
pub fn project_start(
    document: &mut impl UiDocumentAccess,
    model: &StartModel,
    category: StartCategory,
    query: &str,
    session: &SessionCapabilities,
    show_all_programs_button: bool,
    show_search_box: bool,
) -> Result<(), String> {
    let searching = !query.trim().is_empty();
    // Search mode replaces the category rail in place with the result list; an empty query
    // restores the categories (and the flyout stays the owner of category entries).
    document.visible("start-categories", !searching)?;
    document.visible(START_SEARCH_RESULTS_NODE, searching)?;
    project_start_view_toggle(document, model, show_all_programs_button && !searching)?;
    let visible_categories = start_visible_categories(model, session);
    let mut category_node = String::with_capacity("start-category-".len() + 16);
    for (name, value) in PRESENTATION_CATEGORIES {
        // Hidden rows collapse (`display:none`), so the rail height follows the computed list.
        let visible = visible_categories.contains(&value);
        category_node.clear();
        category_node.push_str("start-category-");
        category_node.push_str(name);
        document.visible(&category_node, visible)?;
        // The open category keeps its dark-red highlight while the pointer is in the flyout.
        let selected =
            visible && !searching && model.view == StartView::Categories && value == category;
        if selected {
            document.background(&category_node, selected_row_wash())?;
            document.border(&category_node, selected_row_edge())?;
        } else {
            document.background_clear(&category_node)?;
            document.border_clear(&category_node)?;
        }
    }
    let show_search = show_search_box || searching;
    document.visible(START_SEARCH_NODE, show_search)?;
    document.visible(START_SEARCH_BOX_NODE, show_search)?;
    if searching {
        document.text_ref("start-search-label", query)?;
    } else {
        document.text_ref("start-search-label", "Search...")?;
    }
    Ok(())
}

/// Search field ids. The shell hides both when `start.showSearchBox` is off and no query is typed.
pub const START_SEARCH_NODE: &str = "start-search-field";
pub const START_SEARCH_BOX_NODE: &str = "start-search-box";

/// Search result list in the rail document; shown only while the query is non-empty.
pub const START_SEARCH_RESULTS_NODE: &str = "start-search-results";

/// Start error line. Markup must provide this node (hidden by default).
pub const START_STATUS_NODE: &str = "start-status-label";

/// Project the Start error line: shown with `message`, hidden when `None`.
pub fn project_start_error(
    document: &mut impl UiDocumentAccess,
    message: Option<&str>,
) -> Result<(), String> {
    match message {
        Some(message) => {
            document.text_ref(START_STATUS_NODE, message)?;
            document.visible(START_STATUS_NODE, true)
        }
        None => document.visible(START_STATUS_NODE, false),
    }
}

/// Start list row. `Header` rows are kept for the row protocol (never selectable or
/// launchable); the flat All Programs list no longer emits them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramRow<'a> {
    Header(char),
    App(&'a DesktopApplication),
    /// Session entry (Power / Session flyout).
    Session(flamewm_api::session::SessionAction),
}

impl ProgramRow<'_> {
    /// True for rows the highlight and Enter may land on: apps and session entries.
    #[must_use]
    pub fn is_selectable(&self) -> bool {
        !matches!(self, Self::Header(_))
    }
}

/// Letter heading for a name, case-insensitive: an uppercase letter, or `#` for any name that
/// does not start with a letter.
#[must_use]
#[cfg(test)]
pub fn program_bucket(name: &str) -> char {
    match name.trim_start().chars().next() {
        Some(first) if first.is_alphabetic() => first.to_uppercase().next().unwrap_or(first),
        _ => '#',
    }
}

/// Backspace or Escape with an empty query in All Programs returns to Categories.
#[must_use]
pub fn view_after_back(view: StartView, query_empty: bool) -> Option<StartView> {
    (view == StartView::AllPrograms && query_empty).then_some(StartView::Categories)
}

/// Next selectable slot from `cursor` moved by `delta` (sign only), skipping slots where
/// `selectable` is false (headers). `None` at either edge with no selectable slot left.
#[must_use]
pub fn next_selectable_slot(
    selectable: &[bool],
    cursor: Option<usize>,
    delta: isize,
) -> Option<usize> {
    let step = delta.signum();
    if step == 0 {
        return cursor.filter(|&slot| selectable.get(slot).copied().unwrap_or(false));
    }
    let len = isize::try_from(selectable.len()).unwrap_or(isize::MAX);
    let mut position = match cursor {
        Some(slot) => isize::try_from(slot).unwrap_or(isize::MAX),
        None if step > 0 => -1,
        None => len,
    };
    loop {
        position += step;
        if position < 0 || position >= len {
            return None;
        }
        let slot = usize::try_from(position).ok()?;
        if selectable[slot] {
            return Some(slot);
        }
    }
}

/// The Start list as rows: the flyout application list, flat and alphabetical in All Programs.
/// `slot` values everywhere index these rows.
#[must_use]
pub fn start_program_rows<'a>(
    model: &'a StartModel,
    category: StartCategory,
    query: &str,
) -> Vec<ProgramRow<'a>> {
    start_visible_results(model, category, query)
        .into_iter()
        .map(ProgramRow::App)
        .collect()
}

/// Number of Start rows, without building the list.
#[must_use]
pub fn start_program_row_count(model: &StartModel, category: StartCategory, query: &str) -> usize {
    start_visible_count(model, category, query)
}

/// Row at `index` of the Start list, without building the whole list.
#[must_use]
pub fn start_program_row_at<'a>(
    model: &'a StartModel,
    category: StartCategory,
    query: &str,
    index: usize,
) -> Option<ProgramRow<'a>> {
    start_visible_nth(model, category, query, index).map(ProgramRow::App)
}

/// Per-slot selectability for the window of `count` rows starting at `first`: `false` for headers.
/// One filtered pass produces the rows; the window is sliced from it, not looked up per slot.
#[must_use]
pub fn start_selectable_window(
    model: &StartModel,
    category: StartCategory,
    query: &str,
    first: usize,
    count: usize,
) -> Vec<bool> {
    let rows = start_visible_results(model, category, query);
    let end = first.saturating_add(count).min(rows.len());
    rows.get(first..end)
        .unwrap_or_default()
        .iter()
        .map(|&application| ProgramRow::App(application).is_selectable())
        .collect()
}

#[must_use]
pub fn start_application_for_slot(
    model: &StartModel,
    category: StartCategory,
    query: &str,
    slot: usize,
) -> Option<flamewm_api::DesktopAppId> {
    match start_program_row_at(model, category, query, slot)? {
        ProgramRow::App(application) => Some(application.id.clone()),
        ProgramRow::Header(_) | ProgramRow::Session(_) => None,
    }
}

/// User-visible name of the application in `slot`, for Start error text. Headers have no name.
#[must_use]
pub fn start_application_name_for_slot(
    model: &StartModel,
    category: StartCategory,
    query: &str,
    slot: usize,
) -> Option<String> {
    match start_program_row_at(model, category, query, slot)? {
        ProgramRow::App(application) => Some(application.name.clone()),
        ProgramRow::Header(_) | ProgramRow::Session(_) => None,
    }
}

/// Toggle label names the destination view; the chevron points there (right to All Programs,
/// left back to Categories).
pub const START_VIEW_TOGGLE: &str = "start-view-toggle";
pub const START_VIEW_TOGGLE_LABEL: &str = "start-view-toggle-label";
pub const START_VIEW_CHEVRON_LEFT: &str = "start-view-chevron-left";
pub const START_VIEW_CHEVRON_RIGHT: &str = "start-view-chevron-right";

/// Projects the All Programs toggle row: hidden unless `start.showAllProgramsButton` is on.
/// In All Programs it becomes the Back to categories row; both rows are the same node.
pub fn project_start_view_toggle(
    document: &mut impl UiDocumentAccess,
    model: &StartModel,
    show_all_programs_button: bool,
) -> Result<(), String> {
    let all_programs = model.view == flamewm_shell_core::start_menu::StartView::AllPrograms;
    document.visible(START_VIEW_TOGGLE, show_all_programs_button)?;
    document.text_ref(
        START_VIEW_TOGGLE_LABEL,
        if all_programs {
            "Back to categories"
        } else {
            "All programs"
        },
    )?;
    document.visible(START_VIEW_CHEVRON_LEFT, all_programs)?;
    document.visible(START_VIEW_CHEVRON_RIGHT, !all_programs)
}

/// Rows the Start application list moves per wheel tick.
pub const START_WHEEL_ROWS: isize = 3;

/// Largest Start list offset: the list shows `START_APP_SLOT_COUNT` rows at a time.
#[must_use]
pub fn start_scroll_max(total_rows: usize) -> usize {
    total_rows.saturating_sub(crate::async_projection::START_APP_SLOT_COUNT)
}

/// `offset` moved by `delta` rows, clamped to `0..=max`.
#[must_use]
pub fn start_scroll_step(offset: usize, delta: isize, max: usize) -> usize {
    offset.saturating_add_signed(delta).min(max)
}

/// Presentation bucket of a rail category. `None` means the category has no bucket: All and
/// Favorites/Power are decided by the model or the session, not by an application's categories.
fn category_bucket(category: StartCategory) -> Option<StartBucket> {
    match category {
        StartCategory::All | StartCategory::Power | StartCategory::Favorites => None,
        StartCategory::Development => Some(StartBucket::Development),
        StartCategory::Games => Some(StartBucket::Games),
        StartCategory::Graphics => Some(StartBucket::Graphics),
        StartCategory::Internet => Some(StartBucket::Internet),
        StartCategory::Multimedia => Some(StartBucket::Multimedia),
        StartCategory::System => Some(StartBucket::System),
        StartCategory::Utilities => Some(StartBucket::Utilities),
    }
}

fn application_matches_category(application: &DesktopApplication, category: StartCategory) -> bool {
    match category_bucket(category) {
        None => category == StartCategory::All,
        // Favorites membership comes from the model, not the presentation bucket.
        Some(bucket) => bucket_for_application(application) == bucket,
    }
}

#[cfg(test)]
mod category_tests;

#[cfg(test)]
mod all_programs_tests {
    use super::*;
    use crate::async_projection::tests::{
        project_start_doc, project_start_doc_with, start_test_app,
    };
    use crate::start::{StartViewAction, view_for_action};

    fn model() -> StartModel {
        StartModel::new(vec![
            start_test_app("org.example.calc", "Calculator", "Utility"),
            start_test_app("org.example.archive", "Archive", "Utility"),
            start_test_app("org.example.chess", "Chess", "Game"),
        ])
    }

    #[test]
    fn all_programs_slots_map_to_the_flat_alphabetical_list() {
        let mut model = model();
        model.view = StartView::AllPrograms;
        let name = |slot| start_application_name_for_slot(&model, StartCategory::All, "", slot);
        assert_eq!(name(0).as_deref(), Some("Archive"));
        assert_eq!(name(1).as_deref(), Some("Calculator"));
        assert_eq!(name(2).as_deref(), Some("Chess"));
        assert_eq!(name(3), None);
        assert_eq!(
            start_application_for_slot(&model, StartCategory::All, "", 1)
                .map(|id| id.as_str().to_owned())
                .as_deref(),
            Some("org.example.calc")
        );
        assert_eq!(
            start_selectable_window(&model, StartCategory::All, "", 0, 5),
            [true, true, true]
        );
    }

    #[test]
    fn search_in_all_programs_is_a_flat_match_list() {
        let mut model = model();
        model.view = StartView::AllPrograms;
        let name = |slot| start_application_name_for_slot(&model, StartCategory::All, "ca", slot);
        assert_eq!(name(0).as_deref(), Some("Calculator"));
        assert_eq!(name(1), None);
        assert_eq!(
            start_selectable_window(&model, StartCategory::All, "ca", 0, 5),
            [true]
        );
    }

    #[test]
    fn all_category_is_the_closed_flyout_until_a_category_is_chosen() {
        let model = model();
        assert_eq!(
            start_application_name_for_slot(&model, StartCategory::All, "", 0),
            None
        );
        assert_eq!(
            start_application_name_for_slot(&model, StartCategory::Games, "", 0).as_deref(),
            Some("Chess")
        );
    }

    #[test]
    fn view_actions_parse_and_reject_other_actions() {
        assert_eq!(
            view_for_action("start.view.all"),
            Some(StartViewAction::Show(StartView::AllPrograms))
        );
        assert_eq!(
            view_for_action("start.view.categories"),
            Some(StartViewAction::Show(StartView::Categories))
        );
        assert_eq!(
            view_for_action("start.view.toggle"),
            Some(StartViewAction::Toggle)
        );
        assert_eq!(view_for_action("start.category.games"), None);
    }

    #[test]
    fn projection_reports_view_label_and_chevrons() {
        let mut model = model();
        let doc = project_start_doc_with(&model, StartCategory::All, "", true, false);
        assert_eq!(
            doc.texts.get(START_VIEW_TOGGLE_LABEL).map(String::as_str),
            Some("All programs")
        );
        assert_eq!(doc.visible.get(START_VIEW_CHEVRON_RIGHT), Some(&true));
        assert_eq!(doc.visible.get("start-categories"), Some(&true));

        model.view = StartView::AllPrograms;
        let doc = project_start_doc_with(&model, StartCategory::All, "", true, false);
        assert_eq!(
            doc.texts.get(START_VIEW_TOGGLE_LABEL).map(String::as_str),
            Some("Back to categories")
        );
        assert_eq!(doc.visible.get(START_VIEW_CHEVRON_LEFT), Some(&true));
        assert_eq!(doc.visible.get("start-categories"), Some(&true));
        assert_eq!(
            doc.texts.get("start-app-slot-1-label").map(String::as_str),
            Some("Archive")
        );
        assert_eq!(doc.visible.get("start-app-slot-1-icon"), Some(&true));
        assert_eq!(
            doc.texts.get("start-app-slot-2-label").map(String::as_str),
            Some("Calculator")
        );
    }

    #[test]
    fn start_in_all_programs_without_the_button_has_no_back_row() {
        let mut model = model();
        model.view = StartView::AllPrograms;
        let doc = project_start_doc_with(&model, StartCategory::All, "", false, false);
        assert_eq!(doc.visible.get(START_VIEW_TOGGLE), Some(&false));
        assert_eq!(
            doc.texts.get("start-app-slot-1-label").map(String::as_str),
            Some("Archive")
        );
        let doc = project_start_doc_with(&model, StartCategory::All, "", true, false);
        assert_eq!(doc.visible.get(START_VIEW_TOGGLE), Some(&true));
        assert_eq!(doc.visible.get(START_VIEW_CHEVRON_LEFT), Some(&true));
    }

    #[test]
    fn hidden_search_box_appears_while_typing_and_hides_when_emptied() {
        let model = model();
        let doc = project_start_doc_with(&model, StartCategory::Games, "", false, false);
        assert_eq!(doc.visible.get(super::START_SEARCH_NODE), Some(&false));
        let doc = project_start_doc_with(&model, StartCategory::Games, "ca", false, false);
        assert_eq!(doc.visible.get(super::START_SEARCH_NODE), Some(&true));
        assert_eq!(
            doc.texts.get("start-search-label").map(String::as_str),
            Some("ca")
        );
        let doc = project_start_doc_with(&model, StartCategory::Games, "", false, false);
        assert_eq!(doc.visible.get(super::START_SEARCH_NODE), Some(&false));
        let doc = project_start_doc_with(&model, StartCategory::Games, "", false, true);
        assert_eq!(doc.visible.get(super::START_SEARCH_NODE), Some(&true));
        assert_eq!(
            doc.texts.get("start-search-label").map(String::as_str),
            Some("Search...")
        );
    }

    #[test]
    fn hovering_a_category_opens_its_flyout_at_that_row() {
        let doc = project_start_doc(&model(), StartCategory::Games, "");
        assert!(doc.sizes.contains_key("start-flyout"));
        assert_eq!(
            doc.texts.get("start-app-slot-1-label").map(String::as_str),
            Some("Chess")
        );
        // Games is the first visible rail row: Development is empty and hidden.
        assert_eq!(
            crate::async_projection::start_flyout_row_index(
                &model(),
                StartCategory::Games,
                "",
                &Default::default(),
            ),
            Some(0)
        );
        let closed = project_start_doc(&model(), StartCategory::All, "");
        assert_eq!(
            crate::async_projection::start_flyout_row_index(
                &model(),
                StartCategory::All,
                "",
                &Default::default(),
            ),
            None,
            "no category open means no flyout"
        );
        assert_eq!(
            closed
                .texts
                .get("start-app-slot-1-label")
                .map(String::as_str),
            Some("")
        );
    }
}

#[cfg(test)]
mod all_programs_rule_tests {
    use super::*;
    use crate::async_projection::tests::start_test_app;

    #[test]
    fn all_programs_rows_are_one_flat_case_insensitive_list() {
        let mut model = StartModel::new(vec![
            start_test_app("b.desktop", "beta", "Utility"),
            start_test_app("z.desktop", "Zed", "Utility"),
            start_test_app("a.desktop", "Alpha", "Utility"),
            start_test_app("p.desktop", "apple", "Utility"),
            start_test_app("n.desktop", "9Lives", "Utility"),
            start_test_app("t.desktop", "~tilde", "Utility"),
        ]);
        model.view = StartView::AllPrograms;
        let labels: Vec<String> = start_program_rows(&model, StartCategory::All, "")
            .iter()
            .map(|row| match row {
                ProgramRow::App(app) => app.name.clone(),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            labels,
            ["9Lives", "Alpha", "apple", "beta", "Zed", "~tilde"]
        );
    }

    #[test]
    fn bucket_folds_case_and_groups_non_letters() {
        assert_eq!(program_bucket("émile"), 'É');
        assert_eq!(program_bucket("  gimp"), 'G');
        assert_eq!(program_bucket("42"), '#');
        assert_eq!(program_bucket(""), '#');
    }

    #[test]
    fn back_only_leaves_all_programs_with_empty_query() {
        assert_eq!(
            view_after_back(StartView::AllPrograms, true),
            Some(StartView::Categories)
        );
        assert_eq!(view_after_back(StartView::AllPrograms, false), None);
        assert_eq!(view_after_back(StartView::Categories, true), None);
    }

    #[test]
    fn keyboard_steps_skip_header_slots() {
        let selectable = [false, true, false, true];
        assert_eq!(next_selectable_slot(&selectable, None, 1), Some(1));
        assert_eq!(next_selectable_slot(&selectable, Some(1), 1), Some(3));
        assert_eq!(next_selectable_slot(&selectable, Some(3), 1), None);
        assert_eq!(next_selectable_slot(&selectable, None, -1), Some(3));
        assert_eq!(next_selectable_slot(&selectable, Some(3), -1), Some(1));
        assert_eq!(next_selectable_slot(&selectable, Some(1), -1), None);
        assert_eq!(next_selectable_slot(&[false, false], None, 1), None);
    }
}

#[cfg(test)]
mod category_cache_tests {
    use super::*;
    use crate::async_projection::tests::start_test_app;

    fn two_apps() -> StartModel {
        StartModel::new(vec![
            start_test_app("org.example.calc", "Calculator", "Utility"),
            start_test_app("org.example.chess", "Chess", "Game"),
        ])
    }

    #[test]
    fn unchanged_generation_reuses_the_cached_rail() {
        let probe = CategoryCacheProbe::new();
        let model = two_apps();
        let session = SessionCapabilities::default();
        let first = start_visible_categories(&model, &session);
        assert_eq!(first, [StartCategory::Games, StartCategory::Utilities]);
        assert_eq!(probe.scans(), 1);
        for _ in 0..3 {
            assert_eq!(start_visible_categories(&model, &session), first);
        }
        assert_eq!(
            probe.scans(),
            1,
            "reopening the rail must not rescan applications"
        );
    }

    #[test]
    fn changed_generation_refreshes_the_cached_rail() {
        let probe = CategoryCacheProbe::new();
        let mut model = two_apps();
        let session = SessionCapabilities::default();
        assert_eq!(
            start_visible_categories(&model, &session),
            [StartCategory::Games, StartCategory::Utilities]
        );
        model.replace_applications(vec![start_test_app("org.example.gimp", "GIMP", "Graphics")]);
        let refreshed = start_visible_categories(&model, &session);
        assert_eq!(refreshed, [StartCategory::Graphics]);
        assert_eq!(
            probe.scans(),
            2,
            "a new generation must invalidate the rail"
        );
        assert_eq!(start_visible_categories(&model, &session), refreshed);
        assert_eq!(probe.scans(), 2);
    }

    #[test]
    fn favorites_only_change_refreshes_the_cached_rail() {
        let probe = CategoryCacheProbe::new();
        let mut model = two_apps();
        let session = SessionCapabilities::default();
        assert_eq!(
            start_visible_categories(&model, &session),
            [StartCategory::Games, StartCategory::Utilities]
        );
        model.set_favorites(vec!["org.example.calc".into()]);
        assert_eq!(
            start_visible_categories(&model, &session),
            [
                StartCategory::Favorites,
                StartCategory::Games,
                StartCategory::Utilities
            ]
        );
        assert_eq!(
            probe.scans(),
            2,
            "a favorites-only change must invalidate the rail"
        );
    }

    #[test]
    fn session_only_change_refreshes_the_cached_rail() {
        let probe = CategoryCacheProbe::new();
        let model = two_apps();
        let session = SessionCapabilities::default();
        assert_eq!(
            start_visible_categories(&model, &session),
            [StartCategory::Games, StartCategory::Utilities]
        );
        let session = SessionCapabilities {
            lock: true,
            ..SessionCapabilities::default()
        };
        assert_eq!(
            start_visible_categories(&model, &session),
            [
                StartCategory::Games,
                StartCategory::Utilities,
                StartCategory::Power
            ]
        );
        assert_eq!(
            probe.scans(),
            2,
            "a session-only change must invalidate the rail"
        );
    }

    #[test]
    fn cached_rail_keeps_empty_hiding_and_flyout_row_indices() {
        let probe = CategoryCacheProbe::new();
        let model = two_apps();
        let session = SessionCapabilities::default();
        let first = start_visible_categories(&model, &session);
        assert!(!first.contains(&StartCategory::Development));
        assert_eq!(start_visible_categories(&model, &session), first);
        assert_eq!(
            crate::async_projection::start_flyout_row_index(
                &model,
                StartCategory::Games,
                "",
                &session
            ),
            Some(0)
        );
        assert_eq!(
            crate::async_projection::start_flyout_row_index(
                &model,
                StartCategory::Utilities,
                "",
                &session
            ),
            Some(1)
        );
        assert_eq!(probe.scans(), 1);
    }

    #[test]
    fn cached_rail_does_not_stale_hover_generations() {
        let probe = CategoryCacheProbe::new();
        let model = two_apps();
        let session = SessionCapabilities::default();
        let visible = start_visible_categories(&model, &session);
        assert_eq!(start_visible_categories(&model, &session), visible);
        let mut note = crate::async_projection::StartViewNote::default();
        assert!(note.note_start_view(StartView::Categories, StartCategory::Games, ""));
        let before = note.hover_generation();
        note.cancel_hover();
        assert!(note.note_start_view(StartView::Categories, StartCategory::Games, ""));
        assert!(
            note.hover_generation() > before,
            "a re-entry is still a newer hover generation"
        );
        assert_eq!(probe.scans(), 1);
    }
}

#[cfg(test)]
mod direct_access_tests {
    use super::*;
    use crate::async_projection::tests::start_test_app;

    fn catalog() -> StartModel {
        StartModel::new(vec![
            start_test_app("org.example.calc", "Calculator", "Utility"),
            start_test_app("org.example.archive", "Archive", "Utility"),
            start_test_app("org.example.chess", "Chess", "Game"),
            start_test_app("org.example.gimp", "GIMP", "Graphics"),
        ])
    }

    fn name_at(
        model: &StartModel,
        category: StartCategory,
        query: &str,
        index: usize,
    ) -> Option<String> {
        match start_program_row_at(model, category, query, index)? {
            ProgramRow::App(application) => Some(application.name.clone()),
            _ => None,
        }
    }

    #[test]
    fn direct_access_reads_first_last_and_out_of_range_slots() {
        let mut model = catalog();
        model.view = StartView::AllPrograms;
        let total = start_program_row_count(&model, StartCategory::All, "");
        assert_eq!(total, 4);
        assert_eq!(
            name_at(&model, StartCategory::All, "", 0).as_deref(),
            Some("Archive")
        );
        assert_eq!(
            name_at(&model, StartCategory::All, "", total - 1).as_deref(),
            Some("GIMP")
        );
        assert_eq!(name_at(&model, StartCategory::All, "", total), None);
        assert_eq!(
            start_application_name_for_slot(&model, StartCategory::All, "", 0).as_deref(),
            Some("Archive")
        );
        assert_eq!(
            start_application_name_for_slot(&model, StartCategory::All, "", total - 1).as_deref(),
            Some("GIMP")
        );
        assert_eq!(
            start_application_name_for_slot(&model, StartCategory::All, "", total),
            None
        );
        assert_eq!(
            start_application_for_slot(&model, StartCategory::All, "", total - 1)
                .map(|id| id.as_str().to_owned())
                .as_deref(),
            Some("org.example.gimp")
        );
        assert_eq!(
            start_application_for_slot(&model, StartCategory::All, "", total),
            None
        );
    }

    #[test]
    fn direct_access_skips_hidden_entries_and_keeps_empty_categories_empty() {
        let model = catalog();
        assert_eq!(
            start_program_row_count(&model, StartCategory::Development, ""),
            0
        );
        assert!(start_program_row_at(&model, StartCategory::Development, "", 0).is_none());
        assert_eq!(
            start_application_name_for_slot(&model, StartCategory::Development, "", 0),
            None
        );
        assert_eq!(start_program_row_count(&model, StartCategory::Games, ""), 1);
        assert_eq!(
            name_at(&model, StartCategory::Games, "", 0).as_deref(),
            Some("Chess")
        );
        assert_eq!(name_at(&model, StartCategory::Games, "", 1), None);
        assert_eq!(
            start_application_name_for_slot(&model, StartCategory::Games, "", 0).as_deref(),
            Some("Chess")
        );
        assert_eq!(
            start_application_for_slot(&model, StartCategory::Games, "", 1),
            None
        );
        assert_eq!(
            name_at(&model, StartCategory::Utilities, "", 0).as_deref(),
            Some("Archive")
        );
        assert_eq!(
            name_at(&model, StartCategory::Utilities, "", 1).as_deref(),
            Some("Calculator")
        );
        assert_eq!(name_at(&model, StartCategory::Utilities, "", 2), None);
        assert!(start_program_row_at(&model, StartCategory::All, "", 0).is_none());
        assert_eq!(
            start_selectable_window(&model, StartCategory::Games, "", 0, 5),
            [true]
        );
        assert_eq!(
            start_selectable_window(&model, StartCategory::Development, "", 0, 5),
            Vec::<bool>::new()
        );
    }

    #[test]
    fn direct_access_keeps_search_mode_indices_across_categories() {
        let model = catalog();
        // A non-empty query searches all categories, even when a different one is selected.
        assert_eq!(
            start_program_row_count(&model, StartCategory::Utilities, "chess"),
            1
        );
        assert_eq!(
            name_at(&model, StartCategory::Utilities, "chess", 0).as_deref(),
            Some("Chess")
        );
        assert_eq!(
            start_application_name_for_slot(&model, StartCategory::Utilities, "chess", 0)
                .as_deref(),
            Some("Chess")
        );
        assert_eq!(
            start_application_for_slot(&model, StartCategory::Utilities, "chess", 1),
            None
        );
        assert_eq!(
            start_selectable_window(&model, StartCategory::Development, "chess", 0, 3),
            [true]
        );
    }

    #[test]
    fn selectable_window_reads_only_its_window() {
        let mut model = catalog();
        model.view = StartView::AllPrograms;
        assert_eq!(
            start_selectable_window(&model, StartCategory::All, "", 1, 2),
            [true, true]
        );
        assert_eq!(
            start_selectable_window(&model, StartCategory::All, "", 3, usize::MAX),
            [true]
        );
        assert_eq!(
            start_selectable_window(&model, StartCategory::All, "", 4, 5),
            Vec::<bool>::new()
        );
    }

    #[test]
    fn one_pass_window_equals_the_per_slot_lookup_for_every_window() {
        let categories = [
            StartCategory::All,
            StartCategory::Favorites,
            StartCategory::Power,
            StartCategory::Games,
            StartCategory::Utilities,
            StartCategory::Development,
        ];
        for view in [StartView::Categories, StartView::AllPrograms] {
            let mut model = catalog();
            model.set_favorites(vec!["org.example.chess".into(), "org.example.gimp".into()]);
            model.view = view;
            for category in categories {
                for query in ["", "chess", "ar"] {
                    let total = start_program_row_count(&model, category, query);
                    for first in 0..=total + 1 {
                        for count in 0..=total + 1 {
                            let expected: Vec<bool> = (first
                                ..first.saturating_add(count).min(total))
                                .filter_map(|index| {
                                    start_program_row_at(&model, category, query, index)
                                })
                                .map(|row| row.is_selectable())
                                .collect();
                            assert_eq!(
                                start_selectable_window(&model, category, query, first, count),
                                expected,
                                "view {view:?} query {query:?} window {first}+{count}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cached_bucket_predicate_matches_the_category_oracle() {
        let model = catalog();
        let categories = [
            StartCategory::All,
            StartCategory::Development,
            StartCategory::Games,
            StartCategory::Graphics,
            StartCategory::Internet,
            StartCategory::Multimedia,
            StartCategory::System,
            StartCategory::Utilities,
        ];
        for category in categories {
            for (index, application) in model.applications().iter().enumerate() {
                assert_eq!(
                    index_matches_category(&model, index, category),
                    application_matches_category(application, category),
                    "application {index}"
                );
            }
        }
    }
}
