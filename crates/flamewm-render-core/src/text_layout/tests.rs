use super::*;
use crate::model::TextOverflow;

fn widths(layout: &TextLayout) -> Vec<f32> {
    layout.lines.iter().map(|line| line.width).collect()
}

fn texts(layout: &TextLayout) -> Vec<&str> {
    layout.lines.iter().map(|l| &*l.text).collect()
}

#[test]
fn non_finite_font_size_does_not_make_lines_infinitely_tall() {
    for size in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
        let layout = layout_styled_in(
            None,
            "aa bb",
            size,
            400,
            100.0,
            TextWrap::Wrap,
            false,
            TextOverflow::Clip,
        );
        assert!(
            layout.height.is_finite(),
            "size {size}: height {}",
            layout.height
        );
    }
}

#[test]
fn word_wrap_prefers_boundaries() {
    let layout = layout_text("aa bb cc", 10.0, 5.0 * 10.0 * 0.58, TextWrap::Wrap, false);
    assert_eq!(texts(&layout), vec!["aa bb", "cc"]);
    assert!((layout.line_height - 13.0).abs() < 0.01);
    assert!((layout.height - 26.0).abs() < 0.01);
    assert!(
        widths(&layout)
            .iter()
            .all(|&w| w <= 5.0 * 10.0 * 0.58 + 0.01)
    );
}

#[test]
fn char_split_tail_keeps_following_word_on_its_line() {
    // One px per char at 7px: "abcdefghi" splits into "abcdefg" and "hi". "jk" still fits
    // beside "hi" (5px of 7px), so it must join that line instead of starting a third one.
    let fake = |text: &str, _: Option<&str>, _: f32, _: u16| text.chars().count() as f32;
    let layout = with_measure(&fake, || {
        layout_text("abcdefghi jk", 10.0, 7.0, TextWrap::Wrap, false)
    });
    assert_eq!(texts(&layout), vec!["abcdefg", "hi jk"]);
    assert!(widths(&layout).iter().all(|&w| fits(w, 7.0)));
}

#[test]
fn right_to_left_text_wraps_by_its_drawn_width() {
    // Logical boundaries of right-to-left text run backwards: a difference of two of them is
    // negative, so the text would never wrap. The chunk width is the spread of its boundaries.
    let Some(avail) = glyphs::advance_width("אבג", 16.0) else {
        return;
    };
    let layout = layout_text("אבגדהוזחט", 16.0, avail, TextWrap::Wrap, false);
    assert!(layout.lines.len() > 1, "{:?}", texts(&layout));
    assert!(widths(&layout).iter().all(|&w| fits(w, avail)));
}

#[test]
fn overlong_token_char_splits() {
    let layout = layout_text("abcdefgh", 10.0, 3.0 * 10.0 * 0.58, TextWrap::Wrap, false);
    assert!(layout.lines.len() > 1);
    assert_eq!(layout.lines.iter().map(|l| l.text.len()).sum::<usize>(), 8);
    assert!(
        widths(&layout)
            .iter()
            .all(|&w| w <= 3.0 * 10.0 * 0.58 + 0.01)
    );
}

#[test]
fn narrow_wrap_keeps_combining_marks_with_their_base() {
    let measure = |text: &str, _: Option<&str>, _: f32, _: u16| text.chars().count() as f32;
    let layout = with_measure(&measure, || {
        layout_text("שָׁב", 10.0, 1.0, TextWrap::Wrap, true)
    });
    assert_eq!(texts(&layout), vec!["שָׁ", "ב"]);
}

#[test]
fn ellipsis_does_not_cut_a_combining_sequence() {
    let measure = |text: &str, _: Option<&str>, _: f32, _: u16| text.chars().count() as f32;
    let layout = with_measure(&measure, || {
        layout_styled(
            "e\u{0301}xyz",
            10.0,
            REGULAR_WEIGHT,
            3.0,
            TextWrap::NoWrap,
            false,
            TextOverflow::Ellipsis,
        )
    });
    assert_eq!(texts(&layout), vec!["e\u{0301}…"]);
}

#[test]
fn newlines_preserved_and_whitespace_collapsed() {
    let layout = layout_text("a   b\n\nc\td", 10.0, 1000.0, TextWrap::Wrap, false);
    assert_eq!(texts(&layout), vec!["a b", "", "c d"]);
}

#[test]
fn narrow_width_degrades_to_char_lines() {
    let layout = layout_text("ab cd", 10.0, 0.0, TextWrap::Wrap, false);
    assert!(layout.lines.len() >= 4);
    assert!(widths(&layout).iter().all(|&w| w <= 10.0 * 0.58 + 0.01));
}

#[test]
fn degenerate_single_char_wider_than_avail_is_allowed() {
    let layout = layout_text("a", 10.0, 1.0, TextWrap::Wrap, false);
    assert_eq!(layout.lines.len(), 1);
    assert_eq!(&*layout.lines[0].text, "a");
}

