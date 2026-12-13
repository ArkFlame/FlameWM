//! Rubber-band row arithmetic for the explorer's marquee selection.
//!
//! The selection state lives in the `flamewm_explorer` library (`Tab::band_*`), while the marquee
//! owner is this directory, so `lib.rs` includes this file with
//! `#[path = "app/marquee.rs"] mod marquee;`. The binary's `app` module does not declare it.
//!
//! A band is an inclusive span of window rows. The span arithmetic here is plain index math: the
//! rows a moving band leaves and enters are the symmetric difference of two spans, which is at most
//! two contiguous ranges per side. Callers therefore visit each changed range once instead of
//! testing every row (or every listing entry) per pointer motion.

use std::path::PathBuf;

use crate::Tab;

/// Inclusive first..=last window-row span.
pub type RowSpan = (usize, usize);

/// Clamps a desired inclusive row span to a window of `window_len` rows.
///
/// The low edge picks the band start and the high edge is clamped to the last visible row;
/// `None` means the band covers no row. Keeping this in one place means the live update, the
/// release and the window length all agree on the same range.
#[must_use]
pub fn clamp_span(desired: Option<RowSpan>, window_len: usize) -> Option<RowSpan> {
    desired.and_then(|(a, b)| {
        let lo = a.min(b);
        (lo < window_len).then(|| (lo, a.max(b).min(window_len - 1)))
    })
}

/// Rows that leave and enter when a band moves from `previous` to `wanted`.
///
/// The symmetric difference of two spans is at most two contiguous ranges per side, so the
/// selection update touches each changed range once instead of testing every row of the band.
/// This diff is also the repaint contract for a live band step: rows outside `leave`/`enter`
/// keep their selection flag, so only these ranges may need a row repaint, while the band
/// outline itself is four edge strips repositioned over the old and new band edges.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SpanDiff {
    /// Ranges in `previous` that `wanted` no longer covers, low range first.
    pub leave: [Option<RowSpan>; 2],
    /// Ranges in `wanted` that `previous` did not cover, low range first.
    pub enter: [Option<RowSpan>; 2],
}

/// Removes `hole` from `span`, returning the remaining range(s) in ascending order.
fn subtract(span: RowSpan, hole: RowSpan) -> [Option<RowSpan>; 2] {
    if hole.1 < span.0 || hole.0 > span.1 {
        return [Some(span), None];
    }
    match (hole.0 > span.0, hole.1 < span.1) {
        (true, true) => [Some((span.0, hole.0 - 1)), Some((hole.1 + 1, span.1))],
        (true, false) => [Some((span.0, hole.0 - 1)), None],
        (false, true) => [Some((hole.1 + 1, span.1)), None],
        (false, false) => [None, None],
    }
}

/// The leave/enter ranges of one band move. An absent span is an empty set.
#[must_use]
pub fn span_diff(previous: Option<RowSpan>, wanted: Option<RowSpan>) -> SpanDiff {
    let (leave, enter) = match (previous, wanted) {
        (Some(previous), Some(wanted)) => (subtract(previous, wanted), subtract(wanted, previous)),
        (Some(previous), None) => ([Some(previous), None], [None, None]),
        (None, Some(wanted)) => ([None, None], [Some(wanted), None]),
        (None, None) => ([None, None], [None, None]),
    };
    SpanDiff { leave, enter }
}

/// Paths of the filtered rows in `span`, starting `start` rows into the window.
///
/// One window slice per range: with a query, `visible_slice` reads the cached match index and
/// skips to `start` once, instead of walking the listing for every row of the band.
#[must_use]
pub fn visible_paths(tab: &Tab, start: usize, span: RowSpan) -> Vec<PathBuf> {
    tab.visible_slice(start + span.0, span.1 - span.0 + 1)
        .into_iter()
        .map(|entry| entry.path.clone())
        .collect()
}
