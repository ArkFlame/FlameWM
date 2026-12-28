//! Which row to select after rows leave a list, so the cursor stays where the removal happened
//! (Dolphin and Nautilus behave this way after a trash or delete).
//!
//! Pure index arithmetic: the caller passes the row count before the removal and the removed
//! rows, then selects the returned row of the list that remains.

/// The row to select after `removed` rows leave a list of `len` rows: the first surviving row at
/// or after the first removed one, or the last row when the removed run ends the list.
///
/// Returns `None` when no listed row is removed, or when every row is removed.
#[must_use]
pub fn row_after_removal(len: usize, removed: &[usize]) -> Option<usize> {
    let mut gone: Vec<usize> = removed.iter().copied().filter(|&row| row < len).collect();
    gone.sort_unstable();
    gone.dedup();
    let first = *gone.first()?;
    let survivors = len - gone.len();
    if survivors == 0 {
        return None;
    }
    // Every removed row is at or after `first`, so the rows before it keep their index, and the
    // row now at index `first` is the nearest survivor after the removed run.
    Some(first.min(survivors - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_row_after_a_removed_row_takes_its_index() {
        assert_eq!(row_after_removal(5, &[2]), Some(2));
    }

    #[test]
    fn a_removed_last_row_selects_the_new_last_row() {
        assert_eq!(row_after_removal(5, &[4]), Some(3));
        assert_eq!(row_after_removal(5, &[3, 4]), Some(2));
    }

    #[test]
    fn the_nearest_survivor_after_gaps_is_selected() {
        // Rows 0, 2 and 4 survive; the cursor lands on the survivor that follows row 1.
        assert_eq!(row_after_removal(5, &[1, 3]), Some(1));
    }

    #[test]
    fn duplicates_and_out_of_range_rows_are_ignored() {
        assert_eq!(row_after_removal(5, &[2, 2]), Some(2));
        assert_eq!(row_after_removal(5, &[9]), None);
    }

    #[test]
    fn nothing_removed_or_everything_removed_selects_nothing() {
        assert_eq!(row_after_removal(5, &[]), None);
        assert_eq!(row_after_removal(5, &[0, 1, 2, 3, 4]), None);
        assert_eq!(row_after_removal(0, &[0]), None);
    }
}
