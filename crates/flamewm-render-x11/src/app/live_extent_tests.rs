use super::xlib_util::live_extent_or_cached;

#[test]
fn live_size_wins_after_xrandr_shrink() {
    // Cached Xlib size still reports the pre-resize 1280x800; the server says 1024x768.
    assert_eq!(
        live_extent_or_cached(true, (1024, 768), (1280, 800)),
        (1024, 768)
    );
}

#[test]
fn cached_size_only_when_query_fails_or_is_empty() {
    assert_eq!(
        live_extent_or_cached(false, (1024, 768), (1280, 800)),
        (1280, 800)
    );
    assert_eq!(
        live_extent_or_cached(true, (0, 768), (1280, 800)),
        (1280, 800)
    );
    assert_eq!(live_extent_or_cached(false, (0, 0), (-1, 0)), (1, 1));
}
