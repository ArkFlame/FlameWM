//! Benchmarks of the terminal hot paths: output parsing, repaint, keystroke encoding, width lookup, search, link
//! detection and command suggestion. Variants live here; `current` calls production code.
#![allow(
    clippy::trivially_copy_pass_by_ref,
    clippy::single_match,
    clippy::single_match_else
)] // bench scaffolding

use std::borrow::Cow;
use std::collections::{BTreeMap, BinaryHeap, HashMap};
use std::hint::black_box;
use std::ops::Bound;
use std::sync::Arc;

use flamewm_ui_x11::{UiKeyEvent, UiKeyPhase};

use crate::keys::{self, Mods};
use crate::links::{Link, links_in};
use crate::parser::{Parser, Perform};
use crate::screen::{Line, Screen, char_width};
use crate::search::{Match, Search, find_in, line_chars};
use crate::suggest::Trie;
use crate::themes::builtin_themes;
use crate::view::{GridOptions, Run, RunCache, grid_runs};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;

/// Output lines of one kind, repeated until at least `bytes` long.
fn output(line: &str, bytes: usize) -> Vec<u8> {
    line.as_bytes().repeat(bytes.div_ceil(line.len()))
}

const PLAIN: &str = "   Compiling flamewm-terminal v0.0.22 (/work/crates/flamewm-terminal)\r\n";
const COLOURED: &str = "\x1b[1;32m   Compiling\x1b[0m \x1b[38;5;208mflamewm\x1b[0m \x1b[38;2;10;200;90mv0.0.22\x1b[m\r\n";
const UNICODE: &str = "│ ├── 漢字テキスト café ─────── 🚀 │\r\n";

/// Accepts everything and does nothing: the parser's own cost.
struct Null;

impl Perform for Null {
    fn print(&mut self, c: char) {
        black_box(c);
    }
    fn print_ascii(&mut self, bytes: &[u8]) {
        black_box(bytes);
    }
    fn execute(&mut self, byte: u8) {
        black_box(byte);
    }
    fn csi(&mut self, _: Option<u8>, params: &[Vec<u16>], _: &[u8], _: u8) {
        black_box(params);
    }
    fn esc(&mut self, _: &[u8], _: u8) {}
    fn osc(&mut self, _: &[Vec<u8>]) {}
}

/// A screen without the ASCII run override, so every printable byte goes through `print`.
struct PerChar(Screen);

impl Perform for PerChar {
    fn print(&mut self, c: char) {
        self.0.print(c);
    }
    fn execute(&mut self, byte: u8) {
        self.0.execute(byte);
    }
    fn csi(&mut self, prefix: Option<u8>, params: &[Vec<u16>], intermediates: &[u8], action: u8) {
        self.0.csi(prefix, params, intermediates, action);
    }
    fn esc(&mut self, intermediates: &[u8], final_byte: u8) {
        self.0.esc(intermediates, final_byte);
    }
    fn osc(&mut self, segments: &[Vec<u8>]) {
        self.0.osc(segments);
    }
}

