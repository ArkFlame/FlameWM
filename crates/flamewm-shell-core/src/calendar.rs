//! Calendar grid projection: pure Gregorian month math and the 6x7 view model.
//! Split out of the crate root; the root re-exports this module so the public
//! `flamewm_shell_core::{CalendarMonth, CalendarCell, CalendarGrid, shift_month}`
//! path is unchanged (smithay `desktop/wayland/popup/mod.rs` facade pattern).

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalendarMonth {
    Previous,
    Current,
    Next,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarCell {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub month_kind: CalendarMonth,
    pub today: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarGrid {
    pub year: i32,
    pub month: u8,
    pub cells: [CalendarCell; 42],
}

impl CalendarGrid {
    #[must_use]
    pub fn build(year: i32, month: u8) -> Option<Self> {
        let (today_year, today_month, today_day) = today_date();
        Self::build_for_date(year, month, today_year, today_month, today_day)
    }

    #[must_use]
    pub fn build_for_date(
        year: i32,
        month: u8,
        today_year: i32,
        today_month: u8,
        today_day: u8,
    ) -> Option<Self> {
        if !(1..=12).contains(&month) {
            return None;
        }
        let days = days_in_month(year, month);
        let first = monday_index(year, month, 1);
        let (previous_year, previous_month) = shift_month(year, month, -1);
        let (next_year, next_month) = shift_month(year, month, 1);
        let previous_days = days_in_month(previous_year, previous_month);
        let mut cells = Vec::with_capacity(42);
        for index in 0..42 {
            let relative_day = index - i32::from(first) + 1;
            let (cell_year, cell_month, day, month_kind) = if relative_day < 1 {
                (
                    previous_year,
                    previous_month,
                    (i32::from(previous_days) + relative_day) as u8,
                    CalendarMonth::Previous,
                )
            } else if relative_day > i32::from(days) {
                (
                    next_year,
                    next_month,
                    (relative_day - i32::from(days)) as u8,
                    CalendarMonth::Next,
                )
            } else {
                (year, month, relative_day as u8, CalendarMonth::Current)
            };
            cells.push(CalendarCell {
                year: cell_year,
                month: cell_month,
                day,
                month_kind,
                today: cell_year == today_year && cell_month == today_month && day == today_day,
            });
        }
        Some(Self {
            year,
            month,
            cells: cells.try_into().ok()?,
        })
    }
}

#[must_use]
fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

#[must_use]
fn is_leap_year(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Monday=0..Sunday=6, Gregorian calendar.
#[must_use]
fn monday_index(year: i32, month: u8, day: u8) -> u8 {
    let mut y = i64::from(year);
    let mut m = i64::from(month);
    if m < 3 {
        y -= 1;
        m += 12;
    }
    let k = y.rem_euclid(100);
    let j = y.div_euclid(100);
    let h = (i64::from(day) + (13 * (m + 1)) / 5 + k + k / 4 + j / 4 + 5 * j).rem_euclid(7);
    // Zeller: 0=Sat,1=Sun,2=Mon,... -> Monday=0.
    ((h + 5).rem_euclid(7)) as u8
}

/// Calendar month arithmetic: `delta` months from `year`/`month`, wrapping years.
#[must_use]
pub fn shift_month(year: i32, month: u8, delta: i32) -> (i32, u8) {
    let index = i64::from(year) * 12 + i64::from(month) - 1 + i64::from(delta);
    let year = index.div_euclid(12) as i32;
    let month = index.rem_euclid(12) as u8 + 1;
    (year, month)
}

#[must_use]
fn today_date() -> (i32, u8, u8) {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    civil_date_from_days((seconds / 86_400) as i64)
}

// Howard Hinnant's proleptic Gregorian conversion, with epoch days as input.
#[must_use]
fn civil_date_from_days(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_part + 2) / 5 + 1;
    let month = month_part + if month_part < 10 { 3 } else { -9 };
    (year as i32 + i32::from(month <= 2), month as u8, day as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn september_2026_calendar_is_monday_first_and_marks_today() {
        let calendar = CalendarGrid::build_for_date(2026, 9, 2026, 9, 5).expect("valid month");
        assert_eq!(
            calendar.cells[0],
            CalendarCell {
                year: 2026,
                month: 8,
                day: 31,
                month_kind: CalendarMonth::Previous,
                today: false
            }
        );
        assert_eq!(calendar.cells[1].day, 1);
        assert_eq!(calendar.cells[5].day, 5);
        assert!(calendar.cells[5].today);
        assert_eq!(calendar.cells[41].month_kind, CalendarMonth::Next);
    }

    #[test]
    fn calendar_always_contains_six_monday_first_rows() {
        let calendar = CalendarGrid::build_for_date(2026, 9, 2000, 1, 1).expect("valid month");
        assert_eq!(calendar.cells.len(), 42);
        assert_eq!(calendar.cells[0].month_kind, CalendarMonth::Previous);
        assert_eq!(calendar.cells[1].month_kind, CalendarMonth::Current);
        assert_eq!(calendar.cells[30].month_kind, CalendarMonth::Current);
        assert_eq!(calendar.cells[31].month_kind, CalendarMonth::Next);
    }
    #[test]
    fn shift_month_wraps_years_both_directions() {
        assert_eq!(shift_month(2026, 12, 1), (2027, 1));
        assert_eq!(shift_month(2026, 1, -1), (2025, 12));
        assert_eq!(shift_month(2026, 10, -12), (2025, 10));
        assert_eq!(shift_month(2026, 10, 0), (2026, 10));
    }
    #[test]
    fn october_2026_is_monday_first_with_leading_days() {
        let calendar = CalendarGrid::build_for_date(2026, 10, 2026, 10, 13).expect("valid month");
        assert_eq!(
            calendar.cells[0],
            CalendarCell {
                year: 2026,
                month: 9,
                day: 28,
                month_kind: CalendarMonth::Previous,
                today: false,
            }
        );
        assert_eq!(calendar.cells[3].day, 1);
        assert_eq!(calendar.cells[3].month_kind, CalendarMonth::Current);
        assert_eq!(calendar.cells[6].day, 4);
        // Oct 13 2026 is a Tuesday in the third week (index 15).
        assert!(calendar.cells[15].today);
        assert_eq!(calendar.cells[15].day, 13);
        assert_eq!(calendar.cells[34].year, 2026);
        assert_eq!(calendar.cells[34].month, 11);
        assert_eq!(calendar.cells[34].day, 1);
    }

    #[test]
    fn leap_february_2028_has_29_days() {
        let calendar = CalendarGrid::build_for_date(2028, 2, 2000, 1, 1).expect("valid month");
        assert_eq!(calendar.cells[1].day, 1);
        assert_eq!(calendar.cells[29].day, 29);
        assert_eq!(calendar.cells[29].month_kind, CalendarMonth::Current);
        assert_eq!(calendar.cells[30].month, 3);
        assert_eq!(calendar.cells[30].day, 1);
    }

    #[test]
    fn january_2026_rolls_back_into_december_2025() {
        let calendar = CalendarGrid::build_for_date(2026, 1, 2000, 1, 1).expect("valid month");
        assert_eq!(calendar.cells[0].year, 2025);
        assert_eq!(calendar.cells[0].month, 12);
        assert_eq!(calendar.cells[0].day, 29);
        assert_eq!(calendar.cells[2].day, 31);
        assert_eq!(calendar.cells[3].month_kind, CalendarMonth::Current);
    }
}