#[test]
fn nowrap_keeps_single_line_per_paragraph() {
    let layout = layout_text("a b c\nd e", 10.0, 1.0, TextWrap::NoWrap, false);
    assert_eq!(texts(&layout), vec!["a b c", "d e"]);
}

#[test]
fn nowrap_zero_width_measures_one_line_not_one_per_char() {
    let layout = layout_styled(
        "Renamed",
        12.0,
        400,
        0.0,
        TextWrap::NoWrap,
        false,
        TextOverflow::Clip,
    );
    assert_eq!(layout.lines.len(), 1);
    assert_eq!(layout.height, layout.line_height);
}

#[test]
fn bold_layout_passes_its_weight_to_the_measure() {
    let seen = std::cell::RefCell::new(Vec::new());
    let fake = |_: &str, _: Option<&str>, size: f32, weight: u16| {
        seen.borrow_mut().push(weight);
        size
    };
    let bold = with_measure(&fake, || {
        layout_text_weighted("Save", 13.0, 700, 1000.0, TextWrap::NoWrap, false).lines[0].width
    });
    assert!((bold - 13.0).abs() < 1e-4);
    assert!(
        seen.borrow().iter().all(|&weight| weight == 700),
        "{:?}",
        seen.borrow()
    );
}

#[test]
fn scoped_layout_leaves_the_unscoped_counter_unchanged() {
    let before = unscoped_measure_count();
    let fake = |text: &str, _: Option<&str>, size: f32, _: u16| text.len() as f32 * size;
    with_measure(&fake, || {
        let _ = layout_text("scoped text", 13.0, 1000.0, TextWrap::NoWrap, false);
    });
    assert_eq!(
        unscoped_measure_count(),
        before,
        "scoped layout must not count as unscoped"
    );
    if glyphs::advance_width("x", 13.0).is_some() {
        let _ = layout_text("unscoped text", 13.0, 1000.0, TextWrap::NoWrap, false);
        assert!(
            unscoped_measure_count() > before,
            "unscoped layout must be counted"
        );
    }
}

#[test]
fn layout_width_comes_from_the_installed_measure_and_is_restored_after() {
    let fake = |text: &str, _: Option<&str>, size: f32, weight: u16| {
        assert_eq!(weight, 400);
        text.chars().count() as f32 * size * 0.5
    };
    let inside = with_measure(&fake, || {
        layout_text("abcd", 13.0, 1000.0, TextWrap::NoWrap, false).lines[0].width
    });
    assert!((inside - 26.0).abs() < 1e-4, "hook width used: {inside}");
    // Restored: the same text measures with the render-core model again.
    let outside = layout_text("abcd", 13.0, 1000.0, TextWrap::NoWrap, false).lines[0].width;
    assert!((outside - 26.0).abs() > 1e-4 || glyphs::advance_width("abcd", 13.0).is_none());
}

#[test]
fn laid_out_width_equals_caret_end_for_a_long_mixed_string() {
    // Caret bars (`.caret` spans, Finder query, assistant input) are flex siblings placed at the
    // laid-out width of the text before them. That width must equal the shared caret model's end.
    let text = "Wi AVAST, Tofu: ilm 日本 Wa ff W./ VAT To ilm AVocado Search everything";
    assert!(text.chars().count() >= 40);
    for size in [13.0f32, 15.0] {
        let layout = layout_text(text, size, 10_000.0, TextWrap::NoWrap, false);
        let carets = glyphs::caret_positions(text, size);
        let Some(carets) = carets else {
            return; // no font installed on this machine
        };
        let end = *carets.last().expect("end");
        assert!(
            (layout.lines[0].width - end).abs() < 0.5,
            "{size}px: layout width {} vs caret end {end}",
            layout.lines[0].width
        );
    }
}

#[test]
fn readme_txt_width_tracks_installed_plex_measurement() {
    // Measured: IBM Plex Sans Regular "readme.txt" at 13px = 63.6px (PIL).
    // Desktop label line box is 76px wide; estimate must fit with 4px slack.
    let layout = layout_text("readme.txt", 13.0, 76.0, TextWrap::NoWrap, false);
    let width = layout.lines[0].width;
    let measured = 63.6f32;
    let expected = 10.0 * 13.0 * 0.49;
    assert!((expected - measured).abs() <= 2.0);
    assert!(
        (width - measured).abs() <= 2.0,
        "estimated width {width} not within 2px of measured {measured}"
    );
    assert!(
        width <= 76.0 - 4.0,
        "estimated width {width} exceeds label box minus 4px"
    );
}

#[test]
fn wrapped_line_width_is_one_measure_of_the_whole_line() {
    // Xft reports whole-string advances rounded to whole px per call. Summing per-word
    // measures rounds every word and space separately, so a long line drifts from the width
    // its paint (and the caret placed after it) uses.
    let fake = |text: &str, _: Option<&str>, _: f32, _: u16| {
        let advance: f32 = text.chars().map(|c| if c == ' ' { 3.4 } else { 5.2 }).sum();
        advance.round()
    };
    let text = (0..30).map(|_| "abcd").collect::<Vec<_>>().join(" ");
    let layout = with_measure(&fake, || {
        layout_text(&text, 13.0, 10_000.0, TextWrap::Wrap, false)
    });
    assert_eq!(layout.lines.len(), 1);
    let line = &layout.lines[0];
    assert_eq!(&*line.text, text.as_str());
    assert!(
        (line.width - fake(&line.text, None, 13.0, 400)).abs() < 0.5,
        "line width {} vs whole-line measure {}",
        line.width,
        fake(&line.text, None, 13.0, 400)
    );
}

