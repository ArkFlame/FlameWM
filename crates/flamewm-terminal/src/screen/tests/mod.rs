use super::*;
use crate::parser::Parser;
use crate::screen::budget::SCREEN_BYTE_BUDGET;

fn feed(screen: &mut Screen, bytes: &[u8]) {
    let mut parser = Parser::new();
    parser.advance(bytes, screen);
}

fn text(screen: &Screen, row: usize) -> String {
    screen
        .line(row)
        .iter()
        .filter(|c| c.attrs & attr::SPACER == 0)
        .map(|c| c.ch)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

#[test]
fn cursor_movement_is_clamped_and_absolute() {
    let mut screen = Screen::new(10, 5, 100);
    feed(&mut screen, b"\x1b[3;4H");
    assert_eq!(screen.cursor(), (2, 3));
    feed(&mut screen, b"\x1b[10A");
    assert_eq!(screen.cursor(), (0, 3));
    feed(&mut screen, b"\x1b[99C");
    assert_eq!(screen.cursor(), (0, 9));
    feed(&mut screen, b"\x1b[2;2H\x1b[1B\x1b[2D");
    assert_eq!(screen.cursor(), (2, 0));
    feed(&mut screen, b"\x1b[0;0H");
    assert_eq!(screen.cursor(), (0, 0));
}

#[test]
fn text_wraps_at_the_right_margin_and_scrolls_into_scrollback() {
    let mut screen = Screen::new(4, 2, 100);
    feed(&mut screen, b"abcdefghijk");
    assert_eq!(text(&screen, 0), "efgh");
    assert_eq!(text(&screen, 1), "ijk");
    assert_eq!(screen.scrollback_len(), 1);
    assert_eq!(screen.line_abs(0).map(|l| l[0].ch), Some('a'));
}

#[test]
fn decawm_off_overwrites_the_last_column() {
    let mut screen = Screen::new(3, 2, 10);
    feed(&mut screen, b"\x1b[?7labcdef");
    assert_eq!(text(&screen, 0), "abf");
    assert_eq!(screen.cursor().0, 0);
}

#[test]
fn sgr_sets_attributes_and_colours_in_all_forms() {
    let mut screen = Screen::new(40, 2, 10);
    feed(
        &mut screen,
        b"\x1b[1;3;4;7mA\x1b[0m\x1b[31;42mB\x1b[38;5;200mC\x1b[38;2;1;2;3;48:2::9:8:7mD\x1b[91mE",
    );
    let row = screen.line(0);
    assert_eq!(
        row[0].attrs,
        attr::BOLD | attr::ITALIC | attr::UNDERLINE | attr::INVERSE
    );
    assert_eq!(
        (row[1].fg, row[1].bg, row[1].attrs),
        (Color::Indexed(1), Color::Indexed(2), 0)
    );
    assert_eq!(row[2].fg, Color::Indexed(200));
    assert_eq!(
        (row[3].fg, row[3].bg),
        (Color::Rgb(1, 2, 3), Color::Rgb(9, 8, 7))
    );
    assert_eq!(row[4].fg, Color::Indexed(9));
}

#[test]
fn an_out_of_range_palette_index_clamps_to_the_last_entry() {
    let mut screen = Screen::new(10, 1, 0);
    // 260 must not wrap to entry 4 (`as u8`); both forms clamp to 255.
    feed(&mut screen, b"\x1b[38;5;260mA\x1b[0m\x1b[48:5:300mB");
    let row = screen.line(0);
    assert_eq!(row[0].fg, Color::Indexed(255));
    assert_eq!(row[1].bg, Color::Indexed(255));
}

#[test]
fn an_out_of_range_rgb_component_clamps_instead_of_wrapping() {
    let mut screen = Screen::new(10, 1, 0);
    // `as u8` wrapped 256 to 0 and 300 to 44; every RGB form clamps each component to 255 like the palette index.
    feed(
        &mut screen,
        b"\x1b[38;2;256;0;0mA\x1b[0m\x1b[38:2::300:0:0mB\x1b[0m\x1b[48;2;0;300;256mC",
    );
    let row = screen.line(0);
    assert_eq!(row[0].fg, Color::Rgb(255, 0, 0));
    assert_eq!(row[1].fg, Color::Rgb(255, 0, 0));
    assert_eq!(row[2].bg, Color::Rgb(0, 255, 255));
}

#[test]
fn underline_colour_operands_are_consumed_not_applied_as_sgr() {
    let mut screen = Screen::new(10, 2, 10);
    // Semicolon-form operands (2, 0, 255, 0) must not set dim or reset the pen; colon form is one group.
    feed(
        &mut screen,
        b"\x1b[1;31m\x1b[58;2;255;0;0mA\x1b[58;5;200mB\x1b[58:2::1:2:3mC",
    );
    let row = screen.line(0);
    for cell in &row[..3] {
        assert_eq!((cell.fg, cell.attrs), (Color::Indexed(1), attr::BOLD));
    }
}

#[test]
fn scroll_region_limits_linefeed_scrolling_and_keeps_outside_rows() {
    let mut screen = Screen::new(5, 5, 100);
    feed(&mut screen, b"1\r\n2\r\n3\r\n4\r\n5");
    feed(&mut screen, b"\x1b[2;4r\x1b[4;1H\n");
    assert_eq!(text(&screen, 0), "1");
    assert_eq!(text(&screen, 1), "3");
    assert_eq!(text(&screen, 2), "4");
    assert_eq!(text(&screen, 3), "");
    assert_eq!(text(&screen, 4), "5");
    assert_eq!(
        screen.scrollback_len(),
        0,
        "a partial region must not feed scrollback"
    );
}

#[test]
fn scroll_region_bottom_past_the_screen_is_clamped_not_ignored() {
    let mut screen = Screen::new(5, 5, 100);
    feed(&mut screen, b"1\r\n2\r\n3\r\n4\r\n5");
    // Bottom 99 on a 5-row screen clamps to row 5, so the region is rows 3..=5 and the top margin still applies.
    feed(&mut screen, b"\x1b[2;4r\x1b[3;99r\x1b[5;1H\n");
    assert_eq!(text(&screen, 0), "1");
    assert_eq!(text(&screen, 1), "2");
    assert_eq!(text(&screen, 2), "4");
    assert_eq!(text(&screen, 3), "5");
    assert_eq!(text(&screen, 4), "");
}

#[test]
fn cnl_and_cpl_stop_at_the_scroll_margins_like_cud_and_cuu() {
    let mut screen = Screen::new(5, 8, 10);
    // Region rows 2..=4 (zero-based 1..=3); the cursor starts inside it at row 2.
    feed(&mut screen, b"\x1b[2;4r\x1b[3;1H\x1b[20E");
    assert_eq!(screen.cursor(), (3, 0), "CNL stops at the region bottom");
    feed(&mut screen, b"\x1b[20F");
    assert_eq!(screen.cursor(), (1, 0), "CPL stops at the region top");
    // Below the region, both fall back to the screen edge, as CUD and CUU do.
    feed(&mut screen, b"\x1b[7;1H\x1b[20E");
    assert_eq!(
        screen.cursor(),
        (7, 0),
        "CNL below the region stops at the screen bottom"
    );
    feed(&mut screen, b"\x1b[20F");
    assert_eq!(
        screen.cursor(),
        (0, 0),
        "CPL below the region stops at the screen top"
    );
}

#[test]
fn reverse_index_at_top_of_region_scrolls_down() {
    let mut screen = Screen::new(3, 3, 10);
    feed(&mut screen, b"a\r\nb\r\nc\x1b[1;1H\x1bM");
    assert_eq!(text(&screen, 0), "");
    assert_eq!(text(&screen, 1), "a");
    assert_eq!(text(&screen, 2), "b");
}

#[test]
fn alt_screen_1049_saves_cursor_and_restores_primary_contents() {
    let mut screen = Screen::new(6, 3, 10);
    feed(&mut screen, b"main\x1b[2;3H");
    feed(&mut screen, b"\x1b[?1049h");
    assert!(screen.alt_active());
    assert_eq!(text(&screen, 0), "", "alt screen starts blank");
    feed(&mut screen, b"alt");
    feed(&mut screen, b"\x1b[?1049l");
    assert!(!screen.alt_active());
    assert_eq!(text(&screen, 0), "main");
    assert_eq!(screen.cursor(), (1, 2));
}

#[test]
fn erase_in_line_and_display_use_the_current_background() {
    let mut screen = Screen::new(4, 2, 10);
    feed(&mut screen, b"abcd\x1b[42m\x1b[1;2H\x1b[K");
    assert_eq!(text(&screen, 0), "a");
    assert_eq!(screen.line(0)[3].bg, Color::Indexed(2));
    feed(&mut screen, b"\x1b[2J");
    assert_eq!(text(&screen, 0), "");
}

#[test]
fn insert_and_delete_characters_shift_the_line() {
    let mut screen = Screen::new(5, 1, 0);
    feed(&mut screen, b"abcde\x1b[1;2H\x1b[P");
    assert_eq!(text(&screen, 0), "acde");
    feed(&mut screen, b"\x1b[@");
    assert_eq!(text(&screen, 0), "a cde");
}

/// Every wide lead is followed by a spacer, and every spacer is preceded by a wide lead.
fn wide_pairs_intact(line: &Line) -> bool {
    line.iter().enumerate().all(|(col, cell)| {
        let lead = cell.attrs & attr::WIDE != 0;
        let spacer = cell.attrs & attr::SPACER != 0;
        (!lead
            || line
                .get(col + 1)
                .is_some_and(|next| next.attrs & attr::SPACER != 0))
            && (!spacer || (col > 0 && line[col - 1].attrs & attr::WIDE != 0))
    })
}

#[test]
fn insert_mode_does_not_strand_a_wide_lead_at_the_right_margin() {
    let mut screen = Screen::new(10, 1, 0);
    // Columns 0-7 hold ASCII; the wide glyph takes 8-9, so its lead sits one column before the margin.
    feed(&mut screen, "abcdefgh界".as_bytes());
    feed(&mut screen, b"\x1b[4h\x1b[1G");
    feed(&mut screen, b"X");
    assert!(wide_pairs_intact(screen.line(0)));
    assert_eq!(screen.line(0)[9].attrs & attr::WIDE, 0);
    assert_eq!(text(&screen, 0), "Xabcdefgh");
}

#[test]
fn insert_mode_on_a_spacer_column_leaves_no_orphan_halves() {
    let mut screen = Screen::new(10, 1, 0);
    // The wide glyph is at columns 1-2; the insert lands on its spacer at column 2.
    feed(&mut screen, "a界b".as_bytes());
    feed(&mut screen, b"\x1b[4h\x1b[1;3H");
    feed(&mut screen, b"X");
    assert!(wide_pairs_intact(screen.line(0)));
    assert_eq!(text(&screen, 0), "a X b");
}

#[test]
fn tab_clear_removes_the_stop_at_the_cursor_or_every_stop() {
    let mut screen = Screen::new(40, 1, 0);
    // CSI g clears only the default stop at column 8, so the next tab from column 0 lands on 16.
    feed(&mut screen, b"\t\x1b[g\x1b[1G\t");
    assert_eq!(screen.cursor(), (0, 16));
    // CSI 3 g clears every stop; a stop set afterwards with HTS (column 5) is the only one left.
    feed(&mut screen, b"\x1b[3g\x1b[1;6H\x1bH\x1b[1G\t");
    assert_eq!(screen.cursor(), (0, 5));
    feed(&mut screen, b"\t");
    assert_eq!(screen.cursor(), (0, 39), "no stop past column 5");
}

#[test]
fn a_width_change_keeps_the_tab_stops_the_program_set() {
    let mut screen = Screen::new(40, 1, 0);
    // Clear every default stop, then set one at column 5; a widen must not bring the cleared defaults back.
    feed(&mut screen, b"\x1b[3g\x1b[1;6H\x1bH");
    screen.resize(60, 1);
    feed(&mut screen, b"\x1b[1G\t");
    assert_eq!(screen.cursor(), (0, 5), "the HTS stop survives the resize");
    // Columns added by the widen take the default every-eighth stop: the next stop after 5 is column 40.
    feed(&mut screen, b"\t");
    assert_eq!(screen.cursor(), (0, 40));
}

#[test]
fn synchronized_output_holds_damage_until_the_reset() {
    let mut screen = Screen::new(10, 2, 0);
    let _ = screen.take_dirty();
    feed(&mut screen, b"\x1b[?2026hframe");
    assert!(screen.sync_since.is_some());
    assert!(screen.sync_deadline().is_some());
    // The window does not take the damage: it stays pending for the commit that follows the reset.
    assert_eq!(screen.pending_dirty_rows(), 1);
    feed(&mut screen, b"\x1b[?2026l");
    assert!(screen.sync_since.is_none());
    assert!(screen.sync_deadline().is_none());
    assert_eq!(screen.take_dirty(), Dirty::Rows(vec![0]));
}

#[test]
fn synchronized_output_window_is_bounded_and_stays_closed_after_a_timeout() {
    let mut screen = Screen::new(10, 2, 0);
    let before = Instant::now();
    feed(&mut screen, b"\x1b[?2026h");
    let deadline = screen.sync_deadline().expect("window open");
    assert!(deadline >= before + SYNC_OUTPUT_TIMEOUT);
    // A repeated set keeps the first window's start, so it cannot extend the hold.
    feed(&mut screen, b"\x1b[?2026h");
    assert_eq!(screen.sync_deadline(), Some(deadline));
    // A window that already ran out stays closed until the reset: a later set does not hold the view again.
    let past = Instant::now()
        .checked_sub(SYNC_OUTPUT_TIMEOUT * 2)
        .expect("clock is past two timeouts");
    screen.sync_since = Some(past);
    feed(&mut screen, b"\x1b[?2026h");
    let stale = screen.sync_deadline().expect("mode still on");
    assert!(stale <= Instant::now(), "timed-out window does not hold");
    feed(&mut screen, b"\x1b[?2026l\x1b[?2026h");
    assert!(screen.sync_deadline().expect("reopened") > Instant::now());
}

#[test]
fn device_status_and_attributes_produce_replies() {
    let mut screen = Screen::new(10, 5, 0);
    feed(&mut screen, b"\x1b[3;7H\x1b[6n\x1b[c\x1b[5n");
    assert_eq!(
        String::from_utf8(screen.take_replies()).unwrap(),
        "\x1b[3;7R\x1b[?62;22c\x1b[0n"
    );
}

#[test]
fn modes_and_title_are_tracked() {
    let mut screen = Screen::new(10, 5, 0);
    feed(
        &mut screen,
        b"\x1b[?1h\x1b[?2004h\x1b[?25l\x1b]2;vim\x07\x1b[6 q",
    );
    assert!(screen.app_cursor);
    assert!(screen.bracketed_paste);
    assert!(!screen.cursor_visible);
    assert_eq!(screen.title.as_deref(), Some("vim"));
    assert_eq!(screen.cursor_shape, Some(CursorShape::Bar));
}

#[test]
fn oversized_osc_title_is_bounded_on_char_boundary() {
    let mut screen = Screen::new(10, 5, 0);
    // 300 two-byte chars: the title must stop at 256 chars, never splitting a char.
    let mut bytes = b"\x1b]0;".to_vec();
    bytes.extend("é".repeat(300).as_bytes());
    bytes.push(0x07);
    feed(&mut screen, &bytes);
    let title = screen.title.as_deref().expect("title set");
    assert_eq!(title.chars().count(), 256);
    assert!(title.chars().all(|c| c == 'é'));
}

#[test]
fn decscusr_sets_and_resets_app_cursor_shape() {
    let mut screen = Screen::new(10, 5, 0);
    assert_eq!(screen.cursor_shape, None);
    feed(&mut screen, b"\x1b[4 q");
    assert_eq!(screen.cursor_shape, Some(CursorShape::Underline));
    feed(&mut screen, b"\x1b[2 q");
    assert_eq!(screen.cursor_shape, Some(CursorShape::Block));
    // Unknown parameter leaves the shape alone.
    feed(&mut screen, b"\x1b[9 q");
    assert_eq!(screen.cursor_shape, Some(CursorShape::Block));
    feed(&mut screen, b"\x1b[0 q");
    assert_eq!(screen.cursor_shape, None);
}

#[test]
fn line_drawing_charset_maps_box_characters() {
    let mut screen = Screen::new(4, 1, 0);
    feed(&mut screen, b"\x1b(0lqk\x1b(Bx");
    assert_eq!(text(&screen, 0), "┌─┐x");
}

#[test]
fn wide_characters_occupy_two_cells() {
    let mut screen = Screen::new(4, 1, 0);
    feed(&mut screen, "a界b".as_bytes());
    assert_eq!(screen.line(0)[1].attrs & attr::WIDE, attr::WIDE);
    assert_eq!(screen.line(0)[2].attrs & attr::SPACER, attr::SPACER);
    assert_eq!(screen.cursor(), (0, 4 - 1));
    assert_eq!(text(&screen, 0), "a界b");
}

#[test]
fn resize_moves_rows_into_scrollback_and_keeps_cursor_visible() {
    let mut screen = Screen::new(4, 4, 100);
    feed(&mut screen, b"1\r\n2\r\n3\r\n4");
    screen.resize(4, 2);
    assert_eq!(screen.rows(), 2);
    assert_eq!(text(&screen, 0), "3");
    assert_eq!(text(&screen, 1), "4");
    assert_eq!(screen.scrollback_len(), 2);
    screen.resize(6, 4);
    assert_eq!(screen.cols(), 6);
    assert_eq!(screen.rows(), 4);
    assert_eq!(text(&screen, 0), "1");
}

#[test]
fn packed_history_keeps_colours_and_wide_cells_through_scroll_and_resize() {
    let mut screen = Screen::new(6, 1, 100);
    feed(
        &mut screen,
        b"\x1b[31mred   \x1b[0m\r\n\x1b[44m\xE4\xB8\x96x\x1b[0m\r\nlast",
    );
    assert_eq!(screen.scrollback_len(), 2);
    let red = screen.line_abs(0).expect("history row");
    assert_eq!(text(&screen, 0), "last");
    assert!(red[0].fg == Color::Indexed(1) && red[0].ch == 'r');
    let wide = screen.line_abs(1).expect("history row");
    assert_eq!(wide[0].ch, '世');
    assert!(wide[0].attrs & attr::WIDE != 0 && wide[1].attrs & attr::SPACER != 0);
    assert!(
        wide[0].bg == Color::Indexed(4) && wide[2].ch == 'x' && wide[2].bg == Color::Indexed(4)
    );
    let snapshot = wide.clone().into_owned();
    screen.resize(6, 2);
    assert_eq!(&screen.line(0)[..snapshot.len()], snapshot.as_slice());
}

#[test]
fn linefeed_scroll_moves_rows_and_blanks_the_new_bottom_with_pen_background() {
    let mut screen = Screen::new(3, 2, 10);
    feed(&mut screen, b"ab\r\ncd\x1b[44m\r\n");
    assert_eq!(screen.scrollback_len(), 1);
    assert_eq!(text(&screen, 0), "cd");
    assert_eq!(text(&screen, 1), "");
    assert!(
        screen
            .line(1)
            .iter()
            .all(|cell| cell.bg == Color::Indexed(4))
    );
}

#[test]
fn scrollback_is_capped() {
    let mut screen = Screen::new(2, 1, 3);
    feed(&mut screen, b"a\r\nb\r\nc\r\nd\r\ne");
    assert_eq!(screen.scrollback_len(), 3);
}

#[test]
fn byte_budget_evicts_wide_lines_before_the_line_limit() {
    // A retained line covers a whole row, so the line limit alone cannot bound RAM. Two lines that both fit the
    // limit still exceed the byte budget together, so the oldest one is dropped and the newest is kept.
    const MIB: usize = 1024 * 1024;
    let mut screen = Screen::new(4, 1, 10);
    let wide = |bytes: usize| History::Uniform {
        text: "x".repeat(bytes),
        fg: Color::Default,
        bg: Color::Default,
        attrs: 0,
    };
    screen.push_history(wide(34 * MIB));
    screen.push_history(wide(35 * MIB));
    assert_eq!(
        screen.scrollback_len(),
        1,
        "the byte budget evicts while the line limit still has room"
    );
    assert_eq!(screen.scrollback_drops(), 1);
    assert!(
        (34 * MIB..=SCREEN_BYTE_BUDGET).contains(&screen.scrollback_bytes),
        "the newest line is retained and the total stays inside the budget"
    );
}

#[test]
fn a_joining_screen_trims_the_others_to_their_new_share() {
    // Eight MiB in total: alone, a screen may keep all of it; once a second screen joins, each may keep four MiB.
    const MIB: usize = 1024 * 1024;
    let budget = ScrollbackBudget::new(8 * MIB);
    let mut first = Screen::with_budget(4, 1, 10, &budget);
    let wide = |bytes: usize| History::Uniform {
        text: "x".repeat(bytes),
        fg: Color::Default,
        bg: Color::Default,
        attrs: 0,
    };
    first.push_history(wide(3 * MIB));
    first.push_history(wide(3 * MIB));
    assert_eq!(
        first.scrollback_len(),
        2,
        "alone, the eight MiB share holds both lines"
    );
    let _second = Screen::with_budget(4, 1, 10, &budget);
    first.trim_scrollback_to_budget();
    assert_eq!(
        first.scrollback_len(),
        1,
        "the four MiB share keeps only the newest line"
    );
    assert_eq!(
        first.scrollback_drops(),
        1,
        "the trimmed line counts as a drop"
    );
    assert!(first.scrollback_bytes <= 4 * MIB);
}

#[test]
fn a_reset_screen_stays_in_the_shared_budget() {
    const MIB: usize = 1024 * 1024;
    let budget = ScrollbackBudget::new(8 * MIB);
    let mut first = Screen::with_budget(4, 1, 10, &budget);
    let _second = Screen::with_budget(4, 1, 10, &budget);
    feed(&mut first, b"\x1bc");
    assert_eq!(
        budget.screens(),
        2,
        "a reset replaces the screen's share; it must not leave the budget"
    );
    assert_eq!(
        first.share.screen_cap(),
        4 * MIB,
        "two live screens split the eight MiB total"
    );
}

#[test]
fn shrinking_grid_obeys_scrollback_cap() {
    for limit in [0, 1, 2] {
        let mut screen = Screen::new(2, 4, limit);
        feed(&mut screen, b"a\r\nb\r\nc\r\nd");
        screen.resize(2, 1);
        assert_eq!(screen.scrollback_len(), limit);
        if limit > 0 {
            assert_eq!(screen.line_abs(limit - 1).unwrap()[0].ch, 'c');
        }
        assert_eq!(text(&screen, 0), "d");
    }
}

#[test]
fn clearing_scrollback_counts_as_a_renumbering_drop() {
    let mut screen = Screen::new(5, 2, 10);
    feed(&mut screen, b"a\r\nb\r\nc\r\n");
    assert!(screen.scrollback_len() > 0);
    let before = screen.scrollback_drops();
    screen.clear_scrollback();
    assert_eq!(screen.scrollback_len(), 0);
    assert_eq!(screen.scrollback_drops(), before + 1);
}

#[test]
fn capped_ring_keeps_two_newest_compressed_lines_and_trims_blank_tails() {
    // Eight columns, but each captured line keeps only its non-blank prefix before packing. A decode of "ccc"
    // rather than "ccc     " proves the blank tail was trimmed and the compact form round-trips through the cap.
    let mut screen = Screen::new(8, 1, 2);
    feed(&mut screen, b"a\r\nbb\r\nccc\r\ndddd\r\n");
    assert_eq!(screen.scrollback_len(), 2);
    assert_eq!(screen.scrollback_drops(), 2);
    let decode = |index| {
        screen
            .line_abs(index)
            .unwrap()
            .iter()
            .map(|c| c.ch)
            .collect::<String>()
    };
    assert_eq!(decode(0), "ccc");
    assert_eq!(decode(1), "dddd");
}

#[test]
fn rewriting_identical_cells_leaves_rows_clean() {
    let mut screen = Screen::new(10, 3, 0);
    feed(&mut screen, b"\x1b[31mab\x1b[0m");
    assert_eq!(screen.take_dirty(), Dirty::All);
    feed(&mut screen, b"\x1b[H\x1b[31mab\x1b[0m\x1b[K");
    assert_eq!(
        screen.take_dirty(),
        Dirty::Rows(vec![]),
        "identical text and erase of blank cells mark nothing"
    );
    feed(&mut screen, b"\x1b[1;2Hz");
    assert_eq!(
        screen.take_dirty(),
        Dirty::Rows(vec![0]),
        "a changed cell marks its row"
    );
}

#[test]
fn rep_repeats_the_last_printed_character() {
    let mut screen = Screen::new(10, 2, 10);
    feed(&mut screen, b"x\x1b[3b|");
    assert_eq!(text(&screen, 0), "xxxx|");
}

#[test]
fn block_art_row_stays_within_the_run_pool() {
    // One run per colour change: a row of alternating truecolour block cells needs one run per cell.
    let mut screen = Screen::new(40, 1, 10);
    let mut bytes = Vec::new();
    for i in 0..40 {
        bytes.extend_from_slice(
            format!("\x1b[38;2;{};0;0m█", if i % 2 == 0 { 200 } else { 100 }).as_bytes(),
        );
    }
    feed(&mut screen, &bytes);
    let palette = crate::themes::builtin_themes()[0].palette.clone();
    let options = crate::view::GridOptions {
        view_offset: 0,
        selection: None,
        cursor: false,
        cursor_shape: CursorShape::Block,
    };
    let runs = &crate::view::grid_runs(&screen, &palette, &options)[0];
    assert_eq!(runs.len(), 40);
    assert!(
        runs.len() <= crate::pool::TIERS[2].runs,
        "a row past the pool would lose its block shapes"
    );
}

/// Throughput probe: `cargo test -p flamewm-terminal --release throughput -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark: run with --release --ignored --nocapture"]
fn throughput_probe() {
    use std::time::Instant;
    let plain: Vec<u8> = (0..60_000)
        .flat_map(|n| {
            format!("row {n:6} the quick brown fox jumps over the lazy dog\r\n").into_bytes()
        })
        .collect();
    let sgr: Vec<u8> = (0..60_000)
        .flat_map(|n| {
            format!(
                "\x1b[1;3{}m{n:6}\x1b[0m \x1b[38;5;{}mjumps over\x1b[0m the lazy dog\r\n",
                n % 7,
                n % 256
            )
            .into_bytes()
        })
        .collect();
    for (name, bytes) in [("plain", &plain), ("sgr", &sgr)] {
        let mut best = f64::MAX;
        for _ in 0..5 {
            let mut screen = Screen::new(120, 40, 10_000);
            let mut parser = Parser::new();
            let started = Instant::now();
            parser.advance(bytes, &mut screen);
            best = best.min(started.elapsed().as_secs_f64());
            std::hint::black_box(&screen);
        }
        eprintln!(
            "throughput {name}: {:.1} MB/s, ({} bytes, best of 5)",
            bytes.len() as f64 / best / 1e6,
            bytes.len()
        );
    }
}

/// Takes dirty rows as `(all, rows)`; the renderer receives both the wholesale flag and the per-row list.
fn take_dirty(screen: &mut Screen) -> (bool, Vec<usize>) {
    let mut rows = Vec::new();
    let all = screen.take_dirty_into(&mut rows);
    (all, rows)
}

/// Writes a distinct non-blank label into every row so a full-screen operation must dirty every row.
fn fill_all_rows(screen: &mut Screen) {
    let mut bytes = Vec::new();
    for row in 1..=screen.rows() {
        bytes.extend_from_slice(format!("\x1b[{row};1Hrow {row}").as_bytes());
    }
    feed(screen, &bytes);
}

#[test]
fn a_full_screen_scroll_marks_the_window_dirty() {
    let mut screen = Screen::new(10, 4, 100);
    fill_all_rows(&mut screen);
    let _ = take_dirty(&mut screen);
    // Linefeed on the bottom row scrolls the full live grid into scrollback.
    feed(&mut screen, b"\x1b[4;1H\n");
    let (all, _) = take_dirty(&mut screen);
    assert!(
        all,
        "a scroll moves every visible line and dirties the window"
    );
    assert_eq!(screen.take_scroll_shift(), 1);
}

#[test]
fn a_full_clear_dirties_every_row() {
    let mut screen = Screen::new(10, 4, 100);
    fill_all_rows(&mut screen);
    let _ = take_dirty(&mut screen);
    feed(&mut screen, b"\x1b[2J");
    let (all, rows) = take_dirty(&mut screen);
    assert!(
        all || rows == (0..4).collect::<Vec<_>>(),
        "a full clear must dirty every row, got all={all} rows={rows:?}"
    );
}

#[test]
fn a_resize_dirties_every_row() {
    let mut screen = Screen::new(10, 4, 100);
    fill_all_rows(&mut screen);
    let _ = take_dirty(&mut screen);
    screen.resize(12, 4);
    let (all, _) = take_dirty(&mut screen);
    assert!(all, "a resize remaps the grid and dirties every row");
}

#[test]
fn an_alt_screen_switch_dirties_every_row() {
    let mut screen = Screen::new(10, 4, 100);
    fill_all_rows(&mut screen);
    let _ = take_dirty(&mut screen);
    feed(&mut screen, b"\x1b[?1049h");
    let (all, _) = take_dirty(&mut screen);
    assert!(all, "entering the alternate screen replaces every row");
    feed(&mut screen, b"alt");
    let _ = take_dirty(&mut screen);
    feed(&mut screen, b"\x1b[?1049l");
    let (all, _) = take_dirty(&mut screen);
    assert!(all, "leaving the alternate screen restores every row");
}

#[test]
fn delete_lines_at_top_of_full_screen_does_not_capture_scrollback() {
    let mut screen = Screen::new(4, 3, 100);
    feed(&mut screen, b"1\r\n2\r\n3");
    feed(&mut screen, b"\x1b[1;1H\x1b[M");
    assert_eq!(screen.scrollback_len(), 0);
    assert_eq!(text(&screen, 0), "2");
}

#[test]
fn ed3_clears_scrollback_and_keeps_the_visible_screen() {
    let mut screen = Screen::new(10, 2, 100);
    feed(&mut screen, b"old\r\nnew\r\nkeep");
    assert_eq!(screen.scrollback_len(), 1);
    feed(&mut screen, b"\x1b[3J");
    assert_eq!(screen.scrollback_len(), 0);
    assert_eq!(text(&screen, 0), "new");
    assert_eq!(text(&screen, 1), "keep");
}

#[test]
fn combining_marks_attach_to_the_base_cell() {
    let mut screen = Screen::new(10, 2, 100);
    feed(&mut screen, "e\u{301}x".as_bytes());
    assert_eq!(screen.line(0)[0].ch, 'e');
    assert_eq!(
        screen.combining_marks(&screen.line(0)[0]),
        ['\u{301}'].as_slice()
    );
    assert_eq!(screen.line(0)[1].ch, 'x');
    assert_eq!(screen.combining_marks(&screen.line(0)[1]).len(), 0);
    assert_eq!(screen.cursor(), (0, 2));
}

#[test]
fn combining_marks_cap_at_eight_per_cell_and_identical_sequences_share_one_index() {
    let mut screen = Screen::new(10, 3, 100);
    let mut bytes = b"a".to_vec();
    for _ in 0..9 {
        bytes.extend_from_slice("\u{301}".as_bytes());
    }
    feed(&mut screen, &bytes);
    assert_eq!(
        screen.combining_marks(&screen.line(0)[0]).len(),
        8,
        "a ninth scalar is dropped"
    );
    // Two cells that carry the same two-scalar sequence name one interned entry.
    feed(&mut screen, "\r\nb\u{302}\u{301}c\u{302}\u{301}".as_bytes());
    let (first, second) = (screen.line(1)[0].mark, screen.line(1)[1].mark);
    assert_ne!(first, 0);
    assert_eq!(first, second);
}

#[test]
fn spacing_marks_join_their_consonant_and_wide_bases_take_marks_on_the_lead() {
    let mut screen = Screen::new(10, 2, 100);
    // DEVANAGARI KA then VOWEL SIGN I: the matra occupies no cell of its own.
    feed(&mut screen, "\u{915}\u{93f}".as_bytes());
    assert_eq!(screen.cursor(), (0, 1));
    assert_eq!(
        screen.combining_marks(&screen.line(0)[0]),
        ['\u{93f}'].as_slice()
    );
    // A mark after a wide glyph lands on its lead cell, not on the spacer.
    feed(&mut screen, "漢\u{301}".as_bytes());
    assert_eq!(screen.line(0)[1].ch, '漢');
    assert_eq!(
        screen.combining_marks(&screen.line(0)[1]),
        ['\u{301}'].as_slice()
    );
    assert_eq!(screen.combining_marks(&screen.line(0)[2]).len(), 0);
}

#[test]
fn format_controls_are_dropped_and_do_not_attach() {
    let mut screen = Screen::new(10, 2, 100);
    feed(&mut screen, "a\u{200b}b".as_bytes());
    assert_eq!(text(&screen, 0), "ab");
    assert_eq!(screen.combining_marks(&screen.line(0)[0]).len(), 0);
}

#[test]
fn combining_marks_survive_scrolling_into_scrollback() {
    let mut screen = Screen::new(4, 1, 100);
    feed(&mut screen, "e\u{301}\r\nz".as_bytes());
    let line = screen.line_abs(0).unwrap();
    assert_eq!(line[0].ch, 'e');
    assert_eq!(screen.combining_marks(&line[0]), ['\u{301}'].as_slice());
}

#[test]
fn east_asian_wide_and_zero_width_widths_follow_the_tables() {
    assert_eq!(char_width('\u{1F680}'), 2);
    assert_eq!(char_width('\u{1F6D1}'), 2);
    assert_eq!(char_width('\u{1FA70}'), 2);
    assert_eq!(char_width('\u{1F6C6}'), 1);
    assert_eq!(char_width('\u{1F900}'), 1);
    assert_eq!(char_width('\u{301}'), 0);
    assert_eq!(char_width('\u{93f}'), 0);
    assert_eq!(char_width('\u{200b}'), 0);
    assert_eq!(char_width('\u{ad}'), 1);
}

#[test]
fn ed3_keeps_visible_marks_and_remaps_them() {
    let mut screen = Screen::new(10, 2, 100);
    feed(&mut screen, "a\u{301}\r\nb\u{302}\r\nc\u{303}".as_bytes());
    assert_eq!(screen.scrollback_len(), 1);
    feed(&mut screen, b"\x1b[3J");
    assert_eq!(screen.scrollback_len(), 0);
    assert_eq!(
        screen.combining_marks(&screen.line(0)[0]),
        ['\u{302}'].as_slice()
    );
    assert_eq!(
        screen.combining_marks(&screen.line(1)[0]),
        ['\u{303}'].as_slice()
    );
}

#[test]
fn mark_table_reclaims_entries_of_dropped_lines() {
    // Every line carries its own three-mark sequence, and the scrollback keeps only a few lines. Without reclaiming
    // the entries of dropped lines the table would fill after 65536 sequences and drop the newest mark.
    let sequence = |i: usize| -> [char; 3] {
        let mark = |n: usize| char::from_u32(0x300 + (n % 112) as u32).expect("combining range");
        [mark(i), mark(i / 112), mark(i / (112 * 112))]
    };
    let mut screen = Screen::new(4, 1, 8);
    for i in 0..70_000 {
        let mut line = String::from("e");
        line.extend(sequence(i));
        line.push_str("\r\n");
        feed(&mut screen, line.as_bytes());
    }
    let mut last = String::from("e");
    last.extend(sequence(70_000));
    feed(&mut screen, last.as_bytes());
    assert_eq!(
        screen.combining_marks(&screen.line(0)[0]),
        sequence(70_000).as_slice()
    );
}

fn wrapped(cell: &Cell) -> bool {
    cell.attrs & attr::WRAPPED != 0
}

#[test]
fn autowrap_marks_the_row_it_leaves_and_a_line_feed_does_not() {
    let mut screen = Screen::new(4, 2, 10);
    feed(&mut screen, b"abcdef");
    assert!(
        wrapped(&screen.line(0)[3]),
        "the row cut at the margin is soft-wrapped"
    );
    assert!(
        !wrapped(&screen.line(1)[3]),
        "the row still being written is not"
    );
    let mut hard = Screen::new(4, 2, 10);
    feed(&mut hard, b"abcd\r\nef");
    assert!(
        !wrapped(&hard.line(0)[3]),
        "an exact-width line ended by CR LF is a real line end"
    );
}

#[test]
fn a_line_feed_clears_the_mark_of_the_row_it_leaves() {
    let mut screen = Screen::new(4, 2, 10);
    feed(&mut screen, b"abcdef\x1b[1;1H\n");
    assert_eq!(screen.cursor(), (1, 0));
    assert!(!wrapped(&screen.line(0)[3]));
    assert_eq!(
        text(&screen, 0),
        "abcd",
        "the glyphs are untouched by the mark"
    );
}

#[test]
fn the_mark_moves_with_its_row_into_scrollback() {
    let mut screen = Screen::new(4, 2, 100);
    feed(&mut screen, b"abcdefghijk");
    assert_eq!(screen.scrollback_len(), 1);
    assert!(wrapped(&screen.line_abs(0).expect("scrollback line")[3]));
    assert!(
        wrapped(&screen.line(0)[3]),
        "the second row also wrapped into the third"
    );
    assert!(!wrapped(&screen.line(1)[3]));
}

#[test]
fn a_widen_joins_soft_wrapped_rows_and_the_cursor_waits_at_the_margin() {
    let mut screen = Screen::new(4, 2, 10);
    feed(&mut screen, b"abcdef");
    // "abcd" and "ef" were one line split by autowrap, so a screen wide enough for both holds them on one row.
    screen.resize(6, 2);
    assert_eq!(text(&screen, 0), "abcdef");
    assert!(!wrapped(&screen.line(0)[5]), "the joined line ends here");
    assert_eq!(screen.cursor(), (0, 5));
    // Narrowing again splits the line at the new margin; the cut row keeps its wrap mark.
    screen.resize(3, 2);
    assert!(wrapped(&screen.line_abs(0).expect("scrollback row")[2]));
    assert_eq!(text(&screen, 0), "def");
    assert_eq!(screen.cursor(), (0, 2));
}

#[test]
fn a_narrow_rewrap_keeps_the_cursor_on_its_text_and_the_text_order() {
    let mut screen = Screen::new(10, 3, 100);
    feed(&mut screen, b"0123456789abc");
    assert_eq!(screen.cursor(), (1, 3));
    screen.resize(4, 3);
    // 13 cells at 4 columns make four rows with the cursor on the fourth. Only the two rows above the window's top go
    // to scrollback; the blank row below the text stays on screen, as a plain height shrink would keep it.
    assert_eq!(screen.scrollback_len(), 2);
    assert_eq!(text(&screen, 0), "89ab");
    assert_eq!(text(&screen, 1), "c");
    assert_eq!(screen.cursor(), (1, 1));
    assert_eq!(text(&screen, 2), "");
    assert!(wrapped(&screen.line_abs(0).expect("first row")[3]));
    assert!(wrapped(&screen.line_abs(1).expect("second row")[3]));
}

#[test]
fn a_height_only_resize_does_not_rewrap() {
    let mut screen = Screen::new(4, 2, 10);
    feed(&mut screen, b"abcdef");
    screen.resize(4, 3);
    assert_eq!(text(&screen, 0), "abcd");
    assert!(
        wrapped(&screen.line(0)[3]),
        "the wrap mark is kept as it was"
    );
    assert_eq!(text(&screen, 1), "ef");
}

#[test]
fn a_narrow_rewrap_moves_a_wide_pair_whole_to_the_next_row() {
    // "ab" and the wide glyph fill the first row; the "c" autowraps to the second.
    let mut screen = Screen::new(4, 2, 10);
    feed(&mut screen, "ab世c".as_bytes());
    assert_eq!(screen.cursor(), (1, 1));
    screen.resize(3, 2);
    // Three columns cannot hold "ab" beside a two-cell glyph, so the glyph starts the next row and the cell it leaves
    // behind on the first row is blank, with the wrap mark on it.
    assert_eq!(text(&screen, 0), "ab");
    assert!(wrapped(&screen.line(0)[2]), "the first row continues below");
    assert_eq!(text(&screen, 1), "世c");
    assert_eq!(screen.line(1)[0].ch, '世');
    assert!(screen.line(1)[0].attrs & attr::WIDE != 0);
    assert!(screen.line(1)[1].attrs & attr::SPACER != 0);
    assert_eq!(
        screen.cursor(),
        (1, 2),
        "the cursor waits at the right margin"
    );
}
