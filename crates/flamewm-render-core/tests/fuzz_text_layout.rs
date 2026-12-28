//! Seeded fuzz for text layout and caret measurement on odd input.
//!
//! Every case is generated from one xorshift64 seed, so a failure names a reproducible case. The
//! test asserts that nothing panics and that every produced width and height is finite.

use flamewm_render_core::glyphs::caret_positions;
use flamewm_render_core::text_layout::{layout_styled, layout_styled_in};
use flamewm_render_core::{TextOverflow, TextWrap};

const SEED: u64 = 0x5EED_F1A4_2026_1227;
const CASES: usize = 20_000;

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next_u64() % bound as u64) as usize
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

/// Characters chosen to stress layout: separators, line breaks (including a lone CR), combining
/// marks, right-to-left letters, a zero-width no-break space, an emoji and wide CJK glyphs.
const ALPHABET: &[char] = &[
    'a',
    'e',
    'W',
    'i',
    'm',
    '0',
    ' ',
    ' ',
    ' ',
    '\t',
    '\n',
    '\r',
    '\u{0301}',
    '\u{05D0}',
    '\u{0628}',
    '\u{FEFF}',
    '\u{1F600}',
    '\u{4E2D}',
    '-',
    '\u{00A0}',
];

const WIDTHS: &[f32] = &[
    f32::NAN,
    f32::INFINITY,
    f32::NEG_INFINITY,
    -1.0,
    0.0,
    0.5,
    1.0,
    40.0,
    80.0,
    300.0,
    1000.0,
    1.0e6,
];

const SIZES: &[f32] = &[f32::NAN, f32::INFINITY, -4.0, 0.0, 1.0, 13.0, 64.0, 1.0e6];

fn random_text(rng: &mut Rng, max_chars: usize) -> String {
    let len = rng.below(max_chars + 1);
    (0..len).map(|_| rng.pick(ALPHABET)).collect()
}

fn assert_finite(layout: &flamewm_render_core::TextLayout, case: usize) {
    assert!(
        layout.width.is_finite(),
        "case {case}: width {}",
        layout.width
    );
    assert!(
        layout.height.is_finite(),
        "case {case}: height {}",
        layout.height
    );
    for line in &layout.lines {
        assert!(
            line.width.is_finite(),
            "case {case}: line width {}",
            line.width
        );
    }
}

#[test]
fn text_layout_survives_seeded_odd_input() {
    let mut rng = Rng(SEED);
    for case in 0..CASES {
        // Most cases are short; one in 64 is a long paragraph, and one in 4096 is 1 MB.
        let max_chars = match case % 4096 {
            0 => 1 << 20,
            _ if case % 64 == 0 => 4_000,
            _ => 120,
        };
        let text = random_text(&mut rng, max_chars);
        let width = rng.pick(WIDTHS);
        let size = if text.chars().count() > 64 {
            rng.pick(&SIZES[..6])
        } else {
            rng.pick(SIZES)
        };
        let wrap = rng.pick(&[TextWrap::NoWrap, TextWrap::Wrap]);
        let break_anywhere = rng.below(2) == 1;
        let overflow = rng.pick(&[TextOverflow::Clip, TextOverflow::Ellipsis]);
        let family = if rng.below(4) == 0 {
            Some("fuzz-missing-face")
        } else {
            None
        };
        let weight = rng.pick(&[0u16, 400, 700, 900, u16::MAX]);

        let layout = layout_styled_in(
            family,
            &text,
            size,
            weight,
            width,
            wrap,
            break_anywhere,
            overflow,
        );
        assert_finite(&layout, case);

        let plain = layout_styled(&text, size, weight, width, wrap, break_anywhere, overflow);
        assert_finite(&plain, case);

        if case % 8 == 0 {
            if let Some(carets) = caret_positions(&text, size) {
                for caret in carets {
                    assert!(caret.is_finite(), "case {case}: caret {caret}");
                }
            }
        }
    }
}
