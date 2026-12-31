//! Pure view-model for the assistant window: bounded, lazily paged history
//! for the chat list and the key rules for the composer. No UI or I/O types live here, so
//! every rule is unit-tested without an X11 session.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use flamewm_assistant_core::{Message, Provider, Role};
use flamewm_render_core::text_layout::{
    MeasureSource, REGULAR_WEIGHT, WrapStream, line_height, measure_identity,
};
use flamewm_render_core::{TextLayout, TextLine, TextWrap, layout_text};

/// Bubble slots that exist in the document. Node count stays bounded by this.
pub const SLOTS: usize = 24;
/// Messages fetched per page from the store.
pub const PAGE: usize = 40;
/// Messages kept in memory. Messages beyond the viewport are dropped from the far side.
pub const MAX_LOADED: usize = 96;
/// Message text bytes kept in memory. A reply can be megabytes, so the count alone is not a bound.
pub const MAX_LOADED_BYTES: usize = 4 * 1024 * 1024;
/// Fetch older messages when the viewport is this close to the top.
const NEAR_TOP: usize = 3;
/// Body font size and padding match `.bubble` in the assistant stylesheet.
const BODY_PX: f32 = 14.0;
const BUBBLE_SIDE_PADDING: f32 = 26.0;
/// Bubble vertical padding plus the row gap.
const BUBBLE_PAD_PX: usize = 28;

#[derive(Debug, Clone, Copy)]
struct ListExtent {
    budget: usize,
    text_width: f32,
}

impl Default for ListExtent {
    fn default() -> Self {
        Self {
            budget: 500,
            text_width: 314.0,
        }
    }
}

/// Composer input font size, and the one-line input box height the pill is designed around.
const INPUT_PX: f32 = 14.0;
const INPUT_BOX_PX: f32 = 38.0;
/// Horizontal inset of the input text inside the input area.
const INPUT_PAD_PX: f32 = 8.0;
/// Input lines shown before the box stops growing and scrolls to the tail.
pub const INPUT_MAX_LINES: usize = 5;
/// Caret bar height: a glyph's em box, centred on its line box.
const CARET_PX: f32 = 16.0;

/// Composer input geometry. Offsets are relative to the input area's content box (inside its
/// padding), which is the containing block of the absolutely positioned input box.
#[derive(Clone, Debug, PartialEq)]
pub struct Composer {
    /// Input box height: one line, plus each further shown line.
    pub box_h: f32,
    /// Text block width (the area's content width).
    pub text_w: f32,
    /// Laid-out text height.
    pub text_h: f32,
    /// Text block top. Negative once the text overflows and the box shows its tail.
    pub text_top: f32,
    /// Caret top-left relative to the text block, and its height.
    pub caret: (f32, f32),
    pub caret_h: f32,
}

/// Composer geometry for `text` in an input area `area_w` wide, from the renderer's own text layout
/// at the real wrap width, so the caret sits where the painted glyphs end. Painted spaces collapse,
/// so trailing spaces are added to the caret's advance.
#[must_use]
pub fn composer(text: &str, area_w: f32) -> Composer {
    let text_w = (area_w - 2.0 * INPUT_PAD_PX).max(1.0);
    let wrap = flamewm_render_core::TextWrap::Wrap;
    let layout = flamewm_render_core::layout_text(text, INPUT_PX, text_w, wrap, false);
    let space_w = flamewm_render_core::layout_text("\u{a0}", INPUT_PX, text_w, wrap, false).width;
    let line_h = layout.line_height;
    let lines = layout.lines.len().max(1);
    let shown = lines.min(INPUT_MAX_LINES);
    let box_h = INPUT_BOX_PX + (shown - 1) as f32 * line_h;
    let text_h = lines as f32 * line_h;
    // Bottom inset of the box below the last line; a one-line box centres its line.
    let inset = (INPUT_BOX_PX - line_h) / 2.0;
    // Text is bottom-aligned to the box: a short one centres, a tall one shows its tail.
    let text_top = box_h - inset - text_h;
    let trailing = text.len() - text.trim_end_matches(' ').len();
    let last_line = layout.lines.last().map_or(0.0, |line| line.width);
    let caret_x = (last_line + trailing as f32 * space_w).min(text_w);
    let caret_y = (lines - 1) as f32 * line_h + (line_h - CARET_PX) / 2.0;
    Composer {
        box_h,
        text_w,
        text_h,
        text_top,
        caret: (caret_x, caret_y),
        caret_h: CARET_PX,
    }
}

/// Line height of the body text, the figure the renderer uses for `.bubble`.
fn line_px() -> f32 {
    line_height(BODY_PX)
}

/// Pixels of a bubble holding `lines` lines.
fn lines_px(lines: usize) -> usize {
    (lines as f32 * line_px()).ceil() as usize + BUBBLE_PAD_PX
}

/// How many of `avail` lines fit in `remaining` pixels, bubble padding included.
fn lines_that_fit(avail: usize, remaining: usize) -> usize {
    let room = remaining.saturating_sub(BUBBLE_PAD_PX) as f32;
    ((room / line_px()) as usize).min(avail)
}

/// Lays out `text` at the body size, wrapping at words.
fn layout_lines(text: &str, width: f32) -> Rc<TextLayout> {
    layout_text(text, BODY_PX, width, TextWrap::Wrap, false)
}

/// Joins laid-out lines back into text. Each line already fits, so laying the joined text out
/// again yields the same lines.
fn join_lines<'a>(lines: impl Iterator<Item = &'a str>) -> String {
    lines.collect::<Vec<_>>().join("\n")
}

/// Source of stored messages, oldest first. `before` is exclusive; `None` means the newest.
pub trait Pager {
    fn page(&mut self, before: Option<u64>, limit: usize) -> Result<Vec<Message>, String>;
}

