//! Benchmarks of copying a selection and of word selection.

use std::hint::black_box;

use super::{selection_text, word_bounds, word_bounds_cells};
use crate::parser::Parser;
use crate::screen::Screen;
use crate::view::Span;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;

#[test]
#[ignore = "benchmark"]
fn bench_copy_selection() {
    for lines in [40, 20_000] {
        let mut screen = Screen::new(120, 40, lines);
        let mut parser = Parser::new();
        for _ in 0..lines {
            parser.advance(
                b"the quick brown fox jumps over the lazy dog\r\n",
                &mut screen,
            );
        }
        let last = screen.total_lines() - 1;
        let span = Span::normalised((last + 1 - lines, 0), (last, 119));
        bench("term_copy_selection", "current", lines, || {
            black_box(selection_text(&screen, span));
        });
        bench("term_copy_selection", "string_per_line_join", lines, || {
            let text: Vec<String> = (span.start.0..=span.end.0)
                .filter_map(|i| screen.line_abs(i))
                .map(|line| {
                    let text: String = line.iter().map(|cell| cell.ch).collect();
                    text.trim_end().to_owned()
                })
                .collect();
            black_box(text.join("\n"));
        });
        bench("term_copy_selection", "presized_buffer", lines, || {
            let mut out = String::with_capacity(lines * 121);
            let mut decoded = crate::screen::Line::new();
            for index in span.start.0..=span.end.0 {
                if !screen.line_abs_into(index, &mut decoded) {
                    continue;
                }
                let start = out.len();
                out.extend(decoded.iter().map(|cell| cell.ch));
                let trimmed = out[start..].trim_end().len();
                out.truncate(start + trimmed);
                out.push('\n');
            }
            black_box(out);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_word_select() {
    for cols in [120, 4000] {
        let mut screen = Screen::new(cols, 2, 0);
        Parser::new().advance("w".repeat(cols - 1).as_bytes(), &mut screen);
        let line = screen.line(0).clone();
        bench("term_word_select", "current_cells", cols, || {
            black_box(word_bounds_cells(black_box(&line), cols / 2));
        });
        bench("term_word_select", "char_vec", cols, || {
            let chars: Vec<char> = line.iter().map(|cell| cell.ch).collect();
            black_box(word_bounds(&chars, cols / 2));
        });
    }
}

#[test]
fn one_style_history_lines_copy_the_same_text_as_their_cells() {
    let mut screen = Screen::new(10, 2, 100);
    Parser::new().advance(
        "plain  \r\n\r\n\x1b[31mred tail   \x1b[0m\r\nwraps past the margin here\r\n  漢字 wide\r\ne\u{301}mark\r\n\x1b[44m     \x1b[0m\r\nlast\r\nx\r\ny".as_bytes(),
        &mut screen,
    );
    let last = screen.total_lines() - 1;
    let mut expected = String::new();
    let mut wrapped = false;
    let mut line = crate::screen::Line::new();
    for index in 0..=last {
        assert!(screen.line_abs_into(index, &mut line));
        if index > 0 && !wrapped {
            expected.push('\n');
        }
        wrapped = line
            .last()
            .is_some_and(|cell| cell.attrs & crate::screen::attr::WRAPPED != 0);
        let start = expected.len();
        for cell in line
            .iter()
            .filter(|cell| cell.attrs & crate::screen::attr::SPACER == 0)
        {
            expected.push(cell.ch);
            expected.extend(screen.combining_marks(cell));
        }
        if !wrapped {
            let trimmed = expected[start..].trim_end().len();
            expected.truncate(start + trimmed);
        }
    }
    let span = Span::normalised((0, 0), (last, 9));
    assert_eq!(selection_text(&screen, span), expected);
}
