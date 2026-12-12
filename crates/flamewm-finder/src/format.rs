//! Display strings for sizes, ages and paths. Pure functions of their inputs.

use std::fmt::Write as _;

/// Appends a binary-unit size such as `512 B`, `1.5 KB`, `230 MB` to `out`.
pub fn bytes_into(value: u64, out: &mut String) {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if value == 0 {
        out.push_str("0 B");
        return;
    }
    let mut scaled = value as f64;
    let mut unit = 0;
    while scaled >= 1024.0 && unit < UNITS.len() - 1 {
        scaled /= 1024.0;
        unit += 1;
    }
    if scaled >= 100.0 || unit == 0 {
        let _ = write!(out, "{:.0} {}", scaled, UNITS[unit]);
    } else {
        let _ = write!(out, "{:.1} {}", scaled, UNITS[unit]);
    }
}

/// Binary-unit size such as `512 B`, `1.5 KB`, `230 MB`.
#[must_use]
pub fn bytes(value: u64) -> String {
    let mut out = String::new();
    bytes_into(value, &mut out);
    out
}

/// Appends an age relative to `now` to `out`, in the same steps as the reference: `just now`,
/// `12m ago`, `3h ago`, `2d ago`, `5mo ago`, then the calendar date.
pub fn relative_time_into(modified: i64, now: i64, out: &mut String) {
    if modified <= 0 {
        return;
    }
    let diff = now.saturating_sub(modified).max(0);
    if diff < 60 {
        out.push_str("just now");
    } else if diff < 3_600 {
        let _ = write!(out, "{}m ago", diff / 60);
    } else if diff < 86_400 {
        let _ = write!(out, "{}h ago", diff / 3_600);
    } else if diff < 86_400 * 30 {
        let _ = write!(out, "{}d ago", diff / 86_400);
    } else if diff < 86_400 * 365 {
        let _ = write!(out, "{}mo ago", diff / (86_400 * 30));
    } else {
        let (year, month, day) = civil_date(modified / 86_400);
        let _ = write!(out, "{year:04}-{month:02}-{day:02}");
    }
}

/// Age relative to `now`, in the same steps as the reference: `just now`, `12m ago`, `3h ago`,
/// `2d ago`, `5mo ago`, then the calendar date.
#[must_use]
pub fn relative_time(modified: i64, now: i64) -> String {
    let mut out = String::new();
    relative_time_into(modified, now, &mut out);
    out
}

