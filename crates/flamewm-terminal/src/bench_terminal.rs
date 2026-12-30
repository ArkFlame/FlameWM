//! Benchmarks of the terminal hot paths: output parsing, repaint, keystroke encoding, width lookup, search, link
//! detection and command suggestion. Variants live here; `current` calls production code.

use std::collections::BTreeMap;
use std::hint::black_box;
use std::ops::Bound;

use flamewm_ui_x11::{UiKeyEvent, UiKeyPhase};

use crate::keys::{self, Mods};
use crate::links::links_in;
use crate::parser::{Parser, Perform};
use crate::screen::{Screen, char_width};
use crate::search::{Search, find_in, line_chars};
use crate::suggest::Trie;
use crate::themes::builtin_themes;
use crate::view::{GridOptions, RunCache, grid_runs};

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
            sorted.insert(text.clone(), *uses);
        }
        for (name, prefix) in [("short", "g"), ("long", "git commit -m change-9")] {
            let area = format!("term_suggest_{name}");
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
                        .max_by_key(|(_, uses)| **uses),
                );
            });
        }
    }
}
