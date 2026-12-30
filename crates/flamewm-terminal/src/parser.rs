//! Byte-level VT/xterm state machine (ground, escape, CSI, OSC, ignored DCS/SOS/PM/APC strings, UTF-8 text).
//! The parser keeps its state across `advance` calls, so sequences split across PTY reads decode correctly.
//! Parameters are groups separated by `;`; `:` subparameters stay inside their group (for `38:2::r:g:b`).

/// Receives decoded input. The screen implements this; tests use a recording implementation.
pub trait Perform {
    fn print(&mut self, c: char);
    /// A whole run of printable ASCII bytes from the ground state, one cell per byte, in order. The default prints
    /// each byte; a performer that owns a grid overrides it to write a stretch of cells in one pass.
    fn print_ascii(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.print(char::from(byte));
        }
    }
    fn execute(&mut self, byte: u8);
    /// `prefix` is the private marker (`?`, `>`, `<`, `=`), `params` the `;` groups, `action` the final byte.
    fn csi(&mut self, prefix: Option<u8>, params: &[Vec<u16>], intermediates: &[u8], action: u8);
    fn esc(&mut self, intermediates: &[u8], final_byte: u8);
    fn osc(&mut self, segments: &[Vec<u8>]);
}

const OSC_LIMIT: usize = 4096;
/// Total payload bytes kept across all segments of one OSC. Without it the per-segment and segment-count caps
/// still allow about 16 MiB per sequence; excess bytes are dropped.
const OSC_TOTAL_LIMIT: usize = 4096;
/// `;`-separated parameter groups kept per CSI. A sequence with more is ignored at its final byte, as xterm does.
const MAX_CSI_GROUPS: usize = 32;
/// `:`-separated values kept per parameter group. Excess values mark the sequence overflowed.
const MAX_CSI_SUBPARAMS: usize = 8;
/// Intermediate bytes (0x20..=0x2f) kept per escape or CSI sequence. Excess marks the sequence overflowed.
const MAX_INTERMEDIATES: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    EscapeIntermediate,
    CsiEntry,
    CsiParam,
    CsiIntermediate,
    CsiIgnore,
    OscString,
    OscEscape,
    StringIgnore,
    StringIgnoreEscape,
}

#[derive(Debug)]
pub struct Parser {
    state: State,
    params: Vec<Vec<u16>>,
    /// Cleared `;` group allocations kept for the next sequence, so SGR-heavy output stops allocating per group.
    spare: Vec<Vec<u16>>,
    in_number: bool,
    intermediates: Vec<u8>,
    prefix: Option<u8>,
    /// Set when a group, value or intermediate was dropped for exceeding its cap; the sequence is then not dispatched.
    overflowed: bool,
    osc: Vec<Vec<u8>>,
    osc_spare: Vec<Vec<u8>>,
    /// Payload bytes kept so far in the current OSC, bounded by `OSC_TOTAL_LIMIT`.
    osc_bytes: usize,
    utf8: Vec<u8>,
    utf8_need: usize,
}

/// Bound on kept group allocations.
const SPARE_GROUPS: usize = MAX_CSI_GROUPS - 1;
const SPARE_OSC_SEGMENTS: usize = 8;

/// Printable ASCII (`0x20..=0x7e`).
const PRINTABLE_ASCII: [bool; 256] = {
    let mut table = [false; 256];
    let mut byte = 0x20;
    while byte <= 0x7e {
        table[byte] = true;
        byte += 1;
    }
    table
};
/// Bytes tested one at a time before the block scan, so the short runs between control sequences do not pay for a
/// whole block.
const SCALAR_HEAD: usize = 16;
/// Block width of the long-run scan; one block is a branch-free fold the compiler vectorises.
const SCAN_BLOCK: usize = 32;

/// Outside printable ASCII (`0x20..=0x7e`).
#[inline]
fn unprintable(byte: u8) -> bool {
    byte.wrapping_sub(0x20) > 0x5e
}