#[test]
fn break_anywhere_fills_chars() {
    let layout = layout_text("aa bb", 10.0, 3.0 * 10.0 * 0.58, TextWrap::Wrap, true);
    let joined: String = layout.lines.iter().map(|l| &*l.text).collect();
    assert_eq!(joined, "aa bb");
    assert!(layout.lines.len() > 1);
}

#[test]
fn break_anywhere_fits_candidates_with_the_installed_measure() {
    // Xft reports whole-string advances rounded to whole px, while the render-core caret
    // model is fractional. A shrink-wrapped box re-lays the text at exactly its measured
    // width, so deciding the split from the caret model can drop the last glyph even
    // though the measured line fits.
    let fake = |text: &str, _: Option<&str>, _: f32, _: u16| text.chars().count() as f32 * 5.0;
    let laid = with_measure(&fake, || {
        layout_text("Hola", 14.0, 20.0, TextWrap::Wrap, true)
    });
    assert_eq!(texts(&laid), vec!["Hola"]);
}

#[test]
fn ellipsis_truncates_overlong_nowrap_run_within_box() {
    let text = "flamemc_vs_paper_160 2026-11-05 18-23-36.";
    let avail = 90.0;
    let laid = layout_styled(
        text,
        13.0,
        REGULAR_WEIGHT,
        avail,
        TextWrap::NoWrap,
        false,
        TextOverflow::Ellipsis,
    );
    assert_eq!(laid.lines.len(), 1);
    let line = &laid.lines[0];
    assert!(line.text.ends_with(ELLIPSIS), "{:?}", line.text);
    assert!(line.text.chars().count() < text.chars().count());
    let kept = line.text.trim_end_matches(ELLIPSIS);
    assert!(
        text.starts_with(kept),
        "kept prefix must be a prefix: {kept:?}"
    );
    assert!(
        line.width <= avail,
        "width {} exceeds box {avail}",
        line.width
    );
    assert_eq!(
        line.width,
        text_width(&line.text, None, 13.0, REGULAR_WEIGHT)
    );
}

#[test]
fn ellipsis_leaves_fitting_and_clip_text_unchanged() {
    let fitting = layout_styled(
        "readme",
        13.0,
        REGULAR_WEIGHT,
        1000.0,
        TextWrap::NoWrap,
        false,
        TextOverflow::Ellipsis,
    );
    assert_eq!(&*fitting.lines[0].text, "readme");
    let clipped = layout_styled(
        "flamemc_vs_paper_160",
        13.0,
        REGULAR_WEIGHT,
        40.0,
        TextWrap::NoWrap,
        false,
        TextOverflow::Clip,
    );
    assert_eq!(&*clipped.lines[0].text, "flamemc_vs_paper_160");
}

#[test]
fn ellipsis_cuts_on_char_boundaries_for_multibyte_text() {
    let text = "日本語テキストのとても長い行";
    let avail = 60.0;
    let laid = layout_styled(
        text,
        13.0,
        REGULAR_WEIGHT,
        avail,
        TextWrap::NoWrap,
        false,
        TextOverflow::Ellipsis,
    );
    let line = &laid.lines[0];
    assert!(line.text.is_empty() || line.text.ends_with(ELLIPSIS));
    assert!(line.width <= avail);
}

#[test]
fn text_that_exactly_fills_its_box_stays_on_one_line() {
    // A shrink-wrapped box is measured at W and re-laid at W (after padding round-trips).
    // Every string must stay on one line at its own measured width, at any sub-pixel width.
    let texts = [
        "hello",
        "Hi!",
        "wwwww",
        "iiii",
        "a",
        "ok",
        "WWW",
        "mmmm.iii",
        "readme.txt",
        "fine, thanks",
        "Wiring_Diagram.pdf",
        "ç ü ö",
    ];
    for font_size in [12.0_f32, 13.0, 14.0, 15.0, 16.5] {
        for text in texts {
            let width = layout_styled(
                text,
                font_size,
                REGULAR_WEIGHT,
                10_000.0,
                TextWrap::NoWrap,
                false,
                TextOverflow::Clip,
            )
            .lines[0]
                .width;
            for avail in [width, width - 0.001, (width + 26.0) - 26.0] {
                for break_anywhere in [false, true] {
                    let laid = layout_text(text, font_size, avail, TextWrap::Wrap, break_anywhere);
                    assert_eq!(
                        laid.lines.len(),
                        1,
                        "{text:?} at {font_size}px avail {avail} split into {:?}",
                        laid.lines.iter().map(|l| &*l.text).collect::<Vec<_>>()
                    );
                }
            }
        }
    }
}

