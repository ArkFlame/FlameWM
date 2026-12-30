//! Benchmarks of copying a selection and of word selection.

use std::hint::black_box;

use super::{selection_text, word_bounds, word_bounds_cells};
use crate::parser::Parser;
use crate::screen::{Line, Screen};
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
        more_copies(&screen, span, lines);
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
            out.pop();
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

fn check_copy(
    screen: &Screen,
    span: Span,
    name: &str,
    lines: usize,
    mut run: impl FnMut() -> String,
) {
    assert!(run() == selection_text(screen, span), "{name}");
    bench("term_copy_selection", name, lines, || {
        black_box(run());
    });
}

/// Line `index` appended to `out` without trailing blanks. The bench text has no wraps, marks or wide glyphs.
fn push_row(screen: &Screen, index: usize, line: &mut Line, out: &mut String) {
    if screen.line_abs_into(index, line) {
        let end = line.iter().rposition(|c| c.ch != ' ').map_or(0, |i| i + 1);
        out.extend(line[..end].iter().map(|c| c.ch));
    }
}

fn row_string(screen: &Screen, index: usize) -> String {
    let mut out = String::new();
    push_row(screen, index, &mut Line::new(), &mut out);
    out
}

fn more_copies(screen: &Screen, span: Span, lines: usize) {
    let (from, to) = (span.start.0, span.end.0);
    check_copy(screen, span, "reused_line_push", lines, || {
        let mut out = String::new();
        let mut line = Line::new();
        for i in from..=to {
            if i > from {
                out.push('\n');
            }
            push_row(screen, i, &mut line, &mut out);
        }
        out
    });
    check_copy(screen, span, "cow_line_abs", lines, || {
        let mut out = String::new();
        for i in from..=to {
            if i > from {
                out.push('\n');
            }
            if let Some(line) = screen.line_abs(i) {
                let end = line.iter().rposition(|c| c.ch != ' ').map_or(0, |i| i + 1);
                out.extend(line[..end].iter().map(|c| c.ch));
            }
        }
        out
    });
    check_copy(screen, span, "byte_buffer", lines, || {
        let mut out = Vec::new();
        let mut line = Line::new();
        for i in from..=to {
            if i > from {
                out.push(b'\n');
            }
            if screen.line_abs_into(i, &mut line) {
                let end = line.iter().rposition(|c| c.ch != ' ').map_or(0, |i| i + 1);
                out.extend(line[..end].iter().map(|c| c.ch as u8));
            }
        }
        String::from_utf8(out).unwrap_or_default()
    });
    check_copy(screen, span, "fold_strings", lines, || {
        (from + 1..=to).fold(row_string(screen, from), |mut out, i| {
            out.push('\n');
            out + &row_string(screen, i)
        })
    });
    check_copy(screen, span, "vec_concat", lines, || {
        let mut parts = Vec::new();
        for i in from..=to {
            if i > from {
                parts.push("\n".to_owned());
            }
            parts.push(row_string(screen, i));
        }
        parts.concat()
    });
    check_copy(screen, span, "blocks_of_256", lines, || {
        let indices: Vec<usize> = (from..=to).collect();
        let blocks: Vec<String> = indices
            .chunks(256)
            .map(|block| {
                let rows: Vec<String> = block.iter().map(|&i| row_string(screen, i)).collect();
                rows.join("\n")
            })
            .collect();
        blocks.join("\n")
    });
    check_copy(screen, span, "reverse_then_flip", lines, || {
        let mut reversed = String::new();
        for i in (from..=to).rev() {
            if i < to {
                reversed.push('\n');
            }
            reversed.extend(row_string(screen, i).chars().rev());
        }
        reversed.chars().rev().collect()
    });
    check_copy(screen, span, "measure_then_fill", lines, || {
        let mut line = Line::new();
        let mut size = 0;
        for i in from..=to {
            if screen.line_abs_into(i, &mut line) {
                size += line.len() + 1;
            }
        }
        let mut out = String::with_capacity(size);
        for i in from..=to {
            if i > from {
                out.push('\n');
            }
            push_row(screen, i, &mut line, &mut out);
        }
        out
    });
}