/// Length of the printable ASCII run at the start of `bytes`. The first bytes use one table load each, so
/// the short runs between control sequences pay nothing for the block scan; only long runs reach it.
#[inline]
pub(crate) fn printable_prefix(bytes: &[u8]) -> usize {
    let mut length = 0;
    for &byte in bytes.iter().take(SCALAR_HEAD) {
        if !PRINTABLE_ASCII[byte as usize] {
            return length;
        }
        length += 1;
    }
    if length == bytes.len() {
        return length;
    }
    length + printable_blocks(&bytes[length..])
}

/// Kept out of line so the short-run path above stays small.
#[inline(never)]
fn printable_blocks(tail: &[u8]) -> usize {
    let clean = tail
        .as_chunks::<SCAN_BLOCK>()
        .0
        .iter()
        .take_while(|block| {
            !block
                .iter()
                .fold(false, |bad, &byte| bad | unprintable(byte))
        })
        .count()
        * SCAN_BLOCK;
    let rest = &tail[clean..];
    clean
        + rest
            .iter()
            .position(|&byte| unprintable(byte))
            .unwrap_or(rest.len())
}

/// Byte length of the UTF-8 sequence that starts `bytes`, when `bytes` holds all of it. `None` for a continuation
/// byte, an overlong or out-of-range lead, or a sequence cut off by the end of the read.
fn whole_utf8_len(bytes: &[u8]) -> Option<usize> {
    let len = match *bytes.first()? {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    (bytes.len() >= len).then_some(len)
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: State::Ground,
            params: vec![Vec::new()],
            spare: Vec::new(),
            in_number: false,
            intermediates: Vec::new(),
            prefix: None,
            overflowed: false,
            osc: Vec::new(),
            osc_spare: Vec::new(),
            osc_bytes: 0,
            utf8: Vec::with_capacity(4),
            utf8_need: 0,
        }
    }

    pub fn advance(&mut self, bytes: &[u8], performer: &mut impl Perform) {
        let mut rest = bytes;
        while !rest.is_empty() {
            // Fast path: printable ASCII in the ground state is one character per byte and changes no state, which is
            // the bulk of ordinary output. Hand the whole run over in one call instead of running the state machine
            // per byte and dispatching per character.
            if self.state == State::Ground && self.utf8_need == 0 {
                let end = printable_prefix(rest);
                if end > 0 {
                    performer.print_ascii(&rest[..end]);
                    rest = &rest[end..];
                    continue;
                }
                // Complete multi-byte character in one read (box drawing, CJK, emoji, accented text): decode it
                // directly instead of running the byte state machine per byte. Only a whole, valid sequence takes
                // this path; overlong leads, surrogates, and sequences split across reads take the byte path, which
                // keeps its replacement-character and carry-over behaviour.
                if let Some(len) = whole_utf8_len(rest)
                    && let Ok(text) = std::str::from_utf8(&rest[..len])
                    && let Some(c) = text.chars().next()
                {
                    performer.print(c);
                    rest = &rest[len..];
                    continue;
                }
            }
            let byte = rest[0];
            rest = &rest[1..];
            self.byte(byte, performer);
        }
    }

    /// Keeps the first group's allocation and the extra `;` groups for the next sequence, so SGR-heavy output
    /// (`\x1b[1;31;4m`) does not allocate a `Vec` per parameter per sequence.
    fn reset_params(&mut self) {
        let mut groups = std::mem::take(&mut self.params);
        if let Some(first) = groups.first_mut() {
            first.clear();
        } else {
            groups.push(Vec::new());
        }
        for mut extra in groups.drain(1..) {
            extra.clear();
            if self.spare.len() < SPARE_GROUPS {
                self.spare.push(extra);
            }
        }
        self.params = groups;
    }

    fn clear_csi(&mut self) {
        self.reset_params();
        self.in_number = false;
        self.intermediates.clear();
        self.prefix = None;
        self.overflowed = false;
    }

    fn push_intermediate(&mut self, byte: u8) {
        if self.intermediates.len() < MAX_INTERMEDIATES {
            self.intermediates.push(byte);
        } else {
            self.overflowed = true;
        }
    }

    fn finish_value(&mut self) {
        if !self.in_number
            && let Some(group) = self.params.last_mut()
        {
            if group.len() < MAX_CSI_SUBPARAMS {
                group.push(0);
            } else {
                self.overflowed = true;
            }
        }
        self.in_number = false;
    }

    fn digit(&mut self, value: u8) {
        let Some(group) = self.params.last_mut() else {
            return;
        };
        if !self.in_number {
            if group.len() >= MAX_CSI_SUBPARAMS {
                self.overflowed = true;
                return;
            }
            group.push(0);
            self.in_number = true;
        }
        if let Some(last) = group.last_mut() {
            *last = last.saturating_mul(10).saturating_add(u16::from(value));
        }
    }

    fn flush_utf8(&mut self, performer: &mut impl Perform) {
        if self.utf8_need > 0 {
            performer.print(char::REPLACEMENT_CHARACTER);
            self.utf8.clear();
            self.utf8_need = 0;
        }
    }

    fn byte(&mut self, byte: u8, performer: &mut impl Perform) {
        if self.utf8_need > 0 && !(0x80..=0xbf).contains(&byte) {
            self.flush_utf8(performer);
        }
        match self.state {
            State::OscString => match byte {
                0x07 => self.finish_osc(performer, State::Ground),
                0x1b => self.state = State::OscEscape,
                0x18 | 0x1a => self.state = State::Ground,
                b';' => {
                    if self.osc.len() < OSC_LIMIT {
                        self.osc.push(self.osc_spare.pop().unwrap_or_default());
                    }
                }
                0x00..=0x1f | 0x7f => {}
                _ => {
                    if self.osc.is_empty() {
                        self.osc.push(self.osc_spare.pop().unwrap_or_default());
                    }
                    if self.osc_bytes < OSC_TOTAL_LIMIT
                        && let Some(last) = self.osc.last_mut()
                        && last.len() < OSC_LIMIT
                    {
                        last.push(byte);
                        self.osc_bytes += 1;
                    }
                }
            },
            State::OscEscape => {
                if byte == b'\\' {
                    self.finish_osc(performer, State::Ground);
                } else {
                    self.finish_osc(performer, State::Escape);
                    self.byte(byte, performer);
                }
            }
            State::StringIgnore => match byte {
                0x1b => self.state = State::StringIgnoreEscape,
                0x18 | 0x1a => self.state = State::Ground,
                _ => {}
            },
            State::StringIgnoreEscape => {
                if byte == b'\\' {
                    self.state = State::Ground;
                } else {
                    self.state = State::Escape;
                    self.byte(byte, performer);
                }
            }
            _ => {
                if matches!(byte, 0x18 | 0x1a) {
                    self.state = State::Ground;
                    return;
                }
                if byte == 0x1b {
                    self.clear_csi();
                    self.state = State::Escape;
                    return;
                }
                match self.state {
                    State::Ground => self.ground(byte, performer),
                    State::Escape => self.escape(byte, performer),
                    State::EscapeIntermediate => self.escape_intermediate(byte, performer),
                    State::CsiEntry => self.csi_entry(byte, performer),
                    State::CsiParam => self.csi_param(byte, performer),
                    State::CsiIntermediate => self.csi_intermediate(byte, performer),
                    State::CsiIgnore => self.csi_ignore(byte, performer),
                    State::OscString
                    | State::OscEscape
                    | State::StringIgnore
                    | State::StringIgnoreEscape => {}
                }
            }
        }
    }

    fn finish_osc(&mut self, performer: &mut impl Perform, next: State) {
        self.osc_bytes = 0;
        if !self.osc.is_empty() {
            performer.osc(&self.osc);
        }
        self.state = next;
    }

    fn clear_osc(&mut self) {
        for mut segment in self.osc.drain(..) {
            segment.clear();
            if self.osc_spare.len() < SPARE_OSC_SEGMENTS {
                self.osc_spare.push(segment);
            }
        }
        self.osc_bytes = 0;
    }

    fn ground(&mut self, byte: u8, performer: &mut impl Perform) {
        match byte {
            0x00..=0x1f => performer.execute(byte),
            0x20..=0x7e => performer.print(char::from(byte)),
            0x7f => {}
            0x80..=0xbf => {
                if self.utf8_need == 0 {
                    performer.print(char::REPLACEMENT_CHARACTER);
                } else {
                    self.utf8.push(byte);
                    if self.utf8.len() == self.utf8_need {
                        let decoded = std::str::from_utf8(&self.utf8)
                            .ok()
                            .and_then(|text| text.chars().next());
                        performer.print(decoded.unwrap_or(char::REPLACEMENT_CHARACTER));
                        self.utf8.clear();
                        self.utf8_need = 0;
                    }
                }
            }
            0xc0..=0xf7 => {
                self.utf8.clear();
                self.utf8.push(byte);
                self.utf8_need = match byte {
                    0xc0..=0xdf => 2,
                    0xe0..=0xef => 3,
                    _ => 4,
                };
            }
            _ => performer.print(char::REPLACEMENT_CHARACTER),
        }
    }

    fn escape(&mut self, byte: u8, performer: &mut impl Perform) {
        match byte {
            0x00..=0x1f => performer.execute(byte),
            0x20..=0x2f => {
                self.push_intermediate(byte);
                self.state = State::EscapeIntermediate;
            }
            b'[' => {
                self.clear_csi();
                self.state = State::CsiEntry;
            }
            b']' => {
                self.clear_osc();
                self.state = State::OscString;
            }
            b'P' | b'X' | b'^' | b'_' => self.state = State::StringIgnore,
            0x30..=0x7e => {
                performer.esc(&[], byte);
                self.state = State::Ground;
            }
            _ => {}
        }
    }

    fn escape_intermediate(&mut self, byte: u8, performer: &mut impl Perform) {
        match byte {
            0x00..=0x1f => performer.execute(byte),
            0x20..=0x2f => self.push_intermediate(byte),
            0x30..=0x7e => {
                if !self.overflowed {
                    performer.esc(&self.intermediates, byte);
                }
                self.intermediates.clear();
                self.overflowed = false;
                self.state = State::Ground;
            }
            _ => {}
        }
    }

    fn csi_entry(&mut self, byte: u8, performer: &mut impl Perform) {
        match byte {
            0x00..=0x1f => performer.execute(byte),
            0x30..=0x39 => {
                self.digit(byte - b'0');
                self.state = State::CsiParam;
            }
            b';' | b':' => {
                self.separator(byte);
                self.state = State::CsiParam;
            }
            0x3c..=0x3f => {
                self.prefix = Some(byte);
                self.state = State::CsiParam;
            }
            0x20..=0x2f => {
                self.push_intermediate(byte);
                self.state = State::CsiIntermediate;
            }
            0x40..=0x7e => self.dispatch_csi(byte, performer),
            _ => {}
        }
    }

    fn separator(&mut self, byte: u8) {
        self.finish_value();
        if byte == b';' {
            if self.params.len() >= MAX_CSI_GROUPS {
                self.overflowed = true;
                return;
            }
            // Reuse a cleared group allocation from an earlier sequence when one is pooled.
            let group = self.spare.pop().unwrap_or_default();
            self.params.push(group);
        }
    }

    fn csi_param(&mut self, byte: u8, performer: &mut impl Perform) {
        match byte {
            0x00..=0x1f => performer.execute(byte),
            0x30..=0x39 => self.digit(byte - b'0'),
            b';' | b':' => self.separator(byte),
            0x3c..=0x3f => self.state = State::CsiIgnore,
            0x20..=0x2f => {
                self.finish_value();
                self.push_intermediate(byte);
                self.state = State::CsiIntermediate;
            }
            0x40..=0x7e => self.dispatch_csi(byte, performer),
            _ => {}
        }
    }

    fn csi_intermediate(&mut self, byte: u8, performer: &mut impl Perform) {
        match byte {
            0x00..=0x1f => performer.execute(byte),
            0x20..=0x2f => self.push_intermediate(byte),
            0x30..=0x3f => self.state = State::CsiIgnore,
            0x40..=0x7e => self.dispatch_csi(byte, performer),
            _ => {}
        }
    }

    fn csi_ignore(&mut self, byte: u8, performer: &mut impl Perform) {
        match byte {
            0x00..=0x1f => performer.execute(byte),
            0x40..=0x7e => self.state = State::Ground,
            _ => {}
        }
    }

    fn dispatch_csi(&mut self, action: u8, performer: &mut impl Perform) {
        // An omitted final value is a default (0), but a value already closed by an intermediate is kept as is.
        if !self.in_number && self.params.last().is_none_or(Vec::is_empty) {
            self.finish_value();
        }
        let prefix = self.prefix.take();
        // A sequence that exceeded a cap is dropped whole, as xterm does, rather than dispatched truncated.
        if !self.overflowed {
            performer.csi(prefix, &self.params, &self.intermediates, action);
        }
        self.reset_params();
        self.intermediates.clear();
        self.in_number = false;
        self.overflowed = false;
        self.state = State::Ground;
    }
}

