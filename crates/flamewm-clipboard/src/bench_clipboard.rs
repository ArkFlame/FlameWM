//! Benchmarks of clipboard payload encoding, parsing and the keeper history.

use std::hint::black_box;
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use flamewm_api::uri::percent_encode_path;

use crate::FileOp;
use crate::codec;
use crate::history::{ClipHistory, Item};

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
