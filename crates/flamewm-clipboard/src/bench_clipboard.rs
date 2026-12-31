//! Benchmarks of clipboard payload encoding, parsing and the keeper history.
//!
#![allow(clippy::manual_assert_eq, clippy::naive_bytecount, clippy::linkedlist)] // bench scaffolding

use std::collections::{BTreeMap, LinkedList, VecDeque};
use std::hint::black_box;
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use flamewm_api::uri::percent_encode_path;

use flamewm_api::clipboard::ClipboardHistoryEntry;

use crate::codec;
use crate::history::MAX_BYTES;
use crate::history::MAX_ITEMS;
use crate::history::{ClipHistory, Item};
use crate::{FileOp, MAX_ITEM_BYTES};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;

fn paths(count: usize) -> Vec<PathBuf> {
    (0..count)
        .map(|i| PathBuf::from(format!("/data/My Documents/report #{i} (final).pdf")))
        .collect()
}

/// The bytes behind one payload representation.
trait Raw {
    fn raw(&self) -> &[u8];
}

macro_rules! raw {
    ($($holder:ty),*) => {
        $(impl Raw for $holder {
            fn raw(&self) -> &[u8] {
                &self[..]
            }
        })*
    };
}
raw!(Vec<u8>, &[u8], Arc<[u8]>, Rc<[u8]>);

macro_rules! raw_nested {
    ($($holder:ty),*) => {
        $(impl Raw for $holder {
            fn raw(&self) -> &[u8] {
                self.as_slice()
            }
        })*
    };
}
raw_nested!(Arc<Vec<u8>>, Rc<Vec<u8>>, Arc<codec::Secret>);

impl Raw for Arc<str> {
    fn raw(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl Raw for Arc<Box<[u8]>> {
    fn raw(&self) -> &[u8] {
        &self[..]
    }
}

/// Target names and owned bytes, the comparable form of every payload representation.
fn flat<B: Raw>(
    targets: impl IntoIterator<Item = (&'static str, B)>,
) -> Vec<(&'static str, Vec<u8>)> {
    targets
        .into_iter()
        .map(|(name, bytes)| (name, bytes.raw().to_vec()))
        .collect()
}

fn current_flat(payloads: codec::Payloads) -> Vec<(&'static str, Vec<u8>)> {
    payloads
        .iter()
        .map(|(name, bytes)| (*name, bytes.to_vec()))
        .collect()
}

const TEXT_TARGETS: [&str; 5] = [
    "UTF8_STRING",
    codec::TEXT_PLAIN_CHARSET_UTF8,
    codec::TEXT_PLAIN,
    codec::TEXT,
    "STRING",
];

fn targets(text: &str) -> &'static [&'static str] {
    &TEXT_TARGETS[..if text.is_ascii() { 5 } else { 4 }]
}

/// Asserts one text representation against production, then times it.
macro_rules! text_variant {
    ($text:ident, $bytes:ident, $name:expr, $make:expr) => {
        assert!(
            flat($make(black_box($text.as_str()))) == current_flat(codec::text_payloads(&$text)),
            "{}",
            $name
        );
        bench("clip_text_payloads", $name, $bytes, || {
            black_box($make(black_box($text.as_str())));
        });
    };
}

fn shared_with<B: Clone>(text: &str, bytes: B) -> Vec<(&'static str, B)> {
    targets(text)
        .iter()
        .map(|&name| (name, bytes.clone()))
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_text_copy() {
    for bytes in [64, 4 << 20] {
        let text = "clipboard text\n".repeat(bytes / 15 + 1);
        bench("clip_text_payloads", "current", bytes, || {
            black_box(codec::text_payloads(black_box(&text)));
        });
        text_variant!(text, bytes, "copy_per_target", |t: &str| {
            targets(t)
                .iter()
                .map(|&name| (name, t.as_bytes().to_vec()))
                .collect::<Vec<_>>()
        });
        text_variant!(text, bytes, "arc_vec", |t: &str| {
            shared_with(t, Arc::new(t.as_bytes().to_vec()))
        });
        text_variant!(text, bytes, "arc_slice", |t: &str| {
            shared_with(t, Arc::<[u8]>::from(t.as_bytes()))
        });
        text_variant!(text, bytes, "arc_str", |t: &str| {
            shared_with(t, Arc::<str>::from(t))
        });
        text_variant!(text, bytes, "rc_slice", |t: &str| {
            shared_with(t, Rc::<[u8]>::from(t.as_bytes()))
        });
        text_variant!(text, bytes, "rc_vec", |t: &str| {
            shared_with(t, Rc::new(t.as_bytes().to_vec()))
        });
        text_variant!(text, bytes, "arc_boxed_slice", |t: &str| {
            shared_with(t, Arc::new(Box::<[u8]>::from(t.as_bytes())))
        });
        text_variant!(text, bytes, "secret_extend", |t: &str| {
            let mut out = Vec::with_capacity(t.len());
            out.extend(t.bytes());
            shared_with(t, Arc::new(out))
        });
        text_variant!(text, bytes, "secret_per_target", |t: &str| {
            targets(t)
                .iter()
                .map(|&name| (name, codec::shared(t.as_bytes().to_vec())))
                .collect::<Vec<_>>()
        });
        {
            let borrowed = |name: &'static str| (name, text.as_bytes());
            assert!(
                flat(targets(&text).iter().map(|&name| borrowed(name)))
                    == current_flat(codec::text_payloads(&text))
            );
            bench("clip_text_payloads", "borrowed", bytes, || {
                black_box(
                    targets(black_box(&text))
                        .iter()
                        .map(|&name| borrowed(name))
                        .collect::<Vec<_>>(),
                );
            });
        }
    }
}

type Encode = fn(&[PathBuf]) -> [Vec<u8>; 4];

/// Percent encoding equal to `percent_encode_path`, appending in place.
fn push_encoded(out: &mut Vec<u8>, path: &Path) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(byte);
        } else {
            out.extend_from_slice(&[
                b'%',
                HEX[usize::from(byte >> 4)],
                HEX[usize::from(byte & 0x0f)],
            ]);
        }
    }
}

