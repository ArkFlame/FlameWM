//! Keyboard/wheel fuzz for the Start application flyout. After every key, each visible slot
//! must carry a non-empty label naming the application at `scroll + slot`, hidden slots must
//! stay hidden, and the highlight must sit inside the visible window.
//!
//! The key driver mirrors `move_start_selection` and `wheel_start_list` (app rows only: the
//! `AllPrograms` flyout has no session rows and no headers) over the same pure helpers
//! (`start_scroll_max`, `start_scroll_step`, `START_WHEEL_ROWS`, `ListSelection`). Every frame
//! is rendered by the real `project_start_scroll_at`.

use super::tests::{project_start_doc, start_test_app, FakeDoc};
use super::*;
use crate::projection::{start_scroll_max, start_scroll_step, START_WHEEL_ROWS};
use flamewm_shell_core::selection::ListSelection;
use flamewm_shell_core::start_menu::StartView;

const SEED: u64 = 0x9E37_79B9_7F4A_7C15;
const KEYS_PER_RUN: usize = 300;
const COUNTS: [usize; 7] = [0, 1, 7, 8, 9, 20, 200];

#[derive(Clone, Copy, Debug)]
enum Key {
    Down,
    Up,
    PageDown,
    PageUp,
    Home,
    End,
    Left,
    Right,
    WheelUp,
    WheelDown,
}

const KEY_SET: [Key; 10] = [
    Key::Down,
    Key::Up,
    Key::PageDown,
    Key::PageUp,
    Key::Home,
    Key::End,
    Key::Left,
    Key::Right,
    Key::WheelUp,
    Key::WheelDown,
];

struct Xorshift64(u64);

impl Xorshift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

fn build_model(count: usize) -> StartModel {
    let apps = (0..count)
        .map(|index| {
            start_test_app(
                &format!("org.example.app{index:03}"),
                &format!("App {index:03}"),
                "Utility",
            )
        })
        .collect();
    let mut model = StartModel::new(apps);
    model.view = StartView::AllPrograms;
    model
}

/// Application index named by a slot label, `None` for an empty or foreign label.
fn label_index(label: &str) -> Option<usize> {
    label.strip_prefix("App ")?.parse().ok()
}

struct Flyout<'a> {
    model: &'a StartModel,
    doc: FakeDoc,
    scroll: usize,
    selection: ListSelection,
    scrolls: usize,
}

impl<'a> Flyout<'a> {
    fn new(model: &'a StartModel) -> Self {
        Self {
            model,
            doc: project_start_doc(model, StartCategory::All, ""),
            scroll: 0,
            selection: ListSelection::default(),
            scrolls: 0,
        }
    }

    fn total(&self) -> usize {
        self.model.applications().len()
    }

    /// Visible window size, as `start_selectable_window` derives it.
    fn visible(&self) -> usize {
        let scroll = start_scroll_step(self.scroll, 0, start_scroll_max(self.total()));
        self.total()
            .saturating_sub(scroll)
            .min(START_APP_SLOT_COUNT)
    }

    fn render(&mut self) {
        let clamped = project_start_scroll_at(
            &mut self.doc,
            self.model,
            StartCategory::All,
            "",
            &SessionCapabilities::default(),
            false,
            false,
            self.scroll,
            None,
            START_ICON_PX,
        )
        .expect("the Start window projects");
        assert_eq!(
            clamped, self.scroll,
            "stored scroll must already be clamped"
        );
    }

    /// `scroll_start_list`: clamped move; a real move reprojects and clears the keyboard highlight.
    fn scroll_by(&mut self, delta: isize) -> bool {
        let max = start_scroll_max(self.total());
        let current = start_scroll_step(self.scroll, 0, max);
        let next = start_scroll_step(current, delta, max);
        if next == current {
            return false;
        }
        self.scroll = next;
        self.scrolls += 1;
        self.selection.reset();
        self.render();
        true
    }

    /// `move_start_selection` for app rows.
    fn move_selection(&mut self, delta: isize) {
        let count = self.visible();
        if let Some(cursor) = self.selection.highlighted() {
            let at_edge = if delta > 0 {
                cursor + 1 >= count
            } else {
                cursor == 0
            };
            if at_edge && self.scroll_by(delta.signum()) {
                let count = self.visible();
                if count > 0 {
                    let edge = if delta > 0 { count - 1 } else { 0 };
                    self.selection.jump(edge, count);
                }
                return;
            }
        }
        // Both ends wrap, as the real flyout does (this model has no session rows).
        match self.selection.highlighted() {
            Some(cursor) if delta > 0 && cursor + 1 >= count => {
                self.selection.jump(0, count);
            }
            Some(0) if delta < 0 => {
                self.selection.jump(count.saturating_sub(1), count);
            }
            _ => {
                self.selection.step(delta, count);
            }
        }
        if self
            .selection
            .highlighted()
            .is_some_and(|slot| slot >= count)
        {
            self.selection.reset();
        }
    }

    /// `wheel_start_list` without a pointer hover.
    fn wheel(&mut self, delta: isize) {
        if self.scroll_by(delta) {
            return;
        }
        self.selection.reset();
    }

