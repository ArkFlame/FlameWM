//! Clock calendar popup view state. Date math is owned by `flamewm_shell_core`;
//! this module only holds the Days/Months/Years presentation and its navigation.

use std::cell::Cell;

pub use flamewm_shell_core::{shift_month, CalendarCell, CalendarGrid, CalendarMonth};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CalendarView {
    #[default]
    Days,
    Months,
    Years,
}

/// Identity of the 42-cell Days grid last written to this popup's document.
/// The first weekday is a pure function of `(year, month)` and the today marker
/// of `today`, so an unchanged key means every cell already holds its projected
/// text, marker and colors. The midnight timer reprojects with a new `today`,
/// which changes the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GridKey {
    pub(crate) year: i32,
    pub(crate) month: u8,
    pub(crate) today: (i32, u8, u8),
}

/// Popup state kept by the quick-control host. Benign system snapshots never
/// touch it; only calendar actions change it.
#[derive(Debug, Clone)]
pub struct CalendarState {
    pub view: CalendarView,
    pub year: i32,
    pub month: u8,
    pub selected: Option<(i32, u8, u8)>,
    /// Shows the ISO week-number column beside the Days grid. Off by default, as in Plasma's
    /// calendar; the toggle lives in the popup's navigation row.
    pub show_weeks: bool,
    /// Days grid last painted into this popup's document. It shares the popup's
    /// lifetime: the quick-control host owns one `CalendarState` per app
    /// instance, and a fresh app or test starts empty, so a new document cannot
    /// inherit another document's cached grid. This is cache, not identity: it
    /// is excluded from equality so a projection never reads as a state change
    /// and never schedules an extra wake.
    pub(crate) grid_cache: Cell<Option<GridKey>>,
}

impl PartialEq for CalendarState {
    fn eq(&self, other: &Self) -> bool {
        self.view == other.view
            && self.year == other.year
            && self.month == other.month
            && self.selected == other.selected
            && self.show_weeks == other.show_weeks
    }
}

impl Eq for CalendarState {}

impl CalendarState {
    /// Days view on the month of `today`, with today selected.
    #[must_use]
    pub fn for_today(today: (i32, u8, u8)) -> Self {
        Self {
            view: CalendarView::Days,
            year: today.0,
            month: today.1,
            selected: Some(today),
            show_weeks: false,
            grid_cache: Cell::new(None),
        }
    }

    /// Applies one calendar action. Unknown actions are ignored.
    pub fn apply(&mut self, action: &str, today: (i32, u8, u8)) {
        match action {
            "calendar.view.days" => self.view = CalendarView::Days,
            "calendar.view.months" => self.view = CalendarView::Months,
            "calendar.view.years" => self.view = CalendarView::Years,
            "calendar.weeks.toggle" => self.show_weeks = !self.show_weeks,
            "calendar.prev" => self.step(-1),
            "calendar.next" => self.step(1),
            "calendar.today" => {
                self.year = today.0;
                self.month = today.1;
                self.selected = Some(today);
                self.view = CalendarView::Days;
            }
            _ => {
                if let Some(index) = action.strip_prefix("calendar.day.") {
                    self.pick_day(index, today);
                } else if let Some(index) = action.strip_prefix("calendar.pick.month.") {
                    if let Ok(month) = index.parse::<u8>() {
                        if (1..=12).contains(&month) {
                            self.month = month;
                            self.view = CalendarView::Days;
                        }
                    }
                } else if let Some(index) = action.strip_prefix("calendar.pick.year.") {
                    if let Ok(offset) = index.parse::<i32>() {
                        if (1..=12).contains(&offset) {
                            self.year = year_page_start(self.year) + offset - 1;
                            self.view = CalendarView::Months;
                        }
                    }
                }
            }
        }
    }

    /// Days grid for the displayed month, or `None` for an invalid state.
    #[must_use]
    pub fn grid(&self, today: (i32, u8, u8)) -> Option<CalendarGrid> {
        CalendarGrid::build_for_date(self.year, self.month, today.0, today.1, today.2)
    }

    fn step(&mut self, delta: i32) {
        match self.view {
            CalendarView::Days => {
                if (self.year == i32::MAX && self.month == 12 && delta > 0)
                    || (self.year == i32::MIN && self.month == 1 && delta < 0)
                {
                    return;
                }
                let (year, month) = shift_month(self.year, self.month, delta);
                self.year = year;
                self.month = month;
            }
            CalendarView::Months => {
                if let Some(year) = self.year.checked_add(delta) {
                    self.year = year;
                }
            }
            CalendarView::Years => {
                if let Some(year) = self.year.checked_add(delta * 12) {
                    self.year = year;
                }
            }
        }
    }