/// One bubble to draw. Whole text is borrowed; a bubble cut at an edge owns its visible lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row<'a> {
    pub role: Role,
    pub text: Cow<'a, str>,
}

/// Layout of the streaming reply, kept between deltas. Text only grows between resets, so a delta
/// lays out just its own characters. Lines of a paragraph that ends at a line break never change,
/// so they are kept in `lines`. The open paragraph (the text after the last break) is wrapped
/// incrementally in `open`, and `tail` holds the lines it would end with if it ended now.
#[derive(Debug, Default)]
struct StreamLayout {
    /// The width and measure the lines were laid out under. Any change starts over.
    key: Option<(u32, MeasureSource)>,
    /// Bytes of the pending text already laid out.
    fed: usize,
    /// True once the text holds a carriage return: a return moves where paragraphs break, so the
    /// whole text is laid out as `tail` and `lines` stays empty.
    carriage: bool,
    lines: Vec<TextLine>,
    /// Wrap of the open paragraph. `None` only in carriage mode.
    open: Option<WrapStream<'static>>,
    tail: Vec<TextLine>,
}

/// Loaded slice of the chat (`lo..hi` in seq numbers), the viewport, and the streaming reply.
///
/// The viewport is a line position: `top` is the item (a loaded message, or the streaming reply
/// after the last one) that shows first, and `skip` is how many of its lines are scrolled above
/// the viewport. Whole items fill the budget; the first and last shown items may be cut at a line.
#[derive(Debug, Default)]
pub struct History {
    msgs: VecDeque<Message>,
    lo: u64,
    hi: u64,
    total: u64,
    /// Index into `msgs` of the item at the top of the viewport.
    top: usize,
    /// Lines of that item scrolled above the viewport.
    skip: usize,
    /// True when the viewport shows the newest line and new text should scroll in.
    follow: bool,
    /// Streaming assistant text for the turn in flight.
    pending: Option<String>,
    extent: ListExtent,
    /// Stored messages' layouts by seq at the current width: `(text length, layout)`.
    layouts: RefCell<HashMap<u64, (usize, Rc<TextLayout>)>>,
    stream: RefCell<StreamLayout>,
}

impl History {
    /// Loads the newest page of a store holding `total` messages.
    pub fn open(pager: &mut impl Pager, total: u64) -> Result<Self, String> {
        let msgs: VecDeque<Message> = pager.page(None, PAGE)?.into();
        let len = msgs.len();
        let mut history = Self {
            msgs,
            lo: total.saturating_sub(len as u64),
            hi: total,
            total,
            follow: true,
            ..Self::default()
        };
        history.settle();
        Ok(history)
    }

    pub fn is_empty(&self) -> bool {
        self.msgs.is_empty() && !self.pending_visible()
    }

    /// Reflows the lines for a new size. The newest line stays visible when following; otherwise
    /// the viewport keeps its top item and clamps the line offset to the reflowed text.
    pub fn resize(&mut self, width: f32, height: f32) {
        let text_width = (width - BUBBLE_SIDE_PADDING).floor().max(1.0);
        let budget = height.max(0.0) as usize;
        if (text_width - self.extent.text_width).abs() >= 1.0 {
            self.extent.text_width = text_width;
            self.layouts.get_mut().clear();
            *self.stream.get_mut() = StreamLayout::default();
            if self.top < self.items() {
                self.skip = self.skip.min(self.item_lines(self.top) - 1);
            }
        } else if budget == self.extent.budget {
            return;
        }
        self.extent.budget = budget;
        self.settle();
    }

    /// Items in the viewport's sequence: the loaded messages, then the streaming reply.
    fn items(&self) -> usize {
        self.msgs.len() + usize::from(self.pending_visible())
    }

    fn pending_visible(&self) -> bool {
        self.pending_text().is_some()
    }

    fn pending_text(&self) -> Option<&str> {
        self.pending.as_deref().filter(|text| !text.is_empty())
    }

    /// Viewport position that shows the newest line: the last items fill the budget from the
    /// bottom, and the item the budget ends in shows only its last lines.
    fn tail(&self) -> (usize, usize) {
        let mut remaining = self.extent.budget;
        for (shown, item) in (0..self.items()).rev().enumerate() {
            if shown == SLOTS {
                return (item + 1, 0);
            }
            let lines = self.item_lines(item);
            let whole = lines_px(lines);
            let fit = if whole <= remaining {
                lines
            } else {
                lines_that_fit(lines, remaining)
            };
            // The newest item always shows a line, as `visible` does.
            let fit = if shown == 0 { fit.max(1) } else { fit };
            if fit == 0 {
                return (item + 1, 0);
            }
            if fit < lines {
                return (item, lines - fit);
            }
            remaining = remaining.saturating_sub(whole);
        }
        (0, 0)
    }

    /// Re-applies the viewport after the content changed: a following viewport moves to the
    /// newest line, and any position is clamped to the limit.
    fn settle(&mut self) {
        if self.follow {
            (self.top, self.skip) = self.limit();
        }
        self.clamp();
    }

    /// The furthest position down. This is the newest line once the newest message is loaded;
    /// before that it is the loaded end, so scrolling down can still load more.
    fn limit(&self) -> (usize, usize) {
        if self.hi == self.total {
            self.tail()
        } else {
            (self.items().saturating_sub(1), 0)
        }
    }

    /// Keeps the viewport within its limit and records whether it now follows the newest line.
    fn clamp(&mut self) {
        let limit = self.limit();
        if (self.top, self.skip) > limit {
            (self.top, self.skip) = limit;
        }
        self.follow = self.hi == self.total && (self.top, self.skip) == limit;
    }