/// Calendar date for a count of days since 1970-01-01 (proleptic Gregorian).
#[must_use]
pub fn civil_date(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Byte length of the `home` prefix of `path` when `path` is `home` itself or inside it.
fn home_prefix_len(path: &str, home: &str) -> Option<usize> {
    let home = home.trim_end_matches('/');
    // Same rule as `path == home || path.starts_with(&format!("{home}/"))`, without building the
    // joined string for every painted row.
    (!home.is_empty()
        && path.starts_with(home)
        && (path.len() == home.len() || path.as_bytes()[home.len()] == b'/'))
        .then_some(home.len())
}

/// Appends the parent folder for display to `out`: the home folder collapses to `~`.
pub fn parent_for_display_into(path: &str, home: &str, out: &mut String) {
    let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
    if let Some(prefix) = home_prefix_len(parent, home) {
        out.push('~');
        out.push_str(&parent[prefix..]);
    } else if parent.is_empty() {
        out.push('/');
    } else {
        out.push_str(parent);
    }
}

/// Appends the whole path for display to `out`: the home folder collapses to `~`.
pub fn path_for_display_into(path: &str, home: &str, out: &mut String) {
    if let Some(prefix) = home_prefix_len(path, home) {
        out.push('~');
        out.push_str(&path[prefix..]);
    } else {
        out.push_str(path);
    }
}

/// Parent folder for display: the home folder collapses to `~`.
#[must_use]
pub fn parent_for_display(path: &str, home: &str) -> String {
    let mut out = String::new();
    parent_for_display_into(path, home, &mut out);
    out
}

/// Thousands-separated count such as `12,345`.
#[must_use]
pub fn count(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_use_binary_units_and_precision_rules() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(1536), "1.5 KB");
        assert_eq!(bytes(230 * 1024 * 1024), "230 MB");
    }

    #[test]
    fn relative_time_steps() {
        let now = 1_000_000_000;
        assert_eq!(relative_time(now - 5, now), "just now");
        assert_eq!(relative_time(now - 720, now), "12m ago");
        assert_eq!(relative_time(now - 3 * 3_600, now), "3h ago");
        assert_eq!(relative_time(now - 2 * 86_400, now), "2d ago");
        assert_eq!(relative_time(0, now), "");
    }

    #[test]
    fn civil_date_matches_known_days() {
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(19_723), (2024, 1, 1));
        assert_eq!(civil_date(11_016), (2000, 2, 29));
    }

    #[test]
    fn parent_collapses_home() {
        assert_eq!(
            parent_for_display("/home/u/Work/a.txt", "/home/u"),
            "~/Work"
        );
        assert_eq!(parent_for_display("/home/u/a.txt", "/home/u"), "~");
        assert_eq!(parent_for_display("/srv/a.txt", "/home/u"), "/srv");
        assert_eq!(parent_for_display("/home/ux/a.txt", "/home/u"), "/home/ux");
    }

    #[test]
    fn counts_group_thousands() {
        assert_eq!(count(7), "7");
        assert_eq!(count(12_345), "12,345");
        assert_eq!(count(1_000_000), "1,000,000");
    }

    #[test]
    fn into_buffers_match_the_display_strings() {
        let mut size = String::new();
        for (value, expected) in [
            (0, "0 B"),
            (512, "512 B"),
            (1536, "1.5 KB"),
            (230 * 1024 * 1024, "230 MB"),
        ] {
            size.clear();
            bytes_into(value, &mut size);
            assert_eq!(size, expected);
        }
        let now = 1_000_000_000;
        let mut age = String::new();
        for (offset, expected) in [
            (5, "just now"),
            (720, "12m ago"),
            (3 * 3_600, "3h ago"),
            (2 * 86_400, "2d ago"),
        ] {
            age.clear();
            relative_time_into(now - offset, now, &mut age);
            assert_eq!(age, expected);
        }
        age.clear();
        relative_time_into(0, now, &mut age);
        assert_eq!(age, relative_time(0, now));
        let mut parent = String::new();
        for (path, expected) in [
            ("/home/u/Work/a.txt", "~/Work"),
            ("/home/u/a.txt", "~"),
            ("/srv/a.txt", "/srv"),
            ("/home/ux/a.txt", "/home/ux"),
        ] {
            parent.clear();
            parent_for_display_into(path, "/home/u", &mut parent);
            assert_eq!(parent, expected);
        }
    }

    #[test]
    fn into_buffers_keep_capacity_across_repeated_rows() {
        let mut size = String::with_capacity(24);
        let mut age = String::with_capacity(24);
        let mut parent = String::with_capacity(48);
        let mut caps = (size.capacity(), age.capacity(), parent.capacity());
        for row in 0..8 {
            size.clear();
            bytes_into(1536 + row, &mut size);
            age.clear();
            relative_time_into(1_000_000_000 - 720, 1_000_000_000, &mut age);
            parent.clear();
            parent_for_display_into("/home/u/Work/a.txt", "/home/u", &mut parent);
            if row == 0 {
                caps = (size.capacity(), age.capacity(), parent.capacity());
            }
            assert_eq!((size.capacity(), age.capacity(), parent.capacity()), caps);
        }
        assert_eq!(size, "1.5 KB");
        assert_eq!(age, "12m ago");
        assert_eq!(parent, "~/Work");
    }
}