#[test]
fn fit_slack_is_sub_pixel_only() {
    assert!(fits(10.0, 10.0));
    assert!(fits(10.0 + FIT_EPSILON_PX / 2.0, 10.0));
    assert!(!fits(10.0 + 0.5, 10.0));
}

/// Work counter: unchanged text must be shaped once, not once per paint.
#[test]
fn repeated_identical_layout_hits_cache_after_one_pass() {
    clear_layout_cache();
    let before = layout_pass_count();
    for _ in 0..60 {
        let laid = layout_styled(
            "Recycle Bin",
            13.0,
            REGULAR_WEIGHT,
            120.0,
            TextWrap::Wrap,
            false,
            TextOverflow::Clip,
        );
        assert_eq!(laid.lines.len(), 1);
    }
    assert_eq!(layout_pass_count() - before, 1);
}

fn epoch_probe_layout(epoch: u64, measure: MeasureFn<'_>) -> u64 {
    let before = layout_pass_count();
    with_measure_epoch(epoch, measure, || {
        for _ in 0..30 {
            let laid = layout_styled(
                "Epoch probe",
                13.0,
                REGULAR_WEIGHT,
                200.0,
                TextWrap::Wrap,
                false,
                TextOverflow::Clip,
            );
            assert_eq!(laid.lines.len(), 1);
        }
    });
    layout_pass_count() - before
}

/// A backend's stable epoch lets layouts cached on one install hit on the next install.
#[test]
fn same_measure_epoch_hits_across_installs() {
    clear_layout_cache();
    let fake = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
        text.chars().count() as f32 * size * 0.5
    };
    assert_eq!(epoch_probe_layout(7, &fake), 1);
    assert_eq!(epoch_probe_layout(7, &fake), 0);
}

/// A new epoch (fonts, family, DPI or scale changed) must never reuse older widths.
#[test]
fn different_measure_epoch_misses() {
    clear_layout_cache();
    let fake = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
        text.chars().count() as f32 * size * 0.5
    };
    assert_eq!(epoch_probe_layout(7, &fake), 1);
    assert_eq!(epoch_probe_layout(8, &fake), 1);
    assert_eq!(epoch_probe_layout(7, &fake), 0);
}

/// Epoch keys and install-token keys never alias, even for equal numbers.
#[test]
fn epoch_and_install_token_keys_do_not_alias() {
    clear_layout_cache();
    let fake = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
        text.chars().count() as f32 * size * 0.5
    };
    assert_eq!(epoch_probe_layout(1, &fake), 1);
    let before = layout_pass_count();
    with_measure(&fake, || {
        let _ = layout_styled(
            "Epoch probe",
            13.0,
            REGULAR_WEIGHT,
            200.0,
            TextWrap::Wrap,
            false,
            TextOverflow::Clip,
        );
    });
    assert_eq!(layout_pass_count() - before, 1);
}

#[test]
fn changed_width_or_text_is_a_new_pass() {
    clear_layout_cache();
    let before = layout_pass_count();
    let a = layout_styled(
        "same",
        13.0,
        400,
        100.0,
        TextWrap::Wrap,
        false,
        TextOverflow::Clip,
    );
    let b = layout_styled(
        "same",
        13.0,
        400,
        50.0,
        TextWrap::Wrap,
        false,
        TextOverflow::Clip,
    );
    let c = layout_styled(
        "other",
        13.0,
        400,
        100.0,
        TextWrap::Wrap,
        false,
        TextOverflow::Clip,
    );
    let _ = (a, b, c);
    assert_eq!(layout_pass_count() - before, 3);
}

#[test]
fn cache_is_bounded_and_evicts_least_recently_used() {
    clear_layout_cache();
    let hot = "hot";
    let _ = layout_text(hot, 13.0, 1000.0, TextWrap::NoWrap, false);
    for i in 0..(LAYOUT_CACHE_CAPACITY * 2) {
        let _ = layout_text(&format!("cold {i}"), 13.0, 1000.0, TextWrap::NoWrap, false);
        // Keep `hot` recent so it survives eviction.
        let _ = layout_text(hot, 13.0, 1000.0, TextWrap::NoWrap, false);
    }
    let len = LAYOUT_CACHE.with(|cache| cache.borrow().len);
    assert!(len <= LAYOUT_CACHE_CAPACITY);
    let before = layout_pass_count();
    let _ = layout_text(hot, 13.0, 1000.0, TextWrap::NoWrap, false);
    assert_eq!(layout_pass_count() - before, 0);
}

/// Entries actually stored across all buckets; must always equal the cached `len`.
fn stored_entries(cache: &LayoutCache) -> usize {
    cache.entries.values().map(Vec::len).sum()
}

/// Repeated hits on one layout keep a single stored entry: a hit restamps, it never inserts.
#[test]
fn hits_do_not_grow_the_cache() {
    clear_layout_cache();
    for _ in 0..(LAYOUT_CACHE_CAPACITY * 4) {
        let _ = layout_text("hot", 13.0, 1000.0, TextWrap::NoWrap, false);
    }
    let (len, stored) = LAYOUT_CACHE.with(|cache| {
        let cache = cache.borrow();
        (cache.len, stored_entries(&cache))
    });
    assert_eq!(len, 1);
    assert_eq!(stored, len);
}