    /// Keys outside `route.rs` (`navigation_delta` maps only Up/Down in the flyout) reach no
    /// Start list handler, so they leave the list state untouched.
    fn apply(&mut self, key: Key) {
        match key {
            Key::Down => self.move_selection(1),
            Key::Up => self.move_selection(-1),
            Key::WheelUp => self.wheel(-START_WHEEL_ROWS),
            Key::WheelDown => self.wheel(START_WHEEL_ROWS),
            Key::PageDown | Key::PageUp | Key::Home | Key::End | Key::Left | Key::Right => {}
        }
    }

    fn assert_invariants(&self, count: usize, key: Key, step: usize) {
        let ctx = || {
            format!(
                "N={count} step={step} key={key:?} scroll={} highlight={:?}",
                self.scroll,
                self.selection.highlight()
            )
        };
        assert!(
            self.scroll <= start_scroll_max(count),
            "scroll past max: {}",
            ctx()
        );
        let rows = count.saturating_sub(self.scroll).min(START_APP_SLOT_COUNT);
        assert_eq!(self.visible(), rows, "window size: {}", ctx());
        let mut seen = Vec::with_capacity(rows);
        for slot in 0..START_APP_SLOT_COUNT {
            let button = format!("start-app-slot-{}", slot + 1);
            let label = self
                .doc
                .texts
                .get(&format!("{button}-label"))
                .map_or("", String::as_str);
            let shown = self.doc.visible.get(&button).copied().unwrap_or(false);
            if slot >= rows {
                assert!(!shown, "hidden slot {slot} is painted: {}", ctx());
                continue;
            }
            assert!(shown, "visible slot {slot} is hidden: {}", ctx());
            assert!(!label.is_empty(), "blank label in slot {slot}: {}", ctx());
            let index = label_index(label)
                .unwrap_or_else(|| panic!("foreign label {label:?} in slot {slot}: {}", ctx()));
            assert_eq!(
                index,
                self.scroll + slot,
                "slot {slot} names the wrong app: {}",
                ctx()
            );
            assert!(index < count, "app index out of range: {}", ctx());
            seen.push(index);
        }
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), rows, "duplicate app in window: {}", ctx());
        if let Some(slot) = self.selection.highlighted() {
            assert!(slot < rows, "highlight outside window: {}", ctx());
        }
    }
}

#[test]
fn start_flyout_labels_and_highlight_hold_under_random_keys() {
    for count in COUNTS {
        let model = build_model(count);
        let mut flyout = Flyout::new(&model);
        flyout.assert_invariants(count, Key::WheelUp, 0);
        let mut rng = Xorshift64(SEED);
        for step in 0..KEYS_PER_RUN {
            let key = KEY_SET[(rng.next_u64() % KEY_SET.len() as u64) as usize];
            flyout.apply(key);
            flyout.assert_invariants(count, key, step);
        }
        if count > START_APP_SLOT_COUNT {
            assert!(
                flyout.scrolls > 0,
                "N={count}: the sequence never scrolled, so the window path is untested"
            );
        }
    }
}

/// Count, row list, slot lookup and selectable window must derive from one row set for every
/// category and query: a count above the rows (or a slot past them) shows as a blank slot.
#[test]
fn start_count_rows_and_slots_agree_across_categories_and_queries() {
    use crate::projection::{
        start_application_name_for_slot, start_program_row_at, start_program_row_count,
        start_program_rows, start_scroll_max, start_selectable_window, ProgramRow,
    };
    let mut model = build_model(20);
    model.view = StartView::Categories;
    let categories = [
        StartCategory::All,
        StartCategory::Favorites,
        StartCategory::Utilities,
        StartCategory::Games,
        StartCategory::System,
        StartCategory::Power,
    ];
    let queries = ["", "app", "app01", "zzz"];
    for category in categories {
        for query in queries {
            let total = start_program_row_count(&model, category, query);
            let rows = start_program_rows(&model, category, query);
            assert_eq!(total, rows.len(), "{category:?} {query:?}: count vs rows");
            assert!(
                rows.iter().all(ProgramRow::is_selectable),
                "{category:?} {query:?}: a non-app row reached the list"
            );
            for slot in 0..total {
                assert!(
                    start_program_row_at(&model, category, query, slot).is_some(),
                    "{category:?} {query:?}: slot {slot} below the count has no row"
                );
                let name = start_application_name_for_slot(&model, category, query, slot);
                assert!(
                    name.as_deref().is_some_and(|name| !name.is_empty()),
                    "{category:?} {query:?}: slot {slot} maps to a blank label"
                );
            }
            assert!(
                start_application_name_for_slot(&model, category, query, total).is_none(),
                "{category:?} {query:?}: a slot past the count names an application"
            );
            for offset in 0..=start_scroll_max(total) {
                let window =
                    start_selectable_window(&model, category, query, offset, START_APP_SLOT_COUNT);
                let expected = total.saturating_sub(offset).min(START_APP_SLOT_COUNT);
                assert_eq!(
                    window.len(),
                    expected,
                    "{category:?} {query:?} offset {offset}: window length vs visible count"
                );
                assert!(window.iter().all(|selectable| *selectable));
            }
        }
    }
}