    /// Rows of the viewport as `(item, first line, lines)`, oldest first.
    fn visible(&self) -> Vec<(usize, usize, usize)> {
        let items = self.items();
        let mut remaining = self.extent.budget;
        let mut rows = Vec::new();
        for item in self.top..items {
            if rows.len() == SLOTS {
                break;
            }
            let total = self.item_lines(item);
            let first = if item == self.top {
                self.skip.min(total - 1)
            } else {
                0
            };
            let avail = total - first;
            let whole = lines_px(avail);
            let shown = if whole <= remaining {
                avail
            } else {
                lines_that_fit(avail, remaining)
            };
            // The first row always shows a line, so a reply taller than the viewport still shows.
            let shown = if rows.is_empty() { shown.max(1) } else { shown };
            if shown == 0 {
                break;
            }
            rows.push((item, first, shown));
            if shown < avail {
                break;
            }
            remaining = remaining.saturating_sub(whole);
        }
        rows
    }

    /// Records a message that was just appended to the store with seq `msg.seq`.
    pub fn push(&mut self, msg: Message) {
        self.total = self.total.max(msg.seq + 1);
        if msg.seq != self.hi {
            // The viewport is far from the tail, so the message loads later from the store.
            return;
        }
        self.msgs.push_back(msg);
        self.hi += 1;
        self.trim();
        self.settle();
    }

    /// Forgets every loaded message and the viewport, as after a clear.
    pub fn clear(&mut self) {
        *self = Self {
            follow: true,
            extent: self.extent,
            ..Self::default()
        };
    }

    /// Replaces the streaming text. `None` ends the turn.
    pub fn set_pending(&mut self, text: Option<String>) {
        self.pending = text;
        *self.stream.get_mut() = StreamLayout::default();
        self.settle();
    }

    pub fn append_pending(&mut self, delta: &str) {
        self.pending.get_or_insert_with(String::new).push_str(delta);
        self.settle();
    }

    /// Ends the streaming turn and returns the text streamed so far.
    pub fn take_pending(&mut self) -> Option<String> {
        let text = self.pending.take();
        *self.stream.get_mut() = StreamLayout::default();
        self.settle();
        text
    }

    /// Lines in one page of scrolling: the viewport height less one line of overlap.
    pub fn page_lines(&self) -> usize {
        lines_that_fit(usize::MAX, self.extent.budget)
            .saturating_sub(1)
            .max(1)
    }

    /// Moves the viewport by `lines` text lines; negative is older. Neighbouring messages load
    /// first, so a move that spans many lines does not stop at the edge of the loaded slice.
    pub fn scroll(&mut self, pager: &mut impl Pager, lines: isize) -> Result<(), String> {
        let reach = lines.unsigned_abs() + NEAR_TOP;
        if lines < 0 {
            while self.lo > 0 && self.top < reach {
                if self.load_older(pager)? == 0 {
                    break;
                }
            }
        } else {
            while self.hi < self.total && self.items().saturating_sub(self.top) < reach + SLOTS {
                if self.load_newer(pager)? == 0 {
                    break;
                }
            }
        }
        self.move_lines(lines);
        self.trim();
        self.clamp();
        Ok(())
    }

    /// Moves the viewport top by `lines` text lines, crossing item boundaries.
    fn move_lines(&mut self, lines: isize) {
        if self.items() == 0 {
            return;
        }
        let mut n = lines.unsigned_abs();
        if lines < 0 {
            while n > 0 {
                if self.skip >= n {
                    self.skip -= n;
                    return;
                }
                n -= self.skip;
                self.skip = 0;
                if self.top == 0 {
                    return;
                }
                self.top -= 1;
                self.skip = self.item_lines(self.top) - 1;
                n -= 1;
            }
        } else {
            while n > 0 {
                let total = self.item_lines(self.top);
                if self.skip + n < total {
                    self.skip += n;
                    return;
                }
                if self.top + 1 >= self.items() {
                    self.skip = total - 1;
                    return;
                }
                n -= total - self.skip;
                self.top += 1;
                self.skip = 0;
            }
        }
    }

    /// Loads the page before the loaded slice and returns how many messages arrived.
    fn load_older(&mut self, pager: &mut impl Pager) -> Result<usize, String> {
        let page = pager.page(Some(self.lo), PAGE)?;
        let count = page.len();
        for msg in page.into_iter().rev() {
            self.msgs.push_front(msg);
        }
        self.lo -= count as u64;
        self.top += count;
        Ok(count)
    }

    /// Loads the page after the loaded slice and returns how many messages arrived.
    fn load_newer(&mut self, pager: &mut impl Pager) -> Result<usize, String> {
        let end = (self.hi + PAGE as u64).min(self.total);
        let want = (end - self.hi) as usize;
        let page = pager.page(Some(end), want)?;
        let count = page.len();
        self.hi += count as u64;
        self.msgs.extend(page);
        Ok(count)
    }

    /// Drops loaded messages beyond `MAX_LOADED`. Messages above the viewport go first, then
    /// messages below it. Dropped messages reload through `scroll`.
    fn trim(&mut self) {
        let len = self.msgs.len();
        let mut bytes: usize = self.msgs.iter().map(|msg| msg.text.len()).sum();
        // Drops from above the viewport while any is left there, then from below, until the count
        // and the text bytes both fit. The last message always stays, so a huge one still shows.
        let (mut front, mut back) = (0, 0);
        loop {
            let kept = len - front - back;
            if kept <= MAX_LOADED && (bytes <= MAX_LOADED_BYTES || kept <= 1) {
                break;
            }
            if front < self.top {
                bytes -= self.msgs[front].text.len();
                front += 1;
            } else {
                bytes -= self.msgs[len - back - 1].text.len();
                back += 1;
            }
        }
        if front + back == 0 {
            return;
        }
        for _ in 0..front {
            self.msgs.pop_front();
        }
        self.lo += front as u64;
        self.top -= front;
        for _ in 0..back {
            self.msgs.pop_back();
        }
        self.hi -= back as u64;
        if back > 0 {
            self.follow = false;
        }
    }