/// After a stream of distinct inserts the cache stays within its capacity, and the stored
/// entries agree with the counter, so every batch eviction keeps the counters exact.
#[test]
fn stored_entries_match_len_after_inserts() {
    clear_layout_cache();
    for i in 0..(LAYOUT_CACHE_CAPACITY * 4) {
        let _ = layout_text(&format!("fill {i}"), 13.0, 1000.0, TextWrap::NoWrap, false);
    }
    let (len, stored, bytes, real_bytes) = LAYOUT_CACHE.with(|cache| {
        let cache = cache.borrow();
        let real: usize = cache
            .entries
            .values()
            .flatten()
            .map(|entry| layout_cost(&entry.key, &entry.layout))
            .sum();
        (cache.len, stored_entries(&cache), cache.bytes, real)
    });
    assert!(len <= LAYOUT_CACHE_CAPACITY);
    // A batch eviction drops a quarter, so the cache refills from three quarters.
    assert!(len > LAYOUT_CACHE_CAPACITY * 3 / 4, "len {len}");
    assert_eq!(stored, len);
    assert_eq!(bytes, real_bytes);
}

/// Blank-line text has a small key but one `TextLine` per line. About 200 of these (~17 MB of
/// charge) must push the cache past its budget, so eviction runs: the charge stays within the
/// budget and equals the sum over the stored entries.
#[test]
fn line_heavy_layouts_stay_within_byte_budget() {
    clear_layout_cache();
    for i in 0..200 {
        let text = "\n".repeat(2048 + i);
        let _ = layout_text(&text, 13.0, 1000.0, TextWrap::NoWrap, false);
    }
    let (bytes, real_bytes) = LAYOUT_CACHE.with(|cache| {
        let cache = cache.borrow();
        let real: usize = cache
            .entries
            .values()
            .flatten()
            .map(|entry| layout_cost(&entry.key, &entry.layout))
            .sum();
        (cache.bytes, real)
    });
    assert!(bytes <= LAYOUT_CACHE_BYTES, "bytes {bytes}");
    assert_eq!(bytes, real_bytes);
}

/// 300 distinct text nodes painted ten times each lay out once per node: the cache holds the
/// whole frame, so no node evicts another.
#[test]
fn frame_of_300_text_nodes_lays_out_once_each() {
    clear_layout_cache();
    let before = layout_pass_count();
    for _ in 0..10 {
        for index in 0..300 {
            let _ = layout_text(
                &format!("row {index}"),
                13.0,
                1000.0,
                TextWrap::NoWrap,
                false,
            );
        }
    }
    assert_eq!(layout_pass_count() - before, 300);
}

/// Text above the old 16 KiB guard is cached: five repaints of a 64 KiB node lay out once.
#[test]
fn large_text_node_is_cached() {
    clear_layout_cache();
    let text = "lorem ipsum ".repeat(64 * 1024 / 12);
    let before = layout_pass_count();
    for _ in 0..5 {
        let _ = layout_text(&text, 13.0, 1000.0, TextWrap::NoWrap, false);
    }
    assert_eq!(layout_pass_count() - before, 1);
}

/// Two keys in one bucket: the lookup verifies the full key, so a hash collision returns the
/// layout stored for the same key and never another key's layout.
#[test]
fn same_hash_different_key_is_a_miss() {
    let key = |text: &str| LayoutKey {
        family: None,
        text: text.to_owned(),
        size_bits: 13f32.to_bits(),
        weight: REGULAR_WEIGHT,
        avail_bits: 1000f32.to_bits(),
        wrap: TextWrap::NoWrap,
        break_anywhere: false,
        overflow: TextOverflow::Clip,
        measure: MeasureSource::Fontdue,
    };
    let layout = |width: f32| {
        Rc::new(TextLayout {
            lines: Vec::new(),
            width,
            height: 0.0,
            line_height: 0.0,
        })
    };
    let mut cache = LayoutCache::default();
    let stored = key("alpha");
    let probe = key("beta");
    let hash = 42;
    cache.insert(stored.clone(), hash, layout(1.0), 1);
    let probe_ref = LayoutKeyRef {
        family: probe.family.as_deref(),
        text: &probe.text,
        size_bits: probe.size_bits,
        weight: probe.weight,
        avail_bits: probe.avail_bits,
        wrap: probe.wrap,
        break_anywhere: probe.break_anywhere,
        overflow: probe.overflow,
        measure: probe.measure,
    };
    assert!(cache.get(&probe_ref, hash, 2).is_none());
    let stored_ref = LayoutKeyRef {
        family: stored.family.as_deref(),
        text: &stored.text,
        size_bits: stored.size_bits,
        weight: stored.weight,
        avail_bits: stored.avail_bits,
        wrap: stored.wrap,
        break_anywhere: stored.break_anywhere,
        overflow: stored.overflow,
        measure: stored.measure,
    };
    assert_eq!(cache.get(&stored_ref, hash, 3).map(|l| l.width), Some(1.0));
}