fn uris(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|path| {
            format!(
                "file://{}",
                percent_encode_path(path.as_os_str().as_bytes())
            )
        })
        .collect()
}

fn assemble(paths: &[PathBuf], list: Vec<u8>, gnome: Vec<u8>) -> [Vec<u8>; 4] {
    [
        list,
        gnome,
        codec::kde_cut(FileOp::Copy).to_vec(),
        codec::text_plain(paths),
    ]
}

fn from_uris(paths: &[PathBuf], uris: &[String]) -> [Vec<u8>; 4] {
    let mut list = uris.join("\r\n");
    if !uris.is_empty() {
        list.push_str("\r\n");
    }
    let mut gnome = String::from("copy");
    for uri in uris {
        gnome.push('\n');
        gnome.push_str(uri);
    }
    assemble(paths, list.into_bytes(), gnome.into_bytes())
}

fn encode_join(paths: &[PathBuf]) -> [Vec<u8>; 4] {
    from_uris(paths, &uris(paths))
}

fn encode_direct(paths: &[PathBuf]) -> [Vec<u8>; 4] {
    let mut list = Vec::new();
    let mut gnome = b"copy".to_vec();
    for path in paths {
        list.extend_from_slice(b"file://");
        push_encoded(&mut list, path);
        list.extend_from_slice(b"\r\n");
        gnome.extend_from_slice(b"\nfile://");
        push_encoded(&mut gnome, path);
    }
    assemble(paths, list, gnome)
}

fn encode_presized(paths: &[PathBuf]) -> [Vec<u8>; 4] {
    let bound: usize = paths.iter().map(|p| p.as_os_str().len() * 3 + 9).sum();
    let mut list = Vec::with_capacity(bound);
    let mut gnome = Vec::with_capacity(bound + 4);
    gnome.extend_from_slice(b"copy");
    for path in paths {
        list.extend_from_slice(b"file://");
        let start = list.len();
        push_encoded(&mut list, path);
        gnome.extend_from_slice(b"\nfile://");
        gnome.extend_from_slice(&list[start..]);
        list.extend_from_slice(b"\r\n");
    }
    assemble(paths, list, gnome)
}

fn encode_derive_gnome(paths: &[PathBuf]) -> [Vec<u8>; 4] {
    let list = codec::uri_list(paths);
    let mut gnome = b"copy".to_vec();
    for line in list.split(|&b| b == b'\n').filter(|line| !line.is_empty()) {
        gnome.push(b'\n');
        gnome.extend_from_slice(&line[..line.len() - 1]);
    }
    assemble(paths, list, gnome)
}