    /// Bubbles for the viewport, oldest first. A bubble at either edge may show only some lines.
    pub fn rows(&self) -> Vec<Row<'_>> {
        self.visible()
            .into_iter()
            .map(|(item, first, lines)| Row {
                role: self.msgs.get(item).map_or(Role::Assistant, |msg| msg.role),
                text: self.item_text(item, first, lines),
            })
            .collect()
    }

    /// Laid-out lines of item `item`: a stored message, or the streaming reply after them.
    fn item_lines(&self, item: usize) -> usize {
        // An empty message still holds one line, so offsets never index past its end.
        let lines = match self.msgs.get(item) {
            Some(msg) => self.message_lines(msg),
            None => self.pending_count(),
        };
        lines.max(1)
    }

    /// Lines of a stored message at the current width.
    fn message_lines(&self, msg: &Message) -> usize {
        self.message_layout(msg).lines.len()
    }

    /// Layout of a stored message at the current width, cached per message. A message cut at an
    /// edge needs its lines on every paint, and a text over the shared layout cache's size cap
    /// would otherwise be laid out again each time.
    fn message_layout(&self, msg: &Message) -> Rc<TextLayout> {
        let len = msg.text.len();
        let cached = self
            .layouts
            .borrow()
            .get(&msg.seq)
            .filter(|(l, _)| *l == len)
            .map(|(_, layout)| Rc::clone(layout));
        if let Some(layout) = cached {
            return layout;
        }
        let layout = layout_lines(&msg.text, self.extent.text_width);
        let mut cache = self.layouts.borrow_mut();
        if cache.len() > 2 * MAX_LOADED {
            cache.clear();
        }
        cache.insert(msg.seq, (len, Rc::clone(&layout)));
        layout
    }

    /// The text of `lines` lines of item `item` from line `first`. Whole text is borrowed.
    fn item_text(&self, item: usize, first: usize, lines: usize) -> Cow<'_, str> {
        let Some(msg) = self.msgs.get(item) else {
            return self.pending_window(first, lines);
        };
        let layout = self.message_layout(msg);
        if first == 0 && lines >= layout.lines.len() {
            return Cow::Borrowed(msg.text.as_str());
        }
        Cow::Owned(join_lines(
            layout
                .lines
                .iter()
                .skip(first)
                .take(lines)
                .map(|line| &*line.text),
        ))
    }

    fn pending_count(&self) -> usize {
        self.pending_text().map_or(0, |text| {
            self.with_stream(text, |lines, tail| lines.len() + tail.len())
        })
    }

    fn pending_window(&self, first: usize, lines: usize) -> Cow<'_, str> {
        let Some(text) = self.pending_text() else {
            return Cow::Borrowed("");
        };
        self.with_stream(text, |settled, tail| {
            if first == 0 && lines >= settled.len() + tail.len() {
                return Cow::Borrowed(text);
            }
            Cow::Owned(join_lines(
                settled
                    .iter()
                    .chain(tail)
                    .skip(first)
                    .take(lines)
                    .map(|line| &*line.text),
            ))
        })
    }

    /// Reads the streaming text's lines: the settled ones, then the open paragraph's tail.
    fn with_stream<R>(&self, text: &str, read: impl FnOnce(&[TextLine], &[TextLine]) -> R) -> R {
        let mut stream = self.stream.borrow_mut();
        sync_stream(&mut stream, text, self.extent.text_width);
        read(&stream.lines, &stream.tail)
    }
}

/// Brings the streaming layout up to `text`, which only grows between resets. A line break settles
/// the open paragraph's lines; the rest of the delta is wrapped incrementally, so each delta costs
/// its own characters plus one line of the open paragraph, not the whole reply.
fn sync_stream(stream: &mut StreamLayout, text: &str, width: f32) {
    let key = (width.to_bits(), measure_identity());
    if stream.key != Some(key) || stream.fed > text.len() || !text.is_char_boundary(stream.fed) {
        let open = WrapStream::new(None, BODY_PX, REGULAR_WEIGHT, width);
        let tail = open.tail();
        *stream = StreamLayout {
            key: Some(key),
            open: Some(open),
            tail,
            ..StreamLayout::default()
        };
    }
    if stream.fed == text.len() {
        return;
    }
    let fresh = &text[stream.fed..];
    stream.fed = text.len();
    if stream.carriage || fresh.contains('\r') {
        stream.carriage = true;
        stream.open = None;
        stream.lines.clear();
        stream.tail.clone_from(&layout_lines(text, width).lines);
        return;
    }
    let Some(open) = stream.open.as_mut() else {
        return;
    };
    let mut rest = fresh;
    while let Some(at) = rest.find('\n') {
        open.push_str(&rest[..at], &mut stream.lines);
        let next = WrapStream::new(None, BODY_PX, REGULAR_WEIGHT, width);
        std::mem::replace(open, next).finish(&mut stream.lines);
        rest = &rest[at + 1..];
    }
    open.push_str(rest, &mut stream.lines);
    stream.tail = open.tail();
}

/// Composer input, decoded from a key press.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyCmd {
    Insert(String),
    Newline,
    Backspace,
    Submit,
    Cancel,
    Ignore,
}