/// A hit moves an entry to the most recently used end, so the next eviction takes its
/// neighbour instead: the order must describe LRU, not insertion order.
#[test]
fn eviction_keeps_a_recently_hit_entry() {
    clear_layout_cache();
    let key = |index: usize| format!("lru {index}");
    for index in 0..LAYOUT_CACHE_CAPACITY {
        let _ = layout_text(&key(index), 13.0, 1000.0, TextWrap::NoWrap, false);
    }
    // Touch the oldest entry, then overflow by one.
    let _ = layout_text(&key(0), 13.0, 1000.0, TextWrap::NoWrap, false);
    let _ = layout_text(
        &key(LAYOUT_CACHE_CAPACITY),
        13.0,
        1000.0,
        TextWrap::NoWrap,
        false,
    );
    let len = LAYOUT_CACHE.with(|cache| cache.borrow().len);
    assert!(len <= LAYOUT_CACHE_CAPACITY, "cache over capacity: {len}");
    let before = layout_pass_count();
    let _ = layout_text(&key(0), 13.0, 1000.0, TextWrap::NoWrap, false);
    assert_eq!(
        layout_pass_count() - before,
        0,
        "recently hit entry evicted"
    );
    let _ = layout_text(&key(1), 13.0, 1000.0, TextWrap::NoWrap, false);
    assert_eq!(layout_pass_count() - before, 1, "oldest entry survived");
}

#[test]
fn oversized_layout_is_not_retained() {
    clear_layout_cache();
    let text = "a".repeat(LAYOUT_CACHE_TEXT_CAP + 1);
    let measure = |text: &str, _: Option<&str>, _: f32, _: u16| text.len() as f32;
    with_measure(&measure, || {
        let first = layout_text(&text, 13.0, 1000.0, TextWrap::NoWrap, false);
        let second = layout_text(&text, 13.0, 1000.0, TextWrap::NoWrap, false);
        assert_eq!(first, second);
        assert!(!Rc::ptr_eq(&first, &second));
    });
    assert_eq!(LAYOUT_CACHE.with(|cache| cache.borrow().len), 0);
}

/// Regression: a layout cached under one scoped measure must never answer for another, even
/// when both see identical text, size, width and wrap.
#[test]
fn scoped_measures_never_share_cached_layouts() {
    clear_layout_cache();
    let narrow = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
        text.chars().count() as f32 * size * 0.5
    };
    let wide = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
        text.chars().count() as f32 * size * 2.0
    };
    let width_under = |measure: MeasureFn<'_>| {
        with_measure(measure, || {
            layout_text("fonts differ", 13.0, 10_000.0, TextWrap::NoWrap, false).lines[0].width
        })
    };
    let a = width_under(&narrow);
    let b = width_under(&wide);
    assert!(
        b > a * 3.9,
        "narrow {a} wide {b}: wide measure answered from narrow cache"
    );
}

/// A nested install gets its own generation and the outer one is restored on exit, so the
/// outer scope keeps its cache hits and never sees the inner measure's results.
#[test]
fn nested_measure_restores_outer_generation() {
    clear_layout_cache();
    let outer = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
        text.chars().count() as f32 * size * 0.5
    };
    let inner = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
        text.chars().count() as f32 * size * 2.0
    };
    with_measure(&outer, || {
        let before = layout_pass_count();
        let first = layout_text("nested", 13.0, 10_000.0, TextWrap::NoWrap, false);
        let inner_width = with_measure(&inner, || {
            layout_text("nested", 13.0, 10_000.0, TextWrap::NoWrap, false).lines[0].width
        });
        let again = layout_text("nested", 13.0, 10_000.0, TextWrap::NoWrap, false);
        assert_eq!(again.lines[0].width, first.lines[0].width);
        assert!(inner_width > first.lines[0].width * 3.9);
        assert_eq!(layout_pass_count() - before, 2);
    });
}

/// A cache hit returns the very same shared layout; a miss builds a different one.
#[test]
fn layout_cache_hit_shares_the_layout_and_miss_does_not() {
    clear_layout_cache();
    let first = layout_styled(
        "shared",
        13.0,
        REGULAR_WEIGHT,
        100.0,
        TextWrap::Wrap,
        false,
        TextOverflow::Clip,
    );
    let hit = layout_styled(
        "shared",
        13.0,
        REGULAR_WEIGHT,
        100.0,
        TextWrap::Wrap,
        false,
        TextOverflow::Clip,
    );
    assert!(Rc::ptr_eq(&first, &hit));
    let miss = layout_styled(
        "other",
        13.0,
        REGULAR_WEIGHT,
        100.0,
        TextWrap::Wrap,
        false,
        TextOverflow::Clip,
    );
    assert!(!Rc::ptr_eq(&first, &miss));
}