#[cfg(test)]
pub(crate) mod recording {
    use super::Perform;

    pub type CsiRecord = (Option<u8>, Vec<Vec<u16>>, Vec<u8>, u8);

    #[derive(Debug, Default, PartialEq)]
    pub struct Recorder {
        pub printed: String,
        pub executed: Vec<u8>,
        pub csi: Vec<CsiRecord>,
        pub esc: Vec<(Vec<u8>, u8)>,
        pub osc: Vec<Vec<Vec<u8>>>,
    }

    impl Perform for Recorder {
        fn print(&mut self, c: char) {
            self.printed.push(c);
        }
        fn execute(&mut self, byte: u8) {
            self.executed.push(byte);
        }
        fn csi(
            &mut self,
            prefix: Option<u8>,
            params: &[Vec<u16>],
            intermediates: &[u8],
            action: u8,
        ) {
            self.csi
                .push((prefix, params.to_vec(), intermediates.to_vec(), action));
        }
        fn esc(&mut self, intermediates: &[u8], final_byte: u8) {
            self.esc.push((intermediates.to_vec(), final_byte));
        }
        fn osc(&mut self, segments: &[Vec<u8>]) {
            self.osc.push(segments.to_vec());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::recording::Recorder;
    use super::*;

    fn parse(bytes: &[u8]) -> Recorder {
        let mut parser = Parser::new();
        let mut recorder = Recorder::default();
        parser.advance(bytes, &mut recorder);
        recorder
    }

    #[test]
    fn plain_text_and_controls_are_dispatched_in_order() {
        let recorder = parse(b"ab\r\nc");
        assert_eq!(recorder.printed, "abc");
        assert_eq!(recorder.executed, vec![b'\r', b'\n']);
    }

    #[test]
    fn csi_params_split_on_semicolons_and_default_to_zero() {
        let recorder = parse(b"\x1b[12;;5H\x1b[H");
        assert_eq!(
            recorder.csi[0],
            (None, vec![vec![12], vec![0], vec![5]], vec![], b'H')
        );
        assert_eq!(recorder.csi[1], (None, vec![vec![0]], vec![], b'H'));
    }

    /// Reused parameter buffers must not leak groups or values from an earlier sequence.
    #[test]
    fn parameters_do_not_leak_between_sequences() {
        let recorder = parse(b"\x1b[1;31;4m\x1b[7 q\x1b[m\x1b[?25l\x1b[2;3H");
        assert_eq!(recorder.csi[0].1, vec![vec![1], vec![31], vec![4]]);
        assert_eq!(recorder.csi[1], (None, vec![vec![7]], vec![b' '], b'q'));
        assert_eq!(recorder.csi[2], (None, vec![vec![0]], vec![], b'm'));
        assert_eq!(recorder.csi[3], (Some(b'?'), vec![vec![25]], vec![], b'l'));
        assert_eq!(recorder.csi[4].1, vec![vec![2], vec![3]]);
    }

    #[test]
    fn private_marker_and_intermediates_are_reported() {
        let recorder = parse(b"\x1b[?1049h\x1b[3 q");
        assert_eq!(
            recorder.csi[0],
            (Some(b'?'), vec![vec![1049]], vec![], b'h')
        );
        assert_eq!(recorder.csi[1], (None, vec![vec![3]], vec![b' '], b'q'));
    }

    #[test]
    fn colon_subparameters_stay_in_one_group() {
        let recorder = parse(b"\x1b[38:2::10:20:30m");
        assert_eq!(recorder.csi[0].1, vec![vec![38, 2, 0, 10, 20, 30]]);
    }

    #[test]
    fn sequences_split_across_reads_decode_the_same() {
        let mut parser = Parser::new();
        let mut recorder = Recorder::default();
        parser.advance(b"\x1b[3", &mut recorder);
        parser.advance(b"1;4", &mut recorder);
        parser.advance(b"2m", &mut recorder);
        assert_eq!(
            recorder.csi,
            vec![(None, vec![vec![31], vec![42]], vec![], b'm')]
        );
    }

    #[test]
    fn osc_ends_with_bel_or_string_terminator() {
        let bel = parse(b"\x1b]2;hello\x07");
        assert_eq!(bel.osc, vec![vec![b"2".to_vec(), b"hello".to_vec()]]);
        let st = parse(b"\x1b]0;title\x1b\\x");
        assert_eq!(st.osc, vec![vec![b"0".to_vec(), b"title".to_vec()]]);
        assert_eq!(st.printed, "x");
    }

    #[test]
    fn osc_buffers_are_reused_without_leaking_cancelled_or_previous_segments() {
        let mut parser = Parser::new();
        let mut recorder = Recorder::default();
        parser.advance(b"\x1b]2;first\x07\x1b]0;cancel\x18", &mut recorder);
        parser.advance(b"\x1b]1;next\x1b\\", &mut recorder);
        assert_eq!(
            recorder.osc,
            vec![
                vec![b"2".to_vec(), b"first".to_vec()],
                vec![b"1".to_vec(), b"next".to_vec()]
            ]
        );
        assert!(parser.osc_spare.len() <= SPARE_OSC_SEGMENTS);
    }

    #[test]
    fn oversized_osc_is_capped_across_segments() {
        // 4096 segments of 4096 bytes would be ~16 MiB; the total cap keeps at most OSC_TOTAL_LIMIT payload bytes.
        let mut bytes = b"\x1b]0".to_vec();
        for _ in 0..4096 {
            bytes.push(b';');
            bytes.extend(std::iter::repeat_n(b'a', 4096));
        }
        bytes.extend_from_slice(b"\x07next");
        let rec = parse(&bytes);
        let kept: usize = rec.osc[0].iter().map(Vec::len).sum();
        assert_eq!(kept, OSC_TOTAL_LIMIT);
        assert_eq!(rec.printed, "next");
        // The cap resets for the next sequence.
        let again = parse(b"\x1b]0;ok\x07");
        assert_eq!(again.osc, vec![vec![b"0".to_vec(), b"ok".to_vec()]]);
    }

    #[test]
    fn utf8_multibyte_is_decoded_and_broken_sequences_become_replacement() {
        let recorder = parse("héllo ☃".as_bytes());
        assert_eq!(recorder.printed, "héllo ☃");
        let broken = parse(&[b'a', 0xe2, b'b']);
        assert_eq!(broken.printed, "a\u{fffd}b");
    }

    #[test]
    fn whole_multibyte_characters_take_the_fast_path_and_match_byte_feeding() {
        // Box drawing, CJK, emoji and a 2-byte letter, in one read and then fed one byte at a time.
        let text = "┌─┐ 漢字 😀 é\u{10ffff}";
        let whole = parse(text.as_bytes());
        assert_eq!(whole.printed, text);
        let mut split = Parser::new();
        let mut recorder = Recorder::default();
        for byte in text.as_bytes() {
            split.advance(std::slice::from_ref(byte), &mut recorder);
        }
        assert_eq!(recorder.printed, text);
        // A sequence cut at the end of one read carries over to the next read.
        let bytes = "漢".as_bytes();
        let mut carried = Parser::new();
        let mut out = Recorder::default();
        carried.advance(&bytes[..2], &mut out);
        carried.advance(&bytes[2..], &mut out);
        assert_eq!(out.printed, "漢");
    }

    /// Behaves like the screen: `print_ascii` receives each stretch whole instead of one character at a time.
    #[derive(Default)]
    struct RunRecorder {
        inner: Recorder,
        runs: usize,
    }

    impl Perform for RunRecorder {
        fn print(&mut self, c: char) {
            self.inner.print(c);
        }
        fn print_ascii(&mut self, bytes: &[u8]) {
            self.runs += 1;
            self.inner
                .printed
                .extend(bytes.iter().map(|&byte| char::from(byte)));
        }
        fn execute(&mut self, byte: u8) {
            self.inner.execute(byte);
        }
        fn csi(
            &mut self,
            prefix: Option<u8>,
            params: &[Vec<u16>],
            intermediates: &[u8],
            action: u8,
        ) {
            self.inner.csi(prefix, params, intermediates, action);
        }
        fn esc(&mut self, intermediates: &[u8], final_byte: u8) {
            self.inner.esc(intermediates, final_byte);
        }
        fn osc(&mut self, segments: &[Vec<u8>]) {
            self.inner.osc(segments);
        }
    }

    /// The run path must dispatch exactly what the byte path does. Every split point is tried, so runs are cut inside
    /// escape sequences, inside a UTF-8 lead and at a control, and each run still reaches `print_ascii` whole.
    #[test]
    fn ascii_runs_match_per_character_dispatch_at_every_read_split() {
        let input: &[u8] =
            b"hello world\r\n\x1b[31mred\x1b[0m tail\x07 \xe6\xbc\xa2 done\x1b]0;t\x07!";
        let reference = parse(input);
        let mut runs_seen = 0;
        for split in 0..=input.len() {
            let mut parser = Parser::new();
            let mut recorder = RunRecorder::default();
            parser.advance(&input[..split], &mut recorder);
            parser.advance(&input[split..], &mut recorder);
            assert_eq!(recorder.inner, reference, "split at {split}");
            runs_seen += recorder.runs;
        }
        assert!(runs_seen > 0, "the run path was taken");
    }

    #[test]
    fn invalid_leads_and_overlongs_keep_replacement_behaviour() {
        // Overlong C0/C1 leads and F5..F7 leads never take the fast path; each still yields U+FFFD per the byte path.
        let recorder = parse(&[0xc0, 0xaf, 0xf5, 0x80, 0x80, 0x80]);
        assert!(recorder.printed.chars().all(|c| c == '\u{fffd}'));
        assert_ne!(recorder.printed, "");
        assert_eq!(whole_utf8_len(&[0xc0, 0x80]), None);
        assert_eq!(whole_utf8_len(&[0xe6, 0xbc]), None);
        assert_eq!(whole_utf8_len("漢".as_bytes()), Some(3));
    }

    #[test]
    fn escape_sequences_reach_esc_dispatch_with_intermediates() {
        let recorder = parse(b"\x1b7\x1b(0\x1bM");
        assert_eq!(
            recorder.esc,
            vec![(vec![], b'7'), (vec![b'('], b'0'), (vec![], b'M')]
        );
    }

    #[test]
    fn dcs_payload_is_ignored_until_terminator() {
        let recorder = parse(b"\x1bPq#0;2;0;0;0\x1b\\ok");
        assert_eq!(recorder.printed, "ok");
        assert_eq!(recorder.csi.len(), 0);
    }

    #[test]
    fn csi_parameter_flood_is_bounded_and_ignored() {
        let mut parser = Parser::new();
        let mut recorder = Recorder::default();
        let mut bytes = b"\x1b[".to_vec();
        bytes.extend(std::iter::repeat_n(b';', 1_000_000));
        parser.advance(&bytes, &mut recorder);
        assert!(parser.params.len() <= MAX_CSI_GROUPS);
        assert!(parser.params.iter().all(|g| g.len() <= MAX_CSI_SUBPARAMS));
        // The overflowed sequence is dropped at its final byte; the next sequence parses normally.
        parser.advance(b"m\x1b[1m", &mut recorder);
        assert_eq!(recorder.csi, vec![(None, vec![vec![1]], vec![], b'm')]);
    }

    #[test]
    fn subparameter_flood_is_bounded_and_ignored() {
        let mut parser = Parser::new();
        let mut recorder = Recorder::default();
        let mut bytes = b"\x1b[".to_vec();
        bytes.extend(std::iter::repeat_n(b'1', 1_000));
        bytes.extend(std::iter::repeat_n(b':', 1_000_000));
        bytes.push(b'm');
        parser.advance(&bytes, &mut recorder);
        assert!(parser.params.iter().all(|g| g.len() <= MAX_CSI_SUBPARAMS));
        assert_eq!(
            recorder.csi,
            [] as [(
                std::option::Option<u8>,
                std::vec::Vec<std::vec::Vec<u16>>,
                std::vec::Vec<u8>,
                u8
            ); 0]
        );
    }

    #[test]
    fn sixteen_param_sgr_still_dispatches() {
        let recorder = parse(b"\x1b[1;2;3;4;5;6;7;8;9;10;11;12;13;14;15;16m");
        let expected: Vec<Vec<u16>> = (1..=16).map(|v| vec![v]).collect();
        assert_eq!(recorder.csi, vec![(None, expected, vec![], b'm')]);
    }

    #[test]
    fn group_cap_is_exact() {
        let mut at_cap = b"\x1b[".to_vec();
        for _ in 0..MAX_CSI_GROUPS - 1 {
            at_cap.extend_from_slice(b"0;");
        }
        at_cap.extend_from_slice(b"0m");
        assert_eq!(parse(&at_cap).csi.len(), 1);

        let mut over_cap = b"\x1b[".to_vec();
        for _ in 0..MAX_CSI_GROUPS {
            over_cap.extend_from_slice(b"0;");
        }
        over_cap.extend_from_slice(b"0m");
        assert_eq!(
            parse(&over_cap).csi,
            [] as [(
                std::option::Option<u8>,
                std::vec::Vec<std::vec::Vec<u16>>,
                std::vec::Vec<u8>,
                u8
            ); 0]
        );
    }

    #[test]
    fn intermediate_flood_is_bounded_and_ignored() {
        let mut parser = Parser::new();
        let mut recorder = Recorder::default();
        let mut bytes = b"\x1b[".to_vec();
        bytes.extend(std::iter::repeat_n(b'!', 1_000_000));
        parser.advance(&bytes, &mut recorder);
        assert!(parser.intermediates.len() <= MAX_INTERMEDIATES);
        parser.advance(b"q", &mut recorder);
        assert_eq!(
            recorder.csi,
            [] as [(
                std::option::Option<u8>,
                std::vec::Vec<std::vec::Vec<u16>>,
                std::vec::Vec<u8>,
                u8
            ); 0]
        );

        // Escape-level flood is bounded and dropped the same way.
        let mut esc = b"\x1b".to_vec();
        esc.extend(std::iter::repeat_n(b'!', 1_000_000));
        esc.push(b'7');
        let esc_recorder = parse(&esc);
        assert_eq!(esc_recorder.esc, [] as [(std::vec::Vec<u8>, u8); 0]);

        // Up to the cap still dispatches.
        let ok = parse(b"\x1b[ !q");
        assert_eq!(ok.csi, vec![(None, vec![vec![0]], vec![b' ', b'!'], b'q')]);
    }
}