/// Enter sends, Shift+Enter inserts a newline, Escape cancels a running turn.
pub fn key_command(key: &str, text: Option<&str>, shift: bool, ctrl_or_alt: bool) -> KeyCmd {
    // The X11 backend reports canonical keysym names ("Return", "Escape"); match them case-free.
    let key = key.to_ascii_lowercase();
    match key.as_str() {
        "return" | "enter" | "kp_enter" if shift => KeyCmd::Newline,
        "return" | "enter" | "kp_enter" => KeyCmd::Submit,
        "escape" | "esc" => KeyCmd::Cancel,
        "backspace" => KeyCmd::Backspace,
        _ if ctrl_or_alt => KeyCmd::Ignore,
        _ => match text {
            Some(text) if !text.is_empty() && text.chars().all(|c| !c.is_control()) => {
                KeyCmd::Insert(text.to_owned())
            }
            _ => KeyCmd::Ignore,
        },
    }
}

/// Applies an insert. The input has no length limit.
pub fn insert_text(input: &mut String, text: &str) {
    input.push_str(text);
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_assistant_core::MsgState;

    /// In-memory store with `count` messages, seq 0..count, oldest first.
    struct Fake {
        count: u64,
        calls: usize,
    }

    impl Fake {
        fn new(count: u64) -> Self {
            Self { count, calls: 0 }
        }
    }

    fn msg(seq: u64) -> Message {
        Message {
            seq,
            ts_ms: 0,
            role: if seq % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            },
            text: format!("m{seq}"),
            session: None,
            turn: None,
            state: MsgState::Complete,
        }
    }

    impl Pager for Fake {
        fn page(&mut self, before: Option<u64>, limit: usize) -> Result<Vec<Message>, String> {
            self.calls += 1;
            let end = before.map_or(self.count, |b| b.min(self.count));
            let start = end.saturating_sub(limit as u64);
            Ok((start..end).map(msg).collect())
        }
    }

    fn texts(history: &History) -> Vec<String> {
        history
            .rows()
            .into_iter()
            .map(|row| row.text.into_owned())
            .collect()
    }

    /// Pixels of a bubble holding the whole `text`, measured as a single layout.
    fn whole_px(text: &str, width: f32) -> usize {
        lines_px(layout_lines(text, width).lines.len().max(1))
    }

    #[test]
    fn streamed_bubble_height_matches_the_whole_text_layout() {
        let mut history = History::default();
        history.set_pending(Some(String::new()));
        let mut whole = String::new();
        let deltas = [
            "Hello there,\n",
            "a reply that is long enough to wrap across several lines of the bubble ",
            "and keeps going\n\n",
            "\n",
            "tail with   spaces",
            "\nlast",
        ];
        for delta in deltas {
            history.append_pending(delta);
            whole.push_str(delta);
            let width = history.extent.text_width;
            let streamed = lines_px(history.item_lines(history.items() - 1));
            assert_eq!(streamed, whole_px(&whole, width), "after {whole:?}");
        }
    }

    #[test]
    fn streamed_open_layout_follows_carriage_returns_and_resets() {
        let mut history = History::default();
        history.set_pending(Some(String::new()));
        let mut whole = String::new();
        // A carriage return moves where paragraphs break, so the open layout covers the whole text.
        let deltas = [
            "first words that run on for a while ",
            "and\r",
            " more after the return\n",
            "open ",
        ];
        for delta in deltas {
            history.append_pending(delta);
            whole.push_str(delta);
            let width = history.extent.text_width;
            let streamed = lines_px(history.item_lines(history.items() - 1));
            assert_eq!(streamed, whole_px(&whole, width), "after {whole:?}");
        }
        // A new reply must not reuse the layout cached for the previous one.
        history.set_pending(Some(String::new()));
        history.append_pending("short");
        let streamed = lines_px(history.item_lines(history.items() - 1));
        assert_eq!(streamed, whole_px("short", history.extent.text_width));
    }

    /// A reply with no line break wraps word by word as it grows. Every character must leave the
    /// streamed height equal to the whole-text layout, including across a width change mid-reply.
    #[test]
    fn streamed_open_paragraph_matches_the_whole_layout_per_character() {
        let mut history = History::default();
        history.set_pending(Some(String::new()));
        let reply = "A long reply with no line break, wrapping word by word across the bubble \
                     until it ends. Ünïcödé and 日本語 and a_very_long_token_without_spaces_at_all.";
        let mut whole = String::new();
        for (index, ch) in reply.chars().enumerate() {
            if index == reply.chars().count() / 2 {
                history.resize(420.0, 500.0);
            }
            history.append_pending(ch.encode_utf8(&mut [0; 4]));
            whole.push(ch);
            let width = history.extent.text_width;
            let streamed = lines_px(history.item_lines(history.items() - 1));
            assert_eq!(streamed, whole_px(&whole, width), "after {whole:?}");
        }
    }

    #[test]
    fn loaded_window_is_bounded_by_text_bytes_and_keeps_the_newest() {
        let mut history = History::default();
        let big = "z".repeat(MAX_LOADED_BYTES / 3);
        for seq in 0..8 {
            history.msgs.push_back(Message {
                text: big.clone(),
                ..msg(seq)
            });
        }
        history.total = 8;
        history.hi = 8;
        // The viewport sits on the newest message, so the messages above it leave first.
        history.top = 7;
        history.trim();
        let loaded: usize = history.msgs.iter().map(|msg| msg.text.len()).sum();
        assert!(loaded <= MAX_LOADED_BYTES);
        assert_eq!(history.msgs.len(), 3);
        assert_eq!(history.lo, 5);
        assert_eq!(history.hi, 8);
        assert_eq!(history.msgs.back().map(|msg| msg.seq), Some(7));
        // One message over the budget still stays: the window never empties.
        let mut huge = History::default();
        huge.msgs.push_back(Message {
            text: "h".repeat(MAX_LOADED_BYTES * 2),
            ..msg(0)
        });
        huge.total = 1;
        huge.hi = 1;
        huge.trim();
        assert_eq!(huge.msgs.len(), 1);
    }

    #[test]
    fn stored_message_layout_is_reused_until_its_text_or_width_changes() {
        let mut history = History::default();
        let stored = msg(3);
        let first = history.message_layout(&stored);
        assert!(Rc::ptr_eq(&first, &history.message_layout(&stored)));
        history.resize(400.0, 500.0);
        assert!(!Rc::ptr_eq(&first, &history.message_layout(&stored)));
    }

    #[test]
    fn opens_on_the_newest_page_and_shows_only_slots() {
        let mut store = Fake::new(200);
        let history = History::open(&mut store, 200).unwrap();
        assert_eq!(history.msgs.len(), PAGE);
        let rows = history.rows();
        assert!(!rows.is_empty() && rows.len() <= SLOTS);
        assert_eq!(rows.last().unwrap().text, "m199");
    }

    #[test]
    fn scrolling_to_the_top_loads_older_pages_and_stays_bounded() {
        let mut store = Fake::new(400);
        let mut history = History::open(&mut store, 400).unwrap();
        for _ in 0..2_000 {
            if texts(&history).first().map(String::as_str) == Some("m0") {
                break;
            }
            history.scroll(&mut store, -1).unwrap();
            assert!(
                history.msgs.len() <= MAX_LOADED,
                "loaded {}",
                history.msgs.len()
            );
            assert!(history.rows().len() <= SLOTS);
        }
        // Reached the oldest message: the viewport now starts at seq 0.
        assert_eq!(texts(&history).first().map(String::as_str), Some("m0"));
        assert!(store.calls > 1);
    }

    #[test]
    fn scrolling_down_reloads_newer_messages_after_unload() {
        let mut store = Fake::new(400);
        let mut history = History::open(&mut store, 400).unwrap();
        for _ in 0..200 {
            history.scroll(&mut store, -1).unwrap();
        }
        for _ in 0..600 {
            history.scroll(&mut store, 1).unwrap();
        }
        assert_eq!(texts(&history).last().map(String::as_str), Some("m399"));
        assert!(history.msgs.len() <= MAX_LOADED);
    }

    #[test]
    fn new_messages_follow_when_at_the_bottom_and_not_otherwise() {
        let mut store = Fake::new(30);
        let mut history = History::open(&mut store, 30).unwrap();
        history.push(msg(30));
        assert_eq!(texts(&history).last().map(String::as_str), Some("m30"));

        // Scrolled up: a new tail message does not move the viewport.
        history.scroll(&mut store, -5).unwrap();
        let before = texts(&history);
        history.push(msg(31));
        assert_eq!(texts(&history), before);
        assert_eq!(history.total, 32);
    }

    #[test]
    fn streaming_text_takes_the_last_bubble_and_reduces_capacity() {
        let mut store = Fake::new(30);
        let mut history = History::open(&mut store, 30).unwrap();
        let idle = history.rows().len();
        history.set_pending(Some(String::new()));
        assert_eq!(history.rows().len(), idle, "empty stream stays hidden");
        history.append_pending("Hel");
        history.append_pending("lo");
        let rows = history.rows();
        assert!(rows.len() <= SLOTS);
        assert_eq!(rows.last().unwrap().text, "Hello");
        assert_eq!(rows.last().unwrap().role, Role::Assistant);
        history.set_pending(None);
        assert!(history.pending.is_none());
        assert_eq!(history.rows().last().unwrap().text, "m29");
    }

    #[test]
    fn enter_sends_shift_enter_adds_a_line_and_escape_cancels() {
        assert_eq!(key_command("return", None, false, false), KeyCmd::Submit);
        assert_eq!(key_command("kp_enter", None, false, false), KeyCmd::Submit);
        assert_eq!(key_command("return", None, true, false), KeyCmd::Newline);
        assert_eq!(key_command("escape", None, false, false), KeyCmd::Cancel);
        assert_eq!(
            key_command("backspace", None, false, false),
            KeyCmd::Backspace
        );
        assert_eq!(
            key_command("a", Some("a"), false, false),
            KeyCmd::Insert("a".into())
        );
        assert_eq!(key_command("a", Some("a"), false, true), KeyCmd::Ignore);
        assert_eq!(key_command("Shift_L", None, false, false), KeyCmd::Ignore);
    }

    #[test]
    fn backend_key_names_are_matched_case_free() {
        assert_eq!(key_command("Return", None, false, false), KeyCmd::Submit);
        assert_eq!(key_command("Return", None, true, false), KeyCmd::Newline);
        assert_eq!(key_command("Escape", None, false, false), KeyCmd::Cancel);
        assert_eq!(
            key_command("BackSpace", None, false, false),
            KeyCmd::Backspace
        );
    }

    #[test]
    fn input_has_no_length_limit() {
        let mut input = "x".repeat(100_000);
        insert_text(&mut input, "abcdef");
        assert_eq!(input.chars().count(), 100_006);
        assert!(input.ends_with("abcdef"));
    }

    /// A reply of `count` one-line paragraphs, `Point 1` to `Point count`.
    fn points(count: usize) -> String {
        (1..=count)
            .map(|n| format!("Point {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Message `seq` holding the reply `points(count)`.
    fn long_reply(seq: u64, count: usize) -> Message {
        Message {
            seq,
            text: points(count),
            ..msg(seq)
        }
    }

    /// Number of the first `Point` line in the top row.
    fn first_point(history: &History) -> usize {
        let rows = texts(history);
        let first = rows[0].lines().next().unwrap();
        first.trim_start_matches("Point ").parse().unwrap()
    }

    #[test]
    fn a_reply_taller_than_the_viewport_shows_its_newest_lines_by_default() {
        let mut store = Fake::new(0);
        let mut history = History::open(&mut store, 0).unwrap();
        history.push(long_reply(0, 36));
        history.resize(460.0, 300.0);
        let rows = texts(&history);
        assert_eq!(rows.len(), 1, "one reply fills the viewport");
        assert!(rows[0].ends_with("Point 36"), "newest line is visible");
        assert!(!rows[0].contains("Point 1\n"), "the top is scrolled away");
    }

    #[test]
    fn scrolling_by_lines_reveals_the_top_of_a_long_reply() {
        let mut store = Fake::new(0);
        let mut history = History::open(&mut store, 0).unwrap();
        history.push(long_reply(0, 36));
        history.resize(460.0, 300.0);
        history.scroll(&mut store, -1000).unwrap();
        assert_eq!(first_point(&history), 1);
        assert!(texts(&history)[0].starts_with("Point 1\n"));
    }

    #[test]
    fn a_wheel_notch_moves_a_long_reply_by_its_lines() {
        let mut store = Fake::new(0);
        let mut history = History::open(&mut store, 0).unwrap();
        history.push(long_reply(0, 36));
        history.resize(460.0, 300.0);
        let before = first_point(&history);
        history.scroll(&mut store, -3).unwrap();
        assert_eq!(first_point(&history), before - 3);
        history.scroll(&mut store, 3).unwrap();
        assert_eq!(first_point(&history), before);
    }

    #[test]
    fn a_page_moves_about_one_viewport_of_lines() {
        let mut store = Fake::new(0);
        let mut history = History::open(&mut store, 0).unwrap();
        history.push(long_reply(0, 36));
        history.resize(460.0, 300.0);
        let page = history.page_lines();
        assert_eq!(page, 13, "14 lines fit beside the padding; one overlaps");
        let before = first_point(&history);
        history.scroll(&mut store, -(page as isize)).unwrap();
        assert_eq!(first_point(&history), before - page);
    }

    #[test]
    fn a_streamed_reply_taller_than_the_viewport_keeps_its_newest_line_visible() {
        let mut store = Fake::new(0);
        let mut history = History::open(&mut store, 0).unwrap();
        history.resize(460.0, 300.0);
        history.set_pending(Some(String::new()));
        for n in 1..=36 {
            history.append_pending(&format!("Point {n}\n"));
        }
        let rows = texts(&history);
        assert!(
            rows.last().unwrap().contains("Point 36"),
            "newest line shown"
        );
        assert!(
            !rows.last().unwrap().contains("Point 1\n"),
            "top is scrolled away"
        );
    }

    #[test]
    fn long_replies_have_no_row_taller_than_the_budget() {
        let mut store = Fake::new(0);
        let mut history = History::open(&mut store, 0).unwrap();
        history.push(long_reply(0, 36));
        history.resize(460.0, 300.0);
        let rows = history.rows();
        assert!(!rows.is_empty() && rows.len() <= SLOTS);
        for row in &rows {
            assert!(whole_px(&row.text, history.extent.text_width) <= history.extent.budget);
        }
    }

    #[test]
    fn budget_limits_rows_when_bubbles_are_tall() {
        let mut store = Fake::new(40);
        let history = History::open(&mut store, 40).unwrap();
        let heights: usize = history
            .rows()
            .iter()
            .map(|row| whole_px(&row.text, history.extent.text_width))
            .sum();
        assert!(heights <= history.extent.budget);
        assert!(
            history.rows().len() < SLOTS,
            "rows must stop at the height budget"
        );
    }

    #[test]
    fn resizing_refits_history_and_keeps_the_latest_message() {
        let mut store = Fake::new(40);
        let mut history = History::open(&mut store, 40).unwrap();
        history.resize(290.0, 180.0);
        let narrow = history.rows().len();
        history.resize(740.0, 640.0);
        let wide = history.rows();
        assert!(wide.len() > narrow);
        assert_eq!(wide.last().unwrap().text, msg(39).text.as_str());
    }
}

/// Indices of `models` whose id contains `query`, ignoring case. An empty query keeps every id.
pub fn filter_models(models: &[String], query: &str) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    models
        .iter()
        .enumerate()
        .filter(|(_, id)| needle.is_empty() || id.to_lowercase().contains(&needle))
        .map(|(index, _)| index)
        .collect()
}

/// One row of the grouped model picker. A provider's models sit under its header row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuRow {
    Header(Provider),
    Model { provider: Provider, id: String },
}