/// Borrowed lookup compares every key field: identical text and parameters match, a prefix or
/// any changed parameter does not.
#[test]
fn borrowed_key_matches_only_the_identical_stored_key() {
    let stored = LayoutKey {
        family: None,
        text: "hello".to_owned(),
        size_bits: 13.0f32.to_bits(),
        weight: REGULAR_WEIGHT,
        avail_bits: 100.0f32.to_bits(),
        wrap: TextWrap::Wrap,
        break_anywhere: false,
        overflow: TextOverflow::Clip,
        measure: MeasureSource::Fontdue,
    };
    let borrowed = LayoutKeyRef {
        family: None,
        text: "hello",
        size_bits: stored.size_bits,
        weight: stored.weight,
        avail_bits: stored.avail_bits,
        wrap: stored.wrap,
        break_anywhere: stored.break_anywhere,
        overflow: stored.overflow,
        measure: stored.measure,
    };
    assert!(borrowed.matches(&stored));
    assert_eq!(
        hash_key(&borrowed),
        hash_key(&LayoutKeyRef {
            text: "hello",
            ..borrowed
        })
    );
    for changed in [
        LayoutKeyRef {
            text: "hell",
            ..borrowed
        },
        LayoutKeyRef {
            text: "hello!",
            ..borrowed
        },
        LayoutKeyRef {
            weight: 700,
            ..borrowed
        },
        LayoutKeyRef {
            avail_bits: 101.0f32.to_bits(),
            ..borrowed
        },
        LayoutKeyRef {
            family: Some("Other Face"),
            ..borrowed
        },
    ] {
        assert!(!changed.matches(&stored), "{changed:?} matched {stored:?}");
    }
}

/// A node-chosen family wraps with its own advances, not the document family's, and the two
/// layouts never share a cache entry: the same text and width split differently per face.
#[test]
fn family_layout_wraps_with_the_advances_of_its_own_face() {
    let faces = |text: &str, family: Option<&str>, size: f32, _: u16| {
        let per_char = if family == Some("Wide Face") {
            1.0
        } else {
            0.5
        };
        text.chars().count() as f32 * size * per_char
    };
    with_measure(&faces, || {
        let document = layout_styled_in(
            None,
            "aaaa bbbb cccc",
            10.0,
            REGULAR_WEIGHT,
            60.0,
            TextWrap::Wrap,
            false,
            TextOverflow::Clip,
        );
        let wide = layout_styled_in(
            Some("Wide Face"),
            "aaaa bbbb cccc",
            10.0,
            REGULAR_WEIGHT,
            60.0,
            TextWrap::Wrap,
            false,
            TextOverflow::Clip,
        );
        assert_eq!(texts(&document), ["aaaa bbbb", "cccc"]);
        assert_eq!(texts(&wide), ["aaaa", "bbbb", "cccc"]);
    });
}

/// The greedy fill as it was before [`WrapStream`], run over the whole text in one pass. Every
/// streamed split must reproduce it.
fn reference_wrap(text: &str, font_size: f32, avail_width: f32) -> Vec<TextLine> {
    let weight = REGULAR_WEIGHT;
    let avail_ok = avail_width.is_finite() && avail_width > 0.0;
    let flush = |current: &mut String, current_w: &mut f32, lines: &mut Vec<TextLine>| {
        if !current.is_empty() {
            lines.push(TextLine {
                width: *current_w,
                text: Arc::from(current.as_str()),
            });
            current.clear();
        }
        *current_w = 0.0;
    };
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let collapsed = collapse_whitespace(paragraph);
        if collapsed.is_empty() {
            lines.push(TextLine::default());
            continue;
        }
        let mut current = String::new();
        let mut current_w = 0.0f32;
        for word in collapsed.split(' ') {
            let word_w = text_width(word, None, font_size, weight);
            if !avail_ok || !fits(word_w, avail_width) {
                flush(&mut current, &mut current_w, &mut lines);
                let tail = push_chunks(&mut lines, word, None, font_size, avail_width, weight);
                if !tail.is_empty() {
                    current.push_str(tail);
                    current_w = text_width(tail, None, font_size, weight);
                }
                continue;
            }
            if current.is_empty() {
                current.push_str(word);
                current_w = word_w;
                continue;
            }
            let kept = current.len();
            current.push(' ');
            current.push_str(word);
            let candidate = text_width(&current, None, font_size, weight);
            if fits(candidate, avail_width) {
                current_w = candidate;
            } else {
                current.truncate(kept);
                flush(&mut current, &mut current_w, &mut lines);
                current.push_str(word);
                current_w = word_w;
            }
        }
        flush(&mut current, &mut current_w, &mut lines);
    }
    lines
}

/// Streams `text` in pieces cut at `cuts` (ascending char boundaries). After every piece the
/// settled lines plus the tail must equal the reference layout of the text so far, and
/// finishing must give the reference layout of the whole text.
fn assert_streams_like_reference(text: &str, cuts: &[usize], font_size: f32, avail: f32) {
    let mut settled = Vec::new();
    let mut stream = WrapStream::new(None, font_size, REGULAR_WEIGHT, avail);
    let mut start = 0;
    for end in cuts.iter().copied().chain(std::iter::once(text.len())) {
        stream.push_str(&text[start..end], &mut settled);
        start = end;
        let mut shown = settled.clone();
        shown.extend(stream.tail());
        assert_eq!(
            shown,
            reference_wrap(&text[..end], font_size, avail),
            "{text:?} cut at {end}, width {avail}"
        );
    }
    stream.finish(&mut settled);
    assert_eq!(
        settled,
        reference_wrap(text, font_size, avail),
        "{text:?}, width {avail}"
    );
}