fn encode_derive_list(paths: &[PathBuf]) -> [Vec<u8>; 4] {
    let gnome = codec::gnome_files(FileOp::Copy, paths);
    let mut list = Vec::with_capacity(gnome.len() + paths.len());
    for line in gnome.split(|&b| b == b'\n').skip(1) {
        list.extend_from_slice(line);
        list.extend_from_slice(b"\r\n");
    }
    assemble(paths, list, gnome)
}

fn encode_concat(paths: &[PathBuf]) -> [Vec<u8>; 4] {
    let uris = uris(paths);
    let list = uris
        .iter()
        .map(|u| [u.as_str(), "\r\n"].concat())
        .collect::<String>();
    let gnome = std::iter::once("copy")
        .chain(uris.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    assemble(paths, list.into_bytes(), gnome.into_bytes())
}

fn encode_write(paths: &[PathBuf]) -> [Vec<u8>; 4] {
    let mut list = Vec::new();
    let mut gnome = b"copy".to_vec();
    for uri in uris(paths) {
        let _ = write!(list, "{uri}\r\n");
        let _ = write!(gnome, "\n{uri}");
    }
    assemble(paths, list, gnome)
}

fn encode_two_threads(paths: &[PathBuf]) -> [Vec<u8>; 4] {
    std::thread::scope(|scope| {
        let list = scope.spawn(|| codec::uri_list(paths));
        let gnome = codec::gnome_files(FileOp::Copy, paths);
        let list = list.join().unwrap_or_default();
        assemble(paths, list, gnome)
    })
}

fn encode_chunked(paths: &[PathBuf]) -> [Vec<u8>; 4] {
    let list: Vec<u8> = paths.chunks(64).flat_map(codec::uri_list).collect();
    let mut gnome = b"copy".to_vec();
    for chunk in paths.chunks(64) {
        gnome.extend_from_slice(&codec::gnome_files(FileOp::Copy, chunk)[4..]);
    }
    assemble(paths, list, gnome)
}

fn encode_fold(paths: &[PathBuf]) -> [Vec<u8>; 4] {
    let (list, gnome) = uris(paths).iter().fold(
        (String::new(), String::from("copy")),
        |(mut list, mut gnome), uri| {
            list += uri;
            list += "\r\n";
            gnome += "\n";
            gnome += uri;
            (list, gnome)
        },
    );
    assemble(paths, list.into_bytes(), gnome.into_bytes())
}

/// The production encoding before: each path percent-encoded once per payload.
fn encode_two_passes(paths: &[PathBuf]) -> [Vec<u8>; 4] {
    assemble(
        paths,
        codec::uri_list(paths),
        codec::gnome_files(FileOp::Copy, paths),
    )
}

const ENCODES: [(&str, Encode); 11] = [
    ("two_passes", encode_two_passes),
    ("join", encode_join),
    ("direct_bytes", encode_direct),
    ("presized_encode_once", encode_presized),
    ("derive_gnome", encode_derive_gnome),
    ("derive_list", encode_derive_list),
    ("concat", encode_concat),
    ("write_fmt", encode_write),
    ("two_threads", encode_two_threads),
    ("chunked", encode_chunked),
    ("fold", encode_fold),
];

#[test]
#[ignore = "benchmark"]
fn bench_file_copy() {
    for count in [1, 5_000] {
        let files = paths(count);
        let current: Vec<Vec<u8>> = codec::payloads(&files, FileOp::Copy)
            .iter()
            .map(|(_, bytes)| bytes.to_vec())
            .collect();
        for (name, encode) in ENCODES {
            assert!(encode(&files)[..] == current[..], "{name}");
        }
        bench("clip_file_encode", "current", count, || {
            black_box(codec::payloads(black_box(&files), FileOp::Copy));
        });
        for (name, encode) in ENCODES {
            bench("clip_file_encode", name, count, || {
                black_box(encode(black_box(&files)));
            });
        }
        let list = codec::uri_list(&files);
        bench("clip_file_parse", "current_uri_list", count, || {
            black_box(codec::parse_uri_list(black_box(&list)));
        });
        let gnome = codec::gnome_files(FileOp::Cut, &files);
        bench("clip_file_parse", "current_gnome", count, || {
            black_box(codec::parse_gnome_files(black_box(&gnome)));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_history() {
    for bytes in [64, 1 << 20] {
        let texts = ["a".repeat(bytes), "b".repeat(bytes)];
        let mut history = ClipHistory::new();
        let mut turn = 0;
        bench("clip_history_push", "current", bytes, || {
            turn ^= 1;
            black_box(history.push(Item::Text(texts[turn].clone())));
        });
        bench("clip_history_push", "clone_only", bytes, || {
            turn ^= 1;
            black_box(texts[turn].clone());
        });
        bench("clip_history_list", "current", bytes, || {
            black_box(history.listing());
        });
        bench("clip_history_list", "revision_check", bytes, || {
            black_box(history.revision());
        });
    }
}

type ParseUris = fn(&[u8]) -> Vec<PathBuf>;

fn keep_line(line: &str) -> Option<PathBuf> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        None
    } else {
        codec::parse_file_uri(line)
    }
}

fn utf8(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap_or("")
}

fn parse_for_loop(bytes: &[u8]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in utf8(bytes).lines() {
        out.extend(keep_line(line));
    }
    out
}

fn parse_presized(bytes: &[u8]) -> Vec<PathBuf> {
    let lines = bytes.iter().filter(|&&b| b == b'\n').count() + 1;
    let mut out = Vec::with_capacity(lines);
    out.extend(utf8(bytes).lines().filter_map(keep_line));
    out
}

fn parse_split_newline(bytes: &[u8]) -> Vec<PathBuf> {
    utf8(bytes).split('\n').filter_map(keep_line).collect()
}

fn parse_split_crlf(bytes: &[u8]) -> Vec<PathBuf> {
    utf8(bytes)
        .split_terminator("\r\n")
        .flat_map(str::lines)
        .filter_map(keep_line)
        .collect()
}

fn parse_byte_split(bytes: &[u8]) -> Vec<PathBuf> {
    if std::str::from_utf8(bytes).is_err() {
        return Vec::new();
    }
    bytes
        .split(|&b| b == b'\n')
        .filter_map(|line| keep_line(utf8(line)))
        .collect()
}

fn parse_fold(bytes: &[u8]) -> Vec<PathBuf> {
    utf8(bytes).lines().fold(Vec::new(), |mut out, line| {
        out.extend(keep_line(line));
        out
    })
}

fn parse_two_passes(bytes: &[u8]) -> Vec<PathBuf> {
    let lines: Vec<&str> = utf8(bytes).lines().collect();
    lines.into_iter().filter_map(keep_line).collect()
}

fn parse_two_threads(bytes: &[u8]) -> Vec<PathBuf> {
    let text = utf8(bytes);
    let half = text.len() / 2;
    let cut = text.as_bytes()[half..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(text.len(), |at| half + at + 1);
    let (head, tail) = text.split_at(cut);
    std::thread::scope(|scope| {
        let second = scope.spawn(|| tail.lines().filter_map(keep_line).collect::<Vec<_>>());
        let mut out: Vec<PathBuf> = head.lines().filter_map(keep_line).collect();
        out.extend(second.join().unwrap_or_default());
        out
    })
}

#[test]
#[ignore = "benchmark"]
fn bench_parse_variants() {
    let variants: [(&str, ParseUris); 8] = [
        ("for_loop", parse_for_loop),
        ("presized", parse_presized),
        ("split_newline", parse_split_newline),
        ("split_crlf", parse_split_crlf),
        ("byte_split", parse_byte_split),
        ("fold", parse_fold),
        ("two_passes", parse_two_passes),
        ("two_threads", parse_two_threads),
    ];
    for count in [1, 5_000] {
        let list = codec::uri_list(&paths(count));
        let expected = codec::parse_uri_list(&list);
        for (name, parse) in variants {
            assert_eq!(parse(&list), expected, "{name} {count}");
            bench("clip_file_parse", name, count, || {
                black_box(parse(black_box(&list)));
            });
        }
    }
}

/// `(id, preview, text)` of one kept item.
type Kept = (u64, String, String);

/// Containers for a text-only history model; the newest item is the front.
trait Store: Default {
    fn front(&self) -> Option<&Kept>;
    fn push_front(&mut self, kept: Kept);
    fn pop_back(&mut self) -> Option<Kept>;
    fn count(&self) -> usize;
    fn newest_first(&self) -> impl Iterator<Item = &Kept>;
}

#[derive(Default)]
struct Deque(VecDeque<Kept>);

impl Store for Deque {
    fn front(&self) -> Option<&Kept> {
        self.0.front()
    }
    fn push_front(&mut self, kept: Kept) {
        self.0.push_front(kept);
    }
    fn pop_back(&mut self) -> Option<Kept> {
        self.0.pop_back()
    }
    fn count(&self) -> usize {
        self.0.len()
    }
    fn newest_first(&self) -> impl Iterator<Item = &Kept> {
        self.0.iter()
    }
}

#[derive(Default)]
struct VecTail(Vec<Kept>);

impl Store for VecTail {
    fn front(&self) -> Option<&Kept> {
        self.0.last()
    }
    fn push_front(&mut self, kept: Kept) {
        self.0.push(kept);
    }
    fn pop_back(&mut self) -> Option<Kept> {
        (!self.0.is_empty()).then(|| self.0.remove(0))
    }
    fn count(&self) -> usize {
        self.0.len()
    }
    fn newest_first(&self) -> impl Iterator<Item = &Kept> {
        self.0.iter().rev()
    }
}

#[derive(Default)]
struct VecHead(Vec<Kept>);

impl Store for VecHead {
    fn front(&self) -> Option<&Kept> {
        self.0.first()
    }
    fn push_front(&mut self, kept: Kept) {
        self.0.insert(0, kept);
    }
    fn pop_back(&mut self) -> Option<Kept> {
        self.0.pop()
    }
    fn count(&self) -> usize {
        self.0.len()
    }
    fn newest_first(&self) -> impl Iterator<Item = &Kept> {
        self.0.iter()
    }
}

#[derive(Default)]
struct List(LinkedList<Kept>);

impl Store for List {
    fn front(&self) -> Option<&Kept> {
        self.0.front()
    }
    fn push_front(&mut self, kept: Kept) {
        self.0.push_front(kept);
    }
    fn pop_back(&mut self) -> Option<Kept> {
        self.0.pop_back()
    }
    fn count(&self) -> usize {
        self.0.len()
    }
    fn newest_first(&self) -> impl Iterator<Item = &Kept> {
        self.0.iter()
    }
}

#[derive(Default)]
struct ById(BTreeMap<u64, Kept>);

impl Store for ById {
    fn front(&self) -> Option<&Kept> {
        self.0.values().next_back()
    }
    fn push_front(&mut self, kept: Kept) {
        self.0.insert(kept.0, kept);
    }
    fn pop_back(&mut self) -> Option<Kept> {
        self.0.pop_first().map(|e| e.1)
    }
    fn count(&self) -> usize {
        self.0.len()
    }
    fn newest_first(&self) -> impl Iterator<Item = &Kept> {
        self.0.values().rev()
    }
}

#[derive(Default)]
struct BoxedDeque(VecDeque<Box<Kept>>);

impl Store for BoxedDeque {
    fn front(&self) -> Option<&Kept> {
        self.0.front().map(|k| &**k)
    }
    fn push_front(&mut self, kept: Kept) {
        self.0.push_front(Box::new(kept));
    }
    fn pop_back(&mut self) -> Option<Kept> {
        self.0.pop_back().map(|k| *k)
    }
    fn count(&self) -> usize {
        self.0.len()
    }
    fn newest_first(&self) -> impl Iterator<Item = &Kept> {
        self.0.iter().map(|k| &**k)
    }
}

/// Fixed ring with one spare slot for the push that precedes eviction.
struct Ring {
    slots: [Option<Kept>; MAX_ITEMS + 1],
    head: usize,
    len: usize,
}

impl Default for Ring {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| None),
            head: 0,
            len: 0,
        }
    }
}

impl Store for Ring {
    fn front(&self) -> Option<&Kept> {
        self.slots[self.head].as_ref()
    }
    fn push_front(&mut self, kept: Kept) {
        self.head = (self.head + MAX_ITEMS) % (MAX_ITEMS + 1);
        self.slots[self.head] = Some(kept);
        self.len += 1;
    }
    fn pop_back(&mut self) -> Option<Kept> {
        self.len = self.len.checked_sub(1)?;
        self.slots[(self.head + self.len) % (MAX_ITEMS + 1)].take()
    }
    fn count(&self) -> usize {
        self.len
    }
    fn newest_first(&self) -> impl Iterator<Item = &Kept> {
        (0..self.len).filter_map(|i| self.slots[(self.head + i) % (MAX_ITEMS + 1)].as_ref())
    }
}

/// Entries stay put in a slab; only their slot numbers move.
#[derive(Default)]
struct Slab {
    slots: Vec<Option<Kept>>,
    free: Vec<usize>,
    order: VecDeque<usize>,
}

impl Store for Slab {
    fn front(&self) -> Option<&Kept> {
        self.order.front().and_then(|&at| self.slots[at].as_ref())
    }
    fn push_front(&mut self, kept: Kept) {
        let at = self.free.pop().unwrap_or_else(|| {
            self.slots.push(None);
            self.slots.len() - 1
        });
        self.slots[at] = Some(kept);
        self.order.push_front(at);
    }
    fn pop_back(&mut self) -> Option<Kept> {
        let at = self.order.pop_back()?;
        self.free.push(at);
        self.slots[at].take()
    }
    fn count(&self) -> usize {
        self.order.len()
    }
    fn newest_first(&self) -> impl Iterator<Item = &Kept> {
        self.order.iter().filter_map(|&at| self.slots[at].as_ref())
    }
}

#[derive(Default)]
struct Model<S: Store> {
    store: S,
    bytes: usize,
    last_id: u64,
}

impl<S: Store> Model<S> {
    fn push(&mut self, text: String) -> bool {
        if text.is_empty()
            || text.len() > MAX_ITEM_BYTES
            || self.store.front().is_some_and(|k| k.2 == text)
        {
            codec::wipe_bytes(&mut text.into_bytes());
            return false;
        }
        self.bytes += text.len();
        self.last_id += 1;
        let preview = flamewm_api::clipboard::preview(&text);
        self.store.push_front((self.last_id, preview, text));
        while self.store.count() > MAX_ITEMS || self.bytes > MAX_BYTES {
            let Some((_, preview, text)) = self.store.pop_back() else {
                break;
            };
            self.bytes -= text.len();
            codec::wipe_bytes(&mut preview.into_bytes());
            codec::wipe_bytes(&mut text.into_bytes());
        }
        true
    }

    fn listing(&self) -> Vec<ClipboardHistoryEntry> {
        self.store
            .newest_first()
            .map(|k| ClipboardHistoryEntry {
                id: k.0,
                preview: k.1.clone(),
                len: k.2.len(),
            })
            .collect()
    }
}

fn run_model<S: Store>(name: &str, bytes: usize, texts: &[String; 2]) {
    let mut history = ClipHistory::new();
    let mut model = Model::<S>::default();
    // Past both caps, with one duplicate push.
    for turn in 0..MAX_ITEMS * 2 + 3 {
        let text = &texts[(turn - usize::from(turn == 3)) % 2];
        assert_eq!(
            model.push(text.clone()),
            history.push(Item::Text(text.clone())),
            "{name} {bytes}"
        );
    }
    assert_eq!(model.listing(), history.listing(), "{name} {bytes}");
    let mut turn = usize::from(model.store.front().is_some_and(|k| k.2 == texts[1]));
    bench("clip_history_push", name, bytes, || {
        turn ^= 1;
        black_box(model.push(texts[turn].clone()));
    });
    bench("clip_history_list", name, bytes, || {
        black_box(model.listing());
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_history_variants() {
    for bytes in [64, 1 << 20] {
        let texts = ["a".repeat(bytes), "b".repeat(bytes)];
        run_model::<Deque>("vecdeque", bytes, &texts);
        run_model::<VecTail>("vec_tail", bytes, &texts);
        run_model::<VecHead>("vec_head", bytes, &texts);
        run_model::<List>("linked_list", bytes, &texts);
        run_model::<ById>("btree_by_id", bytes, &texts);
        run_model::<BoxedDeque>("boxed_deque", bytes, &texts);
        run_model::<Ring>("fixed_ring", bytes, &texts);
        run_model::<Slab>("slab", bytes, &texts);
    }
}