/// Flattened picker rows for `groups`, in order. The query filters ids in every group, and a group
/// with no match is dropped together with its header.
pub fn menu_rows(groups: &[(Provider, &[String])], query: &str) -> Vec<MenuRow> {
    let mut rows = Vec::new();
    for (provider, ids) in groups {
        let matches = filter_models(ids, query);
        if matches.is_empty() {
            continue;
        }
        rows.push(MenuRow::Header(*provider));
        rows.extend(matches.into_iter().map(|index| MenuRow::Model {
            provider: *provider,
            id: ids[index].clone(),
        }));
    }
    rows
}

#[cfg(test)]
mod menu_rows_tests {
    use super::{MenuRow, menu_rows};
    use flamewm_assistant_core::Provider;

    fn ark() -> Vec<String> {
        ["lite", "flash", "pro"]
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    }

    fn proxy() -> Vec<String> {
        ["a/b:free", "c/d"]
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    }

    #[test]
    fn each_provider_group_starts_with_its_header() {
        let (ark, proxy) = (ark(), proxy());
        let rows = menu_rows(
            &[(Provider::Ark, &ark), (Provider::HermesProxy, &proxy)],
            "",
        );
        assert_eq!(rows.len(), 1 + 3 + 1 + 2);
        assert_eq!(rows[0], MenuRow::Header(Provider::Ark));
        assert_eq!(rows[4], MenuRow::Header(Provider::HermesProxy));
        assert_eq!(
            rows[5],
            MenuRow::Model {
                provider: Provider::HermesProxy,
                id: "a/b:free".into()
            }
        );
    }