    fn pick_day(&mut self, index: &str, today: (i32, u8, u8)) {
        let Ok(index) = index.parse::<usize>() else {
            return;
        };
        if !(1..=42).contains(&index) {
            return;
        }
        let Some(grid) = self.grid(today) else {
            return;
        };
        let cell = &grid.cells[index - 1];
        self.selected = Some((cell.year, cell.month, cell.day));
        if cell.month_kind != flamewm_shell_core::CalendarMonth::Current {
            self.year = cell.year;
            self.month = cell.month;
        }
    }
}

/// First year shown by the Years grid: 12-year pages aligned on multiples of 12.
#[must_use]
pub fn year_page_start(year: i32) -> i32 {
    (i64::from(year).div_euclid(12) * 12).clamp(i64::from(i32::MIN), i64::from(i32::MAX - 11))
        as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: (i32, u8, u8) = (2026, 10, 13);

    #[test]
    fn days_prev_next_move_one_month_across_year_boundary() {
        let mut state = CalendarState::for_today((2026, 12, 1));
        state.apply("calendar.next", TODAY);
        assert_eq!((state.year, state.month), (2027, 1));
        state.apply("calendar.prev", TODAY);
        state.apply("calendar.prev", TODAY);
        assert_eq!((state.year, state.month), (2026, 11));
    }

    #[test]
    fn months_prev_next_move_one_year_and_years_move_a_page() {
        let mut state = CalendarState::for_today(TODAY);
        state.apply("calendar.view.months", TODAY);
        state.apply("calendar.next", TODAY);
        assert_eq!((state.year, state.month), (2027, 10));
        state.apply("calendar.view.years", TODAY);
        state.apply("calendar.next", TODAY);
        assert_eq!(state.year, 2039);
        state.apply("calendar.prev", TODAY);
        assert_eq!(state.year, 2027);
    }

    #[test]
    fn years_pick_drills_to_months_then_to_days() {
        let mut state = CalendarState::for_today(TODAY);
        state.apply("calendar.view.years", TODAY);
        // Page of 2026 is 2016..=2027; slot 11 is 2026.
        state.apply("calendar.pick.year.11", TODAY);
        assert_eq!(state.year, 2026);
        assert_eq!(state.view, CalendarView::Months);
        state.apply("calendar.pick.month.2", TODAY);
        assert_eq!((state.year, state.month), (2026, 2));
        assert_eq!(state.view, CalendarView::Days);
    }

    #[test]
    fn today_returns_to_current_month_and_selects_today() {
        let mut state = CalendarState::for_today((2028, 2, 29));
        state.apply("calendar.view.years", TODAY);
        state.apply("calendar.today", TODAY);
        assert_eq!((state.year, state.month), (2026, 10));
        assert_eq!(state.selected, Some(TODAY));
    }

    #[test]
    fn selecting_a_grid_cell_uses_its_real_date() {
        let mut state = CalendarState::for_today(TODAY);
        // Row 1 of Oct 2026 starts Mon Sep 28; cell 1 is that day.
        state.apply("calendar.day.1", TODAY);
        assert_eq!(state.selected, Some((2026, 9, 28)));
        // Choosing an outside-month day follows to that month (d28bff3ab), so the
        // next index addresses September's grid: its cell 16 is 2026-09-15.
        state.apply("calendar.day.16", TODAY);
        assert_eq!(state.selected, Some((2026, 9, 15)));
    }

    #[test]
    fn unknown_or_malformed_actions_leave_state_unchanged() {
        let before = CalendarState::for_today(TODAY);
        let mut state = before.clone();
        state.apply("calendar.day.99", TODAY);
        state.apply("calendar.day.x", TODAY);
        state.apply("calendar.pick.month.13", TODAY);
        state.apply("audio.tab.devices", TODAY);
        assert_eq!(state, before);
    }

    #[test]
    fn week_numbers_toggle_off_by_default_and_count_as_state_change() {
        let mut state = CalendarState::for_today(TODAY);
        assert!(!state.show_weeks);
        let before = state.clone();
        state.apply("calendar.weeks.toggle", TODAY);
        assert!(state.show_weeks);
        // A toggle must differ under equality, or the popup would not reproject.
        assert_ne!(state, before);
        state.apply("calendar.weeks.toggle", TODAY);
        assert_eq!(state, before);
    }

    #[test]
    fn year_page_start_aligns_to_twelve() {
        assert_eq!(year_page_start(2026), 2016);
        assert_eq!(year_page_start(2028), 2028);
        assert_eq!(year_page_start(-1), -12);
    }
}