fn feed_variants(area: &str, line: &str) {
    for scale in [4 << 10, 1 << 20] {
        let data = output(line, scale);
        let mut parser = Parser::new();
        let mut screen = Screen::new(200, 50, 1000);
        bench(area, "current", scale, || {
            screen.begin_batch();
            parser.advance(black_box(&data), &mut screen);
        });
        let mut per_char = PerChar(Screen::new(200, 50, 1000));
        bench(area, "print_per_char", scale, || {
            per_char.0.begin_batch();
            parser.advance(black_box(&data), &mut per_char);
        });
        bench(area, "parser_only", scale, || {
            parser.advance(black_box(&data), &mut Null);
        });
        for chunk in [64, 4096] {
            bench(area, &format!("reads_of_{chunk}"), scale, || {
                screen.begin_batch();
                for part in data.chunks(chunk) {
                    parser.advance(black_box(part), &mut screen);
                }
            });
        }
        bench(area, "byte_at_a_time", scale, || {
            screen.begin_batch();
            for part in data.chunks(1) {
                parser.advance(black_box(part), &mut screen);
            }
        });
        let mut no_history = Screen::new(200, 50, 0);
        more_feeds(area, scale, &data);
        bench(area, "no_scrollback", scale, || {
            no_history.begin_batch();
            parser.advance(black_box(&data), &mut no_history);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_parse_plain() {
    feed_variants("term_parse_plain", PLAIN);
}

#[test]
#[ignore = "benchmark"]
fn bench_parse_sgr() {
    feed_variants("term_parse_sgr", COLOURED);
}

#[test]
#[ignore = "benchmark"]
fn bench_parse_unicode() {
    feed_variants("term_parse_unicode", UNICODE);
}

fn options() -> GridOptions {
    GridOptions {
        view_offset: 0,
        selection: None,
        cursor: true,
        cursor_shape: crate::screen::CursorShape::Block,
    }
}

/// A full screen of coloured text with the cursor on the last row.
fn filled(cols: usize, rows: usize) -> (Parser, Screen) {
    let mut parser = Parser::new();
    let mut screen = Screen::new(cols, rows, 1000);
    parser.advance(&output(COLOURED, rows * 200), &mut screen);
    (parser, screen)
}

#[test]
#[ignore = "benchmark"]
fn bench_repaint() {
    let palette = builtin_themes()[0].palette.clone();
    let options = options();
    for (cols, rows) in [(80, 24), (320, 90)] {
        let cells = cols * rows;
        for (area, input) in [
            ("term_echo_repaint", ["x\x08", "y\x08"]),
            (
                "term_scroll_repaint",
                ["one more line\r\n", "and another\r\n"],
            ),
        ] {
            let (mut parser, mut screen) = filled(cols, rows);
            let mut cache = RunCache::default();
            let mut turn = 0;
            bench(area, "current", cells, || {
                turn ^= 1;
                parser.advance(input[turn].as_bytes(), &mut screen);
                black_box(cache.update(&mut screen, &palette, &options));
            });
            bench(area, "new_cache_each_frame", cells, || {
                turn ^= 1;
                parser.advance(input[turn].as_bytes(), &mut screen);
                black_box(RunCache::default().update(&mut screen, &palette, &options));
            });
            bench(area, "grid_runs_full", cells, || {
                turn ^= 1;
                parser.advance(input[turn].as_bytes(), &mut screen);
                black_box(grid_runs(&screen, &palette, &options));
            });
        }
        more_paints(cols, rows);
        let (_, mut screen) = filled(cols, rows);
        let mut cache = RunCache::default();
        bench("term_idle_repaint", "current", cells, || {
            black_box(cache.update(&mut screen, &palette, &options));
        });
    }
}

/// The modifier parse as it was: a lowercased copy of every name.
fn mods_lowercase(names: &[String]) -> Mods {
    let mut mods = Mods::default();
    for name in names {
        match name.to_ascii_lowercase().as_str() {
            "shift" => mods.shift = true,
            "alt" | "mod1" => mods.alt = true,
            "ctrl" | "control" => mods.ctrl = true,
            _ => {}
        }
    }
    mods
}

#[test]
#[ignore = "benchmark"]
fn bench_keystroke() {
    let names = vec!["Shift".to_owned(), "Control".to_owned()];
    bench("term_key_mods", "current", names.len(), || {
        black_box(Mods::from_names(black_box(&names)));
    });
    bench("term_key_mods", "lowercase_copy", names.len(), || {
        black_box(mods_lowercase(black_box(&names)));
    });
    for (key, text) in [("a", Some("a")), ("Up", None), ("F12", None)] {
        let event = UiKeyEvent {
            phase: UiKeyPhase::Press,
            modifiers: Vec::new(),
            key: key.to_owned(),
            text: text.map(str::to_owned),
        };
        bench(&format!("term_key_encode_{key}"), "current", 1, || {
            black_box(keys::encode(black_box(&event), false));
        });
    }
}

/// Width from a flat table over the basic plane, the current search above it.
fn width_table() -> Vec<u8> {
    (0..=0xffff_u32)
        .map(|u| char::from_u32(u).map_or(1, |c| char_width(c) as u8))
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_char_width() {
    let table = width_table();
    for (name, sample) in [("ascii", PLAIN), ("unicode", UNICODE)] {
        for scale in [1, 1000] {
            let text: Vec<char> = sample.repeat(scale).chars().collect();
            let area = format!("term_char_width_{name}");
            more_widths(&area, &text, &table);
            bench(&area, "current", text.len(), || {
                black_box(text.iter().map(|&c| char_width(c)).sum::<usize>());
            });
            bench(&area, "bmp_table", text.len(), || {
                let sum: usize = text
                    .iter()
                    .map(|&c| {
                        table
                            .get(c as usize)
                            .map_or_else(|| char_width(c), |&w| usize::from(w))
                    })
                    .sum();
                black_box(sum);
            });
            bench(&area, "last_scalar_cache", text.len(), || {
                let mut last = ('a', 1);
                let mut sum = 0;
                for &c in &text {
                    if c != last.0 {
                        last = (c, char_width(c));
                    }
                    sum += last.1;
                }
                black_box(sum);
            });
            bench(&area, "box_and_cjk_first", text.len(), || {
                let sum: usize = text
                    .iter()
                    .map(|&c| match c {
                        '\u{2500}'..='\u{259f}' => 1,
                        '\u{4e00}'..='\u{9fff}' => 2,
                        _ => char_width(c),
                    })
                    .sum();
                black_box(sum);
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_search() {
    for history in [1_000, 50_000] {
        let mut parser = Parser::new();
        let mut screen = Screen::new(120, 40, history);
        for _ in 0..history + 40 {
            parser.advance(PLAIN.as_bytes(), &mut screen);
        }
        let search = |query: &str| {
            let mut find = Search::default();
            query.clone_into(&mut find.query);
            find
        };
        bench("term_search", "current_full_scan", history, || {
            let mut find = search("crates");
            find.refresh(&screen);
            black_box(find.matches.len());
        });
        let mut held = search("crates");
        held.refresh(&screen);
        bench("term_search", "current_unchanged", history, || {
            black_box(held.refresh(&screen));
        });
        bench("term_search", "current_after_one_line", history, || {
            parser.advance(PLAIN.as_bytes(), &mut screen);
            black_box(held.refresh(&screen));
        });
        let lines: Vec<Vec<char>> = (0..screen.total_lines())
            .filter_map(|i| screen.line_abs(i).map(|line| line_chars(&line)))
            .collect();
        bench("term_search", "predecoded_chars", history, || {
            black_box(find_in(&lines, "crates", false).len());
        });
        more_search(history, &screen, &lines);
        let strings: Vec<String> = lines.iter().map(|l| l.iter().collect()).collect();
        bench("term_search", "predecoded_strings", history, || {
            let hits: usize = strings
                .iter()
                .map(|s| s.to_lowercase().matches("crates").count())
                .sum();
            black_box(hits);
        });
    }
}

/// Link detection as it was: a lowercased copy of the whole row first.
fn links_lowercase_copy(row: &[char]) -> usize {
    let lower: Vec<char> = row.iter().map(char::to_ascii_lowercase).collect();
    black_box(&lower);
    links_in(row).len()
}

#[test]
#[ignore = "benchmark"]
fn bench_links() {
    for cols in [120, 4000] {
        for (name, text) in [
            (
                "plain",
                "a line of ordinary shell output with no link at all ",
            ),
            (
                "linked",
                "see https://example.org/a_(b)?q=1, or file:///tmp/x. ",
            ),
        ] {
            let row: Vec<char> = text.chars().cycle().take(cols).collect();
            let area = format!("term_links_{name}");
            bench(&area, "current", cols, || {
                black_box(links_in(black_box(&row)));
            });
            bench(&area, "plus_lowercase_copy", cols, || {
                black_box(links_lowercase_copy(black_box(&row)));
            });
            more_links(&area, &row);
            bench(&area, "scheme_colon_prefilter", cols, || {
                if row.windows(3).any(|w| w == [':', '/', '/']) {
                    black_box(links_in(black_box(&row)));
                }
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_suggest() {
    for count in [100, 4_000] {
        let commands: Vec<(String, u64)> = (0..count)
            .map(|i| {
                (
                    format!("git commit -m change-{i} --no-verify"),
                    (i % 17) as u64 + 1,
                )
            })
            .collect();
        let mut trie = Trie::default();
        let mut sorted = BTreeMap::new();
        for (seq, (text, uses)) in commands.iter().enumerate() {
            trie.add(text, *uses, seq as u64);
            sorted.insert(text.clone(), (*uses, seq));
        }
        for (name, prefix) in [("short", "g"), ("long", "git commit -m change-9")] {
            let area = format!("term_suggest_{name}");
            more_suggest(&area, &commands, &trie, prefix);
            bench(&area, "current_trie", count, || {
                black_box(trie.best_extension(black_box(prefix)));
            });
            bench(&area, "linear_scan", count, || {
                black_box(
                    commands
                        .iter()
                        .filter(|(t, _)| t.len() > prefix.len() && t.starts_with(prefix))
                        .max_by_key(|(_, uses)| *uses),
                );
            });
            bench(&area, "btree_range", count, || {
                black_box(
                    sorted
                        .range::<str, _>((Bound::Included(prefix), Bound::Unbounded))
                        .take_while(|(t, _)| t.starts_with(prefix))
                        .max_by_key(|(_, rank)| **rank),
                );
            });
        }
    }
}

/// Every stored line and the cursor: what two feeding strategies must agree on.
fn snapshot(screen: &Screen) -> (Vec<Option<Line>>, (usize, usize)) {
    let lines = (0..screen.total_lines())
        .map(|i| screen.line_abs(i).map(Cow::into_owned))
        .collect();
    (lines, screen.cursor())
}

enum Op {
    Print(char),
    Ascii(Vec<u8>),
    Execute(u8),
    Csi(Option<u8>, Vec<Vec<u16>>, Vec<u8>, u8),
    Esc(Vec<u8>, u8),
    Osc(Vec<Vec<u8>>),
}

#[derive(Default)]
struct Record(Vec<Op>);

impl Perform for Record {
    fn print(&mut self, c: char) {
        self.0.push(Op::Print(c));
    }
    fn print_ascii(&mut self, bytes: &[u8]) {
        self.0.push(Op::Ascii(bytes.to_vec()));
    }
    fn execute(&mut self, byte: u8) {
        self.0.push(Op::Execute(byte));
    }
    fn csi(&mut self, prefix: Option<u8>, params: &[Vec<u16>], inter: &[u8], action: u8) {
        self.0
            .push(Op::Csi(prefix, params.to_vec(), inter.to_vec(), action));
    }
    fn esc(&mut self, inter: &[u8], final_byte: u8) {
        self.0.push(Op::Esc(inter.to_vec(), final_byte));
    }
    fn osc(&mut self, segments: &[Vec<u8>]) {
        self.0.push(Op::Osc(segments.to_vec()));
    }
}

/// Forwards every call through a trait object.
struct Dynamic<'a>(&'a mut dyn Perform);

impl Perform for Dynamic<'_> {
    fn print(&mut self, c: char) {
        self.0.print(c);
    }
    fn print_ascii(&mut self, bytes: &[u8]) {
        self.0.print_ascii(bytes);
    }
    fn execute(&mut self, byte: u8) {
        self.0.execute(byte);
    }
    fn csi(&mut self, prefix: Option<u8>, params: &[Vec<u16>], inter: &[u8], action: u8) {
        self.0.csi(prefix, params, inter, action);
    }
    fn esc(&mut self, inter: &[u8], final_byte: u8) {
        self.0.esc(inter, final_byte);
    }
    fn osc(&mut self, segments: &[Vec<u8>]) {
        self.0.osc(segments);
    }
}

type Feed = fn(&mut Parser, &mut Screen, &[u8]);

fn more_feeds(area: &str, scale: usize, data: &[u8]) {
    let feeds: [(&str, Feed); 5] = [
        ("line_at_a_time", |parser, screen, data| {
            for part in data.split_inclusive(|&b| b == b'\n') {
                parser.advance(part, screen);
            }
        }),
        ("split_on_escape", |parser, screen, data| {
            for part in data.split_inclusive(|&b| b == 0x1b) {
                parser.advance(part, screen);
            }
        }),
        ("copied_buffer", |parser, screen, data| {
            parser.advance(&black_box(data.to_vec()), screen);
        }),
        ("dyn_dispatch", |parser, screen, data| {
            parser.advance(data, &mut Dynamic(screen));
        }),
        ("record_then_replay", |parser, screen, data| {
            let mut record = Record::default();
            parser.advance(data, &mut record);
            for op in &record.0 {
                match op {
                    Op::Print(c) => screen.print(*c),
                    Op::Ascii(bytes) => screen.print_ascii(bytes),
                    Op::Execute(byte) => screen.execute(*byte),
                    Op::Csi(prefix, params, inter, action) => {
                        screen.csi(*prefix, params, inter, *action);
                    }
                    Op::Esc(inter, final_byte) => screen.esc(inter, *final_byte),
                    Op::Osc(segments) => screen.osc(segments),
                }
            }
        }),
    ];
    let mut reference = Screen::new(200, 50, 1000);
    Parser::new().advance(data, &mut reference);
    let expected = snapshot(&reference);
    for (name, feed) in feeds {
        let mut checked = Screen::new(200, 50, 1000);
        feed(&mut Parser::new(), &mut checked, data);
        assert!(snapshot(&checked) == expected, "{name}");
        let mut parser = Parser::new();
        let mut screen = Screen::new(200, 50, 1000);
        bench(area, name, scale, || {
            screen.begin_batch();
            feed(&mut parser, &mut screen, black_box(data));
        });
    }
}

/// Checks a repaint strategy against `grid_runs` for a few frames, then times it.
fn paint<T>(
    name: &str,
    (cols, rows): (usize, usize),
    mut frame: impl FnMut(&mut Screen) -> T,
    runs_of: impl Fn(&T) -> Vec<Vec<Run>>,
) {
    let palette = builtin_themes()[0].palette.clone();
    let options = options();
    for (area, input) in [
        ("term_echo_repaint", ["x\x08", "y\x08"]),
        (
            "term_scroll_repaint",
            ["one more line\r\n", "and another\r\n"],
        ),
    ] {
        let (mut parser, mut screen) = filled(cols, rows);
        for turn in 0..4 {
            parser.advance(input[turn & 1].as_bytes(), &mut screen);
            let out = frame(&mut screen);
            assert_eq!(
                runs_of(&out),
                grid_runs(&screen, &palette, &options),
                "{name}"
            );
        }
        let mut turn = 0;
        bench(area, name, cols * rows, || {
            turn ^= 1;
            parser.advance(input[turn].as_bytes(), &mut screen);
            black_box(frame(&mut screen));
        });
    }
}

fn to_vecs(rows: &[Arc<[Run]>]) -> Vec<Vec<Run>> {
    rows.iter().map(|row| row.to_vec()).collect()
}

fn more_paints(cols: usize, rows: usize) {
    let size = (cols, rows);
    let palette = builtin_themes()[0].palette.clone();
    let options = options();
    paint(
        "arc_rows_from_grid_runs",
        size,
        |screen| {
            grid_runs(screen, &palette, &options)
                .into_iter()
                .map(Arc::from)
                .collect::<Vec<Arc<[Run]>>>()
        },
        |out| to_vecs(out),
    );
    let mut kept: Vec<Arc<[Run]>> = Vec::new();
    paint(
        "diff_keep_previous_arcs",
        size,
        |screen| {
            let fresh = grid_runs(screen, &palette, &options);
            kept = fresh
                .into_iter()
                .enumerate()
                .map(|(i, row)| match kept.get(i) {
                    Some(old) if old[..] == row[..] => Arc::clone(old),
                    _ => Arc::from(row),
                })
                .collect();
            kept.clone()
        },
        |out| to_vecs(out),
    );
    paint(
        "flat_runs_with_ends",
        size,
        |screen| {
            let mut flat = Vec::new();
            let mut ends = Vec::new();
            for mut row in grid_runs(screen, &palette, &options) {
                flat.append(&mut row);
                ends.push(flat.len());
            }
            (flat, ends)
        },
        |(flat, ends)| {
            let mut start = 0;
            ends.iter()
                .map(|&end| {
                    let row = flat[start..end].to_vec();
                    start = end;
                    row
                })
                .collect()
        },
    );
    let mut cache = RunCache::default();
    paint(
        "cache_then_owned_copy",
        size,
        |screen| to_vecs(cache.update(screen, &palette, &options)),
        Clone::clone,
    );
    let mut cache = RunCache::default();
    let mut previous: Vec<Arc<[Run]>> = Vec::new();
    paint(
        "cache_with_changed_row_list",
        size,
        |screen| {
            let now = cache.update(screen, &palette, &options).to_vec();
            let changed: Vec<usize> = (0..now.len())
                .filter(|&i| previous.get(i).is_none_or(|old| !Arc::ptr_eq(old, &now[i])))
                .collect();
            previous.clone_from(&now);
            (now, changed)
        },
        |(now, _)| to_vecs(now),
    );
    let underline = GridOptions {
        cursor_shape: crate::screen::CursorShape::Underline,
        ..options.clone()
    };
    let mut cache = RunCache::default();
    paint(
        "cache_cursor_shape_flip",
        size,
        |screen| {
            cache.update(screen, &palette, &underline);
            cache.update(screen, &palette, &options).to_vec()
        },
        |out| to_vecs(out),
    );
    let mut other = palette.clone();
    other.foreground ^= 1;
    let mut cache = RunCache::default();
    paint(
        "cache_theme_flip",
        size,
        |screen| {
            cache.update(screen, &other, &options);
            cache.update(screen, &palette, &options).to_vec()
        },
        |out| to_vecs(out),
    );
    let mut cache = RunCache::default();
    paint(
        "cache_and_full_rebuild_compare",
        size,
        |screen| {
            let full = grid_runs(screen, &palette, &options);
            let cached = cache.update(screen, &palette, &options);
            black_box(cached.iter().zip(&full).all(|(a, b)| a[..] == b[..]));
            full
        },
        Clone::clone,
    );
}

fn kmp(hay: &[char], needle: &[char], fail: &[usize], mut hit: impl FnMut(usize)) {
    let mut matched = 0;
    for (i, &c) in hay.iter().enumerate() {
        while matched > 0 && needle[matched] != c {
            matched = fail[matched - 1];
        }
        if needle[matched] == c {
            matched += 1;
        }
        if matched == needle.len() {
            hit(i + 1 - matched);
            matched = 0;
        }
    }
}

fn hit(line: usize, col: usize) -> Match {
    Match { line, col, len: 6 }
}

fn check_search(
    name: &str,
    history: usize,
    expected: &[Match],
    mut run: impl FnMut() -> Vec<Match>,
) {
    assert!(run() == expected, "{name}");
    bench("term_search", name, history, || {
        black_box(run());
    });
}

fn more_search(history: usize, screen: &Screen, lines: &[Vec<char>]) {
    const NEEDLE: &str = "crates";
    let needle: Vec<char> = NEEDLE.chars().collect();
    let expected = find_in(lines, NEEDLE, false);
    let fold = |line: &[char]| -> Vec<char> { line.iter().map(char::to_ascii_lowercase).collect() };
    check_search("char_windows", history, &expected, || {
        let mut out = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let folded = fold(line);
            let mut col = 0;
            while col + needle.len() <= folded.len() {
                if folded[col..col + needle.len()] == needle[..] {
                    out.push(hit(i, col));
                    col += needle.len();
                } else {
                    col += 1;
                }
            }
        }
        out
    });
    check_search("string_match_indices", history, &expected, || {
        let mut out = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let text: String = line.iter().map(char::to_ascii_lowercase).collect();
            out.extend(text.match_indices(NEEDLE).map(|(col, _)| hit(i, col)));
        }
        out
    });
    let bytes: Vec<Vec<u8>> = lines
        .iter()
        .map(|l| l.iter().map(|&c| c as u8).collect())
        .collect();
    check_search("byte_horspool", history, &expected, || {
        let pattern = NEEDLE.as_bytes();
        let n = pattern.len();
        let mut skip = [n; 256];
        for (i, &b) in pattern[..n - 1].iter().enumerate() {
            skip[usize::from(b)] = n - 1 - i;
        }
        let mut out = Vec::new();
        for (i, line) in bytes.iter().enumerate() {
            let mut col = 0;
            while col + n <= line.len() {
                if line[col..col + n].eq_ignore_ascii_case(pattern) {
                    out.push(hit(i, col));
                    col += n;
                } else {
                    col += skip[usize::from(line[col + n - 1].to_ascii_lowercase())];
                }
            }
        }
        out
    });
    check_search("kmp", history, &expected, || {
        let mut fail = vec![0; needle.len()];
        let mut k = 0;
        for i in 1..needle.len() {
            while k > 0 && needle[i] != needle[k] {
                k = fail[k - 1];
            }
            if needle[i] == needle[k] {
                k += 1;
            }
            fail[i] = k;
        }
        let mut out = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            kmp(&fold(line), &needle, &fail, |col| out.push(hit(i, col)));
        }
        out
    });
    check_search("joined_haystack", history, &expected, || {
        let mut all = String::new();
        let mut starts = Vec::with_capacity(lines.len());
        for line in lines {
            starts.push(all.len());
            all.extend(line.iter().map(char::to_ascii_lowercase));
            all.push('\n');
        }
        all.match_indices(NEEDLE)
            .map(|(at, _)| {
                let line = starts.partition_point(|&start| start <= at) - 1;
                hit(line, at - starts[line])
            })
            .collect()
    });
    check_search("shift_and", history, &expected, || {
        let mut masks = [0_u64; 128];
        for (i, &c) in needle.iter().enumerate() {
            masks[c as usize] |= 1 << i;
        }
        let done = 1_u64 << (needle.len() - 1);
        let mut out = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let mut state = 0_u64;
            for (col, c) in line.iter().enumerate() {
                let c = c.to_ascii_lowercase() as usize;
                state = ((state << 1) | 1) & masks.get(c).copied().unwrap_or(0);
                if state & done != 0 {
                    out.push(hit(i, col + 1 - needle.len()));
                    state = 0;
                }
            }
        }
        out
    });
    check_search("decode_into_reused_line", history, &expected, || {
        let mut out = Vec::new();
        let mut line = Line::new();
        let mut folded = String::new();
        for i in 0..screen.total_lines() {
            if screen.line_abs_into(i, &mut line) {
                folded.clear();
                folded.extend(line.iter().map(|cell| cell.ch.to_ascii_lowercase()));
                out.extend(folded.match_indices(NEEDLE).map(|(col, _)| hit(i, col)));
            }
        }
        out
    });
}

fn check_width(area: &str, name: &str, text: &[char], mut run: impl FnMut() -> usize) {
    let expected: usize = text.iter().map(|&c| char_width(c)).sum();
    assert_eq!(run(), expected, "{name}");
    bench(area, name, text.len(), || {
        black_box(run());
    });
}

fn more_widths(area: &str, text: &[char], table: &[u8]) {
    let wide = |c: char| {
        table
            .get(c as usize)
            .map_or_else(|| char_width(c), |&w| usize::from(w))
    };
    check_width(area, "ascii_fast_branch", text, || {
        text.iter()
            .map(|&c| {
                if (' '..='~').contains(&c) {
                    1
                } else {
                    char_width(c)
                }
            })
            .sum()
    });
    check_width(area, "run_length", text, || {
        text.chunk_by(|a, b| a == b)
            .map(|run| char_width(run[0]) * run.len())
            .sum()
    });
    let mut memo = HashMap::new();
    check_width(area, "hashmap_memo", text, || {
        text.iter()
            .map(|&c| *memo.entry(c).or_insert_with(|| char_width(c)))
            .sum()
    });
    let mut tree = BTreeMap::new();
    check_width(area, "btreemap_memo", text, || {
        text.iter()
            .map(|&c| *tree.entry(c).or_insert_with(|| char_width(c)))
            .sum()
    });
    let mut direct = [('\0', char_width('\0')); 64];
    check_width(area, "direct_mapped_cache", text, || {
        text.iter()
            .map(|&c| {
                let slot = &mut direct[c as usize % 64];
                if slot.0 != c {
                    *slot = (c, char_width(c));
                }
                slot.1
            })
            .sum()
    });
    let mut ranges: Vec<(usize, u8)> = Vec::new();
    for (i, &w) in table.iter().enumerate() {
        if ranges.last().is_none_or(|&(_, last)| last != w) {
            ranges.push((i, w));
        }
    }
    check_width(area, "range_binary_search", text, || {
        text.iter()
            .map(|&c| {
                if (c as usize) < table.len() {
                    let at = ranges.partition_point(|&(start, _)| start <= c as usize);
                    usize::from(ranges[at - 1].1)
                } else {
                    char_width(c)
                }
            })
            .sum()
    });
    let mut pages: Vec<&[u8]> = Vec::new();
    let mut index = Vec::new();
    for page in table.chunks(256) {
        let at = pages.iter().position(|p| *p == page).unwrap_or_else(|| {
            pages.push(page);
            pages.len() - 1
        });
        index.push(at);
    }
    check_width(area, "two_level_pages", text, || {
        text.iter()
            .map(|&c| match index.get(c as usize >> 8) {
                Some(&page) => usize::from(pages[page][c as usize & 255]),
                None => char_width(c),
            })
            .sum()
    });
    check_width(area, "ascii_chunks_of_8", text, || {
        text.chunks(8)
            .map(|chunk| {
                if chunk.iter().all(|c| (' '..='~').contains(c)) {
                    chunk.len()
                } else {
                    chunk.iter().map(|&c| wide(c)).sum()
                }
            })
            .sum()
    });
}

fn check_links(area: &str, name: &str, row: &[char], mut run: impl FnMut() -> Vec<Link>) {
    assert_eq!(run(), links_in(row), "{name}");
    bench(area, name, row.len(), || {
        black_box(run());
    });
}

/// `links_in` of `row[from..to]`, with the ranges moved back to row columns.
fn links_at(row: &[char], from: usize, to: usize) -> impl Iterator<Item = Link> {
    links_in(&row[from..to]).into_iter().map(move |link| Link {
        start: link.start + from,
        end: link.end + from,
    })
}

fn separator(c: &char) -> bool {
    c.is_whitespace() || matches!(c, '\0' | '<' | '>' | '"' | '`')
}

fn tokens(row: &[char], needs_colon: bool) -> Vec<Link> {
    let mut out = Vec::new();
    let mut from = 0;
    for token in row.split(separator) {
        if !needs_colon || token.contains(&':') {
            out.extend(links_at(row, from, from + token.len()));
        }
        from += token.len() + 1;
    }
    out
}

fn more_links(area: &str, row: &[char]) {
    let whole = |wanted: bool| if wanted { links_in(row) } else { Vec::new() };
    check_links(area, "scheme_letter_prefilter", row, || {
        whole(row.iter().any(|&c| matches!(c, 'h' | 'f' | 'H' | 'F')))
    });
    check_links(area, "colon_prefilter", row, || whole(row.contains(&':')));
    check_links(area, "slash_pair_prefilter", row, || {
        whole(row.windows(2).any(|w| w == ['/', '/']))
    });
    check_links(area, "no_colon_gate", row, || crate::links::scan_links(row));
    check_links(area, "per_token", row, || tokens(row, false));
    check_links(area, "per_token_with_colon", row, || tokens(row, true));
    check_links(area, "from_first_scheme_letter", row, || {
        row.iter()
            .position(|&c| matches!(c, 'h' | 'f' | 'H' | 'F'))
            .map_or_else(Vec::new, |at| {
                links_at(row, at.saturating_sub(1), row.len()).collect()
            })
    });
    check_links(area, "colon_anchored", row, || {
        let mut out: Vec<Link> = Vec::new();
        for (colon, _) in row.iter().enumerate().filter(|&(_, &c)| c == ':') {
            if out.last().is_some_and(|link| colon < link.end) {
                continue;
            }
            // The longest scheme is five letters; one more cell keeps the boundary test.
            let from = colon.saturating_sub(6);
            let to = row[colon..]
                .iter()
                .position(separator)
                .map_or(row.len(), |n| colon + n);
            let done = out.last().map_or(0, |link| link.end);
            out.extend(
                links_at(row, from, to)
                    .filter(|link| link.start >= done && (link.start..link.end).contains(&colon)),
            );
        }
        out
    });
    let mut memo: HashMap<Vec<char>, Vec<Link>> = HashMap::new();
    check_links(area, "memo_by_row", row, || {
        if let Some(found) = memo.get(row) {
            found.clone()
        } else {
            let found = links_in(row);
            memo.insert(row.to_vec(), found.clone());
            found
        }
    });
}

fn check_suggest<'a>(
    area: &str,
    name: &str,
    count: usize,
    expected: Option<&str>,
    mut run: impl FnMut() -> Option<&'a str>,
) {
    assert_eq!(run(), expected, "{name}");
    bench(area, name, count, || {
        black_box(run());
    });
}

fn more_suggest(area: &str, commands: &[(String, u64)], trie: &Trie, prefix: &str) {
    let count = commands.len();
    let expected = trie.best_extension(prefix);
    let extends = |t: &str| t.len() > prefix.len() && t.starts_with(prefix);
    // Rank is (uses, sequence): the sequence of a command is its index.
    let ranked = || {
        commands
            .iter()
            .enumerate()
            .map(|(seq, (text, uses))| ((*uses, seq), text.as_str()))
    };
    check_suggest(area, "reverse_fold", count, expected, || {
        let mut best: Option<(u64, &str)> = None;
        for (text, uses) in commands.iter().rev() {
            if best.is_none_or(|(u, _)| *uses > u) && extends(text) {
                best = Some((*uses, text));
            }
        }
        best.map(|(_, text)| text)
    });
    let mut by_rank: Vec<((u64, usize), &str)> = ranked().collect();
    by_rank.sort_unstable_by(|a, b| b.cmp(a));
    check_suggest(area, "rank_sorted_first_match", count, expected, || {
        by_rank.iter().find(|(_, t)| extends(t)).map(|&(_, t)| t)
    });
    let mut by_text: Vec<(&str, (u64, usize))> = ranked().map(|(rank, t)| (t, rank)).collect();
    by_text.sort_unstable();
    check_suggest(area, "sorted_vec_binary_search", count, expected, || {
        let from = by_text.partition_point(|(t, _)| *t <= prefix);
        by_text[from..]
            .iter()
            .take_while(|(t, _)| t.starts_with(prefix))
            .max_by_key(|(_, rank)| *rank)
            .map(|&(t, _)| t)
    });
    let mut index: HashMap<&str, ((u64, usize), &str)> = HashMap::new();
    for (rank, text) in ranked() {
        for (end, _) in text.char_indices().skip(1) {
            let slot = index.entry(&text[..end]).or_insert((rank, text));
            if rank > slot.0 {
                *slot = (rank, text);
            }
        }
    }
    check_suggest(area, "prefix_hashmap", count, expected, || {
        index.get(prefix).map(|&(_, t)| t)
    });
    check_suggest(area, "collect_then_sort", count, expected, || {
        let mut found: Vec<((u64, usize), &str)> = ranked().filter(|(_, t)| extends(t)).collect();
        found.sort_unstable();
        found.last().map(|&(_, t)| t)
    });
    check_suggest(area, "binary_heap", count, expected, || {
        ranked()
            .filter(|(_, t)| extends(t))
            .collect::<BinaryHeap<_>>()
            .peek()
            .map(|&(_, t)| t)
    });
    check_suggest(area, "scoped_threads", count, expected, || {
        std::thread::scope(|scope| {
            let parts: Vec<_> = commands
                .chunks(count.div_ceil(4))
                .enumerate()
                .map(|(part, chunk)| {
                    let base = part * count.div_ceil(4);
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .enumerate()
                            .filter(|(_, (t, _))| t.len() > prefix.len() && t.starts_with(prefix))
                            .map(|(i, (t, uses))| ((*uses, base + i), t.as_str()))
                            .max()
                    })
                })
                .collect();
            parts
                .into_iter()
                .filter_map(|p| p.join().ok().flatten())
                .max()
                .map(|(_, t)| t)
        })
    });
}

type ModsParse = fn(&[String]) -> Mods;

fn mods_current(n: &[String]) -> Mods {
    Mods::from_names(n)
}

fn mods_any(n: &[String]) -> Mods {
    let has = |w: &str| n.iter().any(|x| x.eq_ignore_ascii_case(w));
    Mods {
        shift: has("shift"),
        alt: has("alt") || has("mod1"),
        ctrl: has("ctrl") || has("control"),
    }
}

fn mods_fold(n: &[String]) -> Mods {
    n.iter().fold(Mods::default(), |m, x| {
        let one = Mods::from_names(std::iter::once(x));
        Mods {
            shift: m.shift | one.shift,
            alt: m.alt | one.alt,
            ctrl: m.ctrl | one.ctrl,
        }
    })
}

fn mods_table(n: &[String]) -> Mods {
    const TABLE: [(&str, usize); 5] = [
        ("shift", 0),
        ("alt", 1),
        ("mod1", 1),
        ("ctrl", 2),
        ("control", 2),
    ];
    let mut set = [false; 3];
    for x in n {
        if let Some(&(_, i)) = TABLE.iter().find(|(w, _)| x.eq_ignore_ascii_case(w)) {
            set[i] = true;
        }
    }
    Mods {
        shift: set[0],
        alt: set[1],
        ctrl: set[2],
    }
}

fn mods_bits(n: &[String]) -> Mods {
    let mut bits = 0_u8;
    for x in n {
        let is = |w: &str| x.eq_ignore_ascii_case(w);
        bits |= u8::from(is("shift"));
        bits |= u8::from(is("alt") || is("mod1")) << 1;
        bits |= u8::from(is("ctrl") || is("control")) << 2;
    }
    Mods {
        shift: bits & 1 != 0,
        alt: bits & 2 != 0,
        ctrl: bits & 4 != 0,
    }
}

fn mods_length(n: &[String]) -> Mods {
    let mut mods = Mods::default();
    for x in n {
        match x.len() {
            3 if x.eq_ignore_ascii_case("alt") => mods.alt = true,
            4 if x.eq_ignore_ascii_case("mod1") => mods.alt = true,
            4 if x.eq_ignore_ascii_case("ctrl") => mods.ctrl = true,
            5 if x.eq_ignore_ascii_case("shift") => mods.shift = true,
            7 if x.eq_ignore_ascii_case("control") => mods.ctrl = true,
            _ => {}
        }
    }
    mods
}

fn mods_stack(n: &[String]) -> Mods {
    let mut mods = Mods::default();
    for x in n {
        let mut buf = [0_u8; 7];
        let Some(low) = buf.get_mut(..x.len()) else {
            continue;
        };
        low.copy_from_slice(x.as_bytes());
        low.make_ascii_lowercase();
        match &*low {
            b"shift" => mods.shift = true,
            b"alt" | b"mod1" => mods.alt = true,
            b"ctrl" | b"control" => mods.ctrl = true,
            _ => {}
        }
    }
    mods
}

fn mods_first_byte(n: &[String]) -> Mods {
    let mut mods = Mods::default();
    for x in n {
        let is = |w: &str| x.eq_ignore_ascii_case(w);
        match x.bytes().next().map(|b| b.to_ascii_lowercase()) {
            Some(b's') => mods.shift |= is("shift"),
            Some(b'a') => mods.alt |= is("alt"),
            Some(b'm') => mods.alt |= is("mod1"),
            Some(b'c') => mods.ctrl |= is("ctrl") || is("control"),
            _ => {}
        }
    }
    mods
}

fn mods_reversed(n: &[String]) -> Mods {
    Mods::from_names(n.iter().rev())
}

fn mods_exact_first(n: &[String]) -> Mods {
    let mut mods = Mods::default();
    for x in n {
        match x.as_str() {
            "Shift" => mods.shift = true,
            "Alt" | "Mod1" => mods.alt = true,
            "Control" | "Ctrl" => mods.ctrl = true,
            _ => {
                let one = Mods::from_names(std::iter::once(x));
                mods.shift |= one.shift;
                mods.alt |= one.alt;
                mods.ctrl |= one.ctrl;
            }
        }
    }
    mods
}

#[test]
#[ignore = "benchmark"]
fn bench_key_mods_variants() {
    let variants: [(&str, ModsParse); 11] = [
        ("current", mods_current),
        ("any", mods_any),
        ("fold", mods_fold),
        ("table", mods_table),
        ("bits", mods_bits),
        ("length", mods_length),
        ("stack_lowercase", mods_stack),
        ("first_byte", mods_first_byte),
        ("reversed", mods_reversed),
        ("exact_first", mods_exact_first),
        ("heap_lowercase", mods_lowercase),
    ];
    let names = vec!["Shift".to_owned(), "Control".to_owned()];
    let mixed: Vec<String> = ["MOD1", "cTrL", "shift", "Super", "", "Hyperkeys"]
        .map(str::to_owned)
        .to_vec();
    for (name, run) in variants {
        for input in [&names, &mixed] {
            assert_eq!(run(input), mods_current(input), "{name}");
        }
        bench("term_key_mods", name, names.len(), || {
            black_box(run(black_box(&names)));
        });
    }
}

struct Idle {
    screen: Screen,
    caches: [RunCache; 2],
    kept: Vec<crate::view::Row>,
    turn: usize,
}

type IdlePaint = fn(&mut Idle, &crate::themes::Palette, &GridOptions) -> Vec<crate::view::Row>;

fn idle_update(
    i: &mut Idle,
    at: usize,
    p: &crate::themes::Palette,
    o: &GridOptions,
) -> Vec<crate::view::Row> {
    i.caches[at].update(&mut i.screen, p, o).to_vec()
}

fn idle_current(
    i: &mut Idle,
    p: &crate::themes::Palette,
    o: &GridOptions,
) -> Vec<crate::view::Row> {
    idle_update(i, 0, p, o)
}

fn idle_new_cache(
    i: &mut Idle,
    p: &crate::themes::Palette,
    o: &GridOptions,
) -> Vec<crate::view::Row> {
    i.caches[0] = RunCache::default();
    idle_update(i, 0, p, o)
}

fn idle_grid_runs(
    i: &mut Idle,
    p: &crate::themes::Palette,
    o: &GridOptions,
) -> Vec<crate::view::Row> {
    grid_runs(&i.screen, p, o)
        .into_iter()
        .map(Into::into)
        .collect()
}

fn idle_twice(i: &mut Idle, p: &crate::themes::Palette, o: &GridOptions) -> Vec<crate::view::Row> {
    idle_update(i, 0, p, o);
    idle_update(i, 0, p, o)
}

fn idle_double_buffer(
    i: &mut Idle,
    p: &crate::themes::Palette,
    o: &GridOptions,
) -> Vec<crate::view::Row> {
    i.turn ^= 1;
    idle_update(i, i.turn, p, o)
}

fn idle_cursor_toggle(
    i: &mut Idle,
    p: &crate::themes::Palette,
    o: &GridOptions,
) -> Vec<crate::view::Row> {
    let mut hidden = options();
    hidden.cursor = false;
    idle_update(i, 0, p, &hidden);
    idle_update(i, 0, p, o)
}

fn idle_shape_toggle(
    i: &mut Idle,
    p: &crate::themes::Palette,
    o: &GridOptions,
) -> Vec<crate::view::Row> {
    let mut bar = options();
    bar.cursor_shape = crate::screen::CursorShape::Bar;
    idle_update(i, 0, p, &bar);
    idle_update(i, 0, p, o)
}

fn idle_selection_toggle(
    i: &mut Idle,
    p: &crate::themes::Palette,
    o: &GridOptions,
) -> Vec<crate::view::Row> {
    let mut selected = options();
    selected.selection = Some(crate::view::Span::normalised((0, 0), (0, 3)));
    idle_update(i, 0, p, &selected);
    idle_update(i, 0, p, o)
}

fn idle_scrolled_back(
    i: &mut Idle,
    p: &crate::themes::Palette,
    o: &GridOptions,
) -> Vec<crate::view::Row> {
    let mut back = options();
    back.view_offset = 1;
    idle_update(i, 0, p, &back);
    idle_update(i, 0, p, o)
}

fn idle_retained(
    i: &mut Idle,
    p: &crate::themes::Palette,
    o: &GridOptions,
) -> Vec<crate::view::Row> {
    if i.kept.is_empty() {
        i.kept = idle_update(i, 0, p, o);
    }
    i.kept.clone()
}

#[test]
#[ignore = "benchmark"]
fn bench_idle_repaint_variants() {
    let variants: [(&str, IdlePaint); 10] = [
        ("current", idle_current),
        ("new_cache", idle_new_cache),
        ("grid_runs", idle_grid_runs),
        ("update_twice", idle_twice),
        ("double_buffer", idle_double_buffer),
        ("cursor_toggle", idle_cursor_toggle),
        ("shape_toggle", idle_shape_toggle),
        ("selection_toggle", idle_selection_toggle),
        ("scrolled_back", idle_scrolled_back),
        ("retained", idle_retained),
    ];
    let palette = builtin_themes()[0].palette.clone();
    let options = options();
    for (cols, rows) in [(80, 24), (320, 90)] {
        let cells = cols * rows;
        let (_, screen) = filled(cols, rows);
        let expected: Vec<crate::view::Row> = grid_runs(&screen, &palette, &options)
            .into_iter()
            .map(Into::into)
            .collect();
        for (name, run) in variants {
            let (_, screen) = filled(cols, rows);
            let mut idle = Idle {
                screen,
                caches: [RunCache::default(), RunCache::default()],
                kept: Vec::new(),
                turn: 0,
            };
            for _ in 0..2 {
                assert_eq!(run(&mut idle, &palette, &options), expected, "{name}");
            }
            bench("term_idle_repaint", name, cells, || {
                black_box(run(&mut idle, &palette, &options));
            });
        }
    }
}
