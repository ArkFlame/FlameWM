//! Cell, colour and pen value types, the `attr` bit flags and the line helpers the grid uses.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

pub mod attr {
    pub const BOLD: u16 = 1;
    pub const ITALIC: u16 = 2;
    pub const UNDERLINE: u16 = 4;
    pub const INVERSE: u16 = 8;
    pub const DIM: u16 = 16;
    pub const STRIKE: u16 = 32;
    /// First cell of a double-width character.
    pub const WIDE: u16 = 64;
    /// Second cell of a double-width character; holds no glyph of its own.
    pub const SPACER: u16 = 128;
    /// Last cell of a row whose text continues on the next row: the row ended at the right margin (autowrap), not at a
    /// line feed. It rides with the row through scrolls and scrollback, and copy joins such rows without a newline.
    pub const WRAPPED: u16 = 256;
    /// SGR 5: the cell's text is meant to blink. Stored for the renderer; drawn steady for now.
    pub const BLINK: u16 = 512;
    /// SGR 8: the glyph is drawn in the background colour.
    pub const HIDDEN: u16 = 1024;
    /// SGR 53: a line is drawn over the top of the cell.
    pub const OVERLINE: u16 = 2048;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
    pub attrs: u16,
    /// Index into the screen's combining-mark table: the zero-width scalars that follow `ch` in this cell. 0 means none,
    /// so ordinary text never touches the table. Read it through `Screen::combining_marks`.
    pub mark: u16,
}

// The mark index fills the padding after `attrs`, so a cell keeps the 16 bytes it had before marks existed.
const _: () = assert!(std::mem::size_of::<Cell>() == 16);

impl Cell {
    #[must_use]
    pub const fn blank(bg: Color) -> Self {
        Self {
            ch: ' ',
            fg: Color::Default,
            bg,
            attrs: 0,
            mark: 0,
        }
    }
}

pub type Line = Vec<Cell>;

/// Length of a line entering scrollback once trailing default blanks are dropped (keeps one cell so `line[0]` stays valid). Readers
/// iterate to the stored length and the resize path pads history lines back to the column count.
pub(super) fn history_len(line: &[Cell]) -> usize {
    let blank = Cell::blank(Color::Default);
    line.iter()
        .rposition(|cell| *cell != blank)
        .map_or(1, |last| last + 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Pen {
    pub fg: Color,
    pub bg: Color,
    pub attrs: u16,
}

pub(super) fn blank_line(cols: usize, bg: Color) -> Line {
    vec![Cell::blank(bg); cols]
}