/// Cut lists over the interior char boundaries of `text`: none, every boundary, every nth, and
/// a fixed pseudo-random third. Multi-byte characters are never split.
fn cut_patterns(text: &str) -> Vec<Vec<usize>> {
    let boundaries: Vec<usize> = text.char_indices().map(|(at, _)| at).skip(1).collect();
    let mut patterns = vec![Vec::new(), boundaries.clone()];
    for step in [2, 3, 5, 7] {
        patterns.push(boundaries.iter().copied().step_by(step).collect());
    }
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    patterns.push(
        boundaries
            .iter()
            .copied()
            .filter(|_| {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                seed >> 62 == 0
            })
            .collect(),
    );
    patterns
}

/// Widths that hit each fit decision: degenerate, narrow, wide, and the exact measured advance
/// of every prefix that ends a word, so a candidate line lands exactly on the limit.
fn probe_widths(text: &str) -> Vec<f32> {
    let mut widths = vec![0.0, 1.0, 6.5, 13.0, 40.5, 1000.0];
    for (at, ch) in text.char_indices() {
        let end = at + ch.len_utf8();
        if ch == ' ' || end == text.len() {
            widths.push(text_width(&text[..end], None, 13.0, REGULAR_WEIGHT));
        }
    }
    widths
}

fn stream_texts() -> Vec<&'static str> {
    vec![
        "",
        " ",
        "x",
        "aa bb cc",
        "  leading and trailing  ",
        "tabs\tand\u{a0}nbsp  double\u{3000}space",
        "averyveryverylongtokenthatoverflowsthewidth and more",
        "héllo wörld, naïve café",
        "日本語のテキスト と 日本語",
        "e\u{301}e\u{301}e\u{301} a\u{308}b c",
        "👍🏽 emoji 👨\u{200d}👩\u{200d}👧 family",
        "שָׁלוֹם עולם חדש",
        "ab cd ef gh ij kl mn op",
    ]
}

fn check_stream_splits() {
    for text in stream_texts() {
        let patterns = cut_patterns(text);
        for avail in probe_widths(text) {
            for cuts in &patterns {
                assert_streams_like_reference(text, cuts, 13.0, avail);
            }
        }
    }
}

#[test]
fn wrap_stream_equals_the_whole_layout_for_every_split() {
    for character in stream_texts()
        .iter()
        .flat_map(|text| text.chars())
        .filter(|c| !c.is_ascii())
    {
        crate::glyphs::tests::await_fallback_answer(character);
    }
    let fake =
        |text: &str, _: Option<&str>, size: f32, _: u16| text.chars().count() as f32 * size * 0.5;
    with_measure(&fake, check_stream_splits);
    check_stream_splits();
}

#[test]
fn wrapped_layout_equals_the_reference_at_every_width() {
    let mut texts = stream_texts();
    texts.push("one two\n\nthree  four\n");
    // A fallback answer landing mid-run changes a glyph's width; wait for all of them first.
    for character in texts
        .iter()
        .flat_map(|text| text.chars())
        .filter(|c| !c.is_ascii())
    {
        crate::glyphs::tests::await_fallback_answer(character);
    }
    let fake =
        |text: &str, _: Option<&str>, size: f32, _: u16| text.chars().count() as f32 * size * 0.5;
    for measured in [true, false] {
        let run = || {
            for text in &texts {
                for avail in [0.0, 6.5, 13.0, 26.0, 40.5, 1000.0] {
                    let laid = layout_text(text, 13.0, avail, TextWrap::Wrap, false);
                    assert_eq!(
                        laid.lines,
                        reference_wrap(text, 13.0, avail),
                        "{text:?} at width {avail}"
                    );
                }
            }
        };
        if measured {
            with_measure(&fake, run);
        } else {
            run();
        }
    }
}

#[test]
fn wrap_stream_tail_leaves_the_stream_unchanged() {
    let fake =
        |text: &str, _: Option<&str>, size: f32, _: u16| text.chars().count() as f32 * size * 0.5;
    with_measure(&fake, || {
        let mut settled = Vec::new();
        let mut stream = WrapStream::new(None, 13.0, REGULAR_WEIGHT, 30.0);
        stream.push_str("alpha beta gamma delta", &mut settled);
        let before = stream.tail();
        let again = stream.tail();
        assert_eq!(before, again);
        stream.push_str(" epsilon", &mut settled);
        let mut shown = settled.clone();
        shown.extend(stream.tail());
        assert_eq!(
            shown,
            reference_wrap("alpha beta gamma delta epsilon", 13.0, 30.0)
        );
    });
}