    #[test]
    fn missing_proxy_group_has_no_header() {
        let ark = ark();
        let rows = menu_rows(&[(Provider::Ark, &ark)], "");
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|row| !matches!(
            row,
            MenuRow::Model {
                provider: Provider::HermesProxy,
                ..
            }
        )));
    }

    #[test]
    fn search_spans_groups_and_hides_groups_without_matches() {
        let (ark, proxy) = (ark(), proxy());
        let rows = menu_rows(
            &[(Provider::Ark, &ark), (Provider::HermesProxy, &proxy)],
            "free",
        );
        assert_eq!(
            rows,
            vec![
                MenuRow::Header(Provider::HermesProxy),
                MenuRow::Model {
                    provider: Provider::HermesProxy,
                    id: "a/b:free".into()
                },
            ]
        );
    }

    #[test]
    fn no_match_anywhere_is_empty() {
        let (ark, proxy) = (ark(), proxy());
        assert_eq!(
            menu_rows(
                &[(Provider::Ark, &ark), (Provider::HermesProxy, &proxy)],
                "zzz"
            )
            .len(),
            0
        );
    }
}

#[cfg(test)]
mod model_filter_tests {
    use super::filter_models;

    fn ids() -> Vec<String> {
        [
            "poolside/laguna:free",
            "openai/gpt-x",
            "Meta/Llama:FREE",
            "a/b-free-plus",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect()
    }

    #[test]
    fn empty_query_keeps_everything_in_order() {
        assert_eq!(filter_models(&ids(), ""), vec![0, 1, 2, 3]);
        assert_eq!(filter_models(&ids(), "   "), vec![0, 1, 2, 3]);
    }

    #[test]
    fn substring_match_is_case_insensitive() {
        assert_eq!(filter_models(&ids(), "free"), vec![0, 2, 3]);
        assert_eq!(filter_models(&ids(), "GPT"), vec![1]);
        assert_eq!(filter_models(&ids(), "llama:f"), vec![2]);
    }

    #[test]
    fn no_match_is_empty() {
        assert_eq!(filter_models(&ids(), "zzz").len(), 0);
    }

    use super::{INPUT_BOX_PX, INPUT_MAX_LINES, INPUT_PX, composer};

    const BOX_W: f32 = 300.0;

    fn line_h() -> f32 {
        flamewm_render_core::layout_text(
            "x",
            INPUT_PX,
            100.0,
            flamewm_render_core::TextWrap::Wrap,
            false,
        )
        .line_height
    }

    #[test]
    fn empty_composer_is_one_centred_line() {
        let c = composer("", BOX_W);
        assert_eq!(c.box_h, INPUT_BOX_PX);
        assert_eq!(c.caret.0, 0.0);
        // The caret bar is centred on the single line box (relative to the text block).
        let centre = line_h() / 2.0;
        assert!((c.caret.1 + c.caret_h / 2.0 - centre).abs() < 0.01);
    }

    #[test]
    fn caret_follows_the_last_glyph_on_its_line() {
        let short = composer("hi", BOX_W);
        let longer = composer("hi there", BOX_W);
        assert!(longer.caret.0 > short.caret.0);
        let trailing = composer("hi ", BOX_W);
        assert!(
            trailing.caret.0 > short.caret.0,
            "a trailing space moves the caret"
        );
        let line = flamewm_render_core::layout_text(
            "hi there",
            INPUT_PX,
            longer.text_w,
            flamewm_render_core::TextWrap::Wrap,
            false,
        );
        assert_eq!(longer.caret.0, line.lines[0].width);
    }

    #[test]
    fn wrapped_input_grows_and_caret_moves_to_the_new_line() {
        let one = composer("word", BOX_W);
        let text = "word ".repeat(40);
        let many = composer(&text, BOX_W);
        assert!(many.box_h > one.box_h, "box grows as text wraps");
        assert!(many.box_h <= INPUT_BOX_PX + (INPUT_MAX_LINES - 1) as f32 * line_h() + 0.01);
        let lines = (many.text_h / line_h()).round() as usize;
        assert!(lines > 1);
        // The caret sits on the last wrapped line, inside the box.
        let last_line_centre = (lines - 1) as f32 * line_h() + line_h() / 2.0;
        assert!((many.caret.1 + many.caret_h / 2.0 - last_line_centre).abs() < 0.01);
        let top = many.text_top + many.caret.1;
        assert!(top >= 0.0 && top + many.caret_h <= many.box_h + 0.01);
    }

    #[test]
    fn overflowing_input_scrolls_to_the_tail() {
        let text = "x\n".repeat(20);
        let c = composer(&text, BOX_W);
        assert_eq!(
            c.box_h,
            INPUT_BOX_PX + (INPUT_MAX_LINES - 1) as f32 * line_h()
        );
        assert!(c.text_top < 0.0, "text is scrolled up");
        // Caret stays on the newest (last) line, visible in the box.
        let top = c.text_top + c.caret.1;
        assert!(top >= 0.0 && top + c.caret_h <= c.box_h + 0.01);
        let inset = (INPUT_BOX_PX - line_h()) / 2.0;
        assert!(
            (c.text_top + c.text_h + inset - c.box_h).abs() < 0.01,
            "tail aligns to the box bottom"
        );
    }
}
