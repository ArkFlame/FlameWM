//! Pure clipboard payload encoding and parsing. No X11 access happens here.

use std::fmt;
use std::ops::Deref;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use flamewm_api::uri::{percent_decode_bytes, percent_encode_path};

use crate::FileOp;

pub const URI_LIST: &str = "text/uri-list";
pub const GNOME_FILES: &str = "x-special/gnome-copied-files";
pub const KDE_CUT: &str = "application/x-kde-cutselection";
pub const TEXT_PLAIN: &str = "text/plain";
pub const TEXT_PLAIN_CHARSET_UTF8: &str = "text/plain;charset=utf-8";
pub const TEXT: &str = "TEXT";

/// Appends the `file://` URI for `path` to `uri`. Every byte outside the unreserved set is
/// percent-encoded, so spaces, `#`, `%`, newlines and UTF-8 bytes all survive.
fn push_file_uri(uri: &mut String, path: &Path) {
    uri.push_str("file://");
    uri.push_str(&percent_encode_path(path.as_os_str().as_bytes()));
}

/// `file://` URI for an absolute path. Every byte outside the unreserved set is
/// percent-encoded, so spaces, `#`, `%`, newlines and UTF-8 bytes all survive.
#[cfg(test)]
pub fn file_uri(path: &Path) -> String {
    let mut uri = String::with_capacity(7 + path.as_os_str().as_bytes().len());
    push_file_uri(&mut uri, path);
    uri
}

/// Parses a local `file://` URI into an absolute path. Other schemes, remote hosts
/// and malformed percent escapes yield `None`.
pub fn parse_file_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let slash = rest.find('/')?;
    let host = &rest[..slash];
    if !host.is_empty() && host != "localhost" {
        return None;
    }
    let bytes = percent_decode_bytes(&rest.as_bytes()[slash..])?;
    if bytes.contains(&0) {
        return None;
    }
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

/// `text/uri-list` per RFC 2483: CRLF-terminated URIs.
#[cfg(test)]
pub fn uri_list(paths: &[PathBuf]) -> Vec<u8> {
    let mut text = String::new();
    for path in paths {
        push_file_uri(&mut text, path);
        text.push_str("\r\n");
    }
    text.into_bytes()
}

/// Reads `text/uri-list`, skipping blanks and `#` comments and ignoring non-file URIs.
pub fn parse_uri_list(bytes: &[u8]) -> Vec<PathBuf> {
    // Lossy decoding would turn foreign raw bytes into U+FFFD and name a different file; refuse.
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Vec::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(parse_file_uri)
        .collect()
}

/// `x-special/gnome-copied-files`: an operation line followed by one URI per line.
#[cfg(test)]
pub fn gnome_files(op: FileOp, paths: &[PathBuf]) -> Vec<u8> {
    let mut text = String::from(op_word(op));
    for path in paths {
        text.push('\n');
        push_file_uri(&mut text, path);
    }
    text.into_bytes()
}

pub fn parse_gnome_files(bytes: &[u8]) -> Option<(FileOp, Vec<PathBuf>)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text.lines().map(|line| line.trim_end_matches('\0'));
    let op = match lines.next()?.trim() {
        "copy" => FileOp::Copy,
        "cut" => FileOp::Cut,
        _ => return None,
    };
    let paths = lines
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(parse_file_uri)
        .collect();
    Some((op, paths))
}

fn op_word(op: FileOp) -> &'static str {
    match op {
        FileOp::Copy => "copy",
        FileOp::Cut => "cut",
    }
}

/// `application/x-kde-cutselection`: "1" marks a cut, "0" a copy.
pub fn kde_cut(op: FileOp) -> &'static [u8] {
    match op {
        FileOp::Copy => b"0",
        FileOp::Cut => b"1",
    }
}

/// Anything other than "1" (including empty) is a copy.
pub fn parse_kde_cut(bytes: &[u8]) -> FileOp {
    if bytes.trim_ascii() == b"1" {
        FileOp::Cut
    } else {
        FileOp::Copy
    }
}

/// `text/plain` fallback: one raw path per line.
pub fn text_plain(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = Vec::new();
    for path in paths {
        out.extend_from_slice(path.as_os_str().as_bytes());
        out.push(b'\n');
    }
    out
}

/// Overwrites `bytes` before its allocation is freed. Dropping a buffer only deallocates: the heap
/// block keeps the clipboard bytes until a later allocation reuses it, so a cleared or evicted entry
/// would stay readable in freed memory.
pub(crate) fn wipe_bytes(bytes: &mut [u8]) {
    bytes.fill(0);
    // A plain dead store could be optimized away; observing the buffer keeps the overwrite.
    let _ = std::hint::black_box(&*bytes);
}

/// Clipboard bytes that are wiped when their last holder drops them. The history and the owner
/// thread share one allocation (see `history::Item::payloads`), so the wipe happens once, when the
/// final `Arc` goes, instead of after each copy.
pub struct Secret(Vec<u8>);

impl Drop for Secret {
    fn drop(&mut self) {
        wipe_bytes(&mut self.0);
    }
}

impl Deref for Secret {
    type Target = Vec<u8>;

    fn deref(&self) -> &Vec<u8> {
        &self.0
    }
}

impl PartialEq for Secret {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for Secret {}

impl fmt::Debug for Secret {
    /// Length only: the bytes may be a password manager's secret.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret({} bytes)", self.0.len())
    }
}

/// Wraps `bytes` as a shared, self-wiping payload.
pub fn shared(bytes: Vec<u8>) -> Arc<Secret> {
    Arc::new(Secret(bytes))
}

/// Clipboard target entries: MIME target name and its shared payload bytes.
pub type Payloads = Vec<(&'static str, Arc<Secret>)>;

/// Every file-clipboard target the owner advertises, in publication order.
pub fn payloads(paths: &[PathBuf], op: FileOp) -> Payloads {
    // Each path is percent-encoded once, into the URI list, and copied from there into the GNOME
    // payload. The bytes equal `uri_list` and `gnome_files`.
    let bound: usize = paths.iter().map(|p| p.as_os_str().len() + 9).sum();
    let mut list = String::with_capacity(bound);
    let mut gnome = String::with_capacity(bound + 4);
    gnome.push_str(op_word(op));
    for path in paths {
        let start = list.len();
        push_file_uri(&mut list, path);
        gnome.push('\n');
        gnome.push_str(&list[start..]);
        list.push_str("\r\n");
    }
    vec![
        (URI_LIST, shared(list.into_bytes())),
        (GNOME_FILES, shared(gnome.into_bytes())),
        (KDE_CUT, shared(kde_cut(op).to_vec())),
        (TEXT_PLAIN, shared(text_plain(paths))),
    ]
}

pub const IMAGE_PNG: &str = "image/png";
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Whether `bytes` start with the PNG signature.
pub fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(PNG_SIGNATURE)
}

/// `image/png` target. Returns `None` unless `png` starts with the PNG signature.
pub fn png_payloads(png: &[u8]) -> Option<Payloads> {
    png_payloads_owned(png.to_vec())
}

/// `image/png` target taking ownership of the bytes, so the PNG is not copied again.
pub fn png_payloads_owned(png: Vec<u8>) -> Option<Payloads> {
    is_png(&png).then(|| vec![(IMAGE_PNG, shared(png))])
}

/// Text targets: UTF-8 targets (`UTF8_STRING`, `text/plain;charset=utf-8`, `text/plain`, `TEXT`)
/// always, `STRING` only for ASCII text (its Latin-1 meaning would corrupt UTF-8 bytes). Modern
/// toolkits (Chromium, Qt, GTK) advertise the `text/plain` family; legacy X11 clients use
/// `TEXT`/`STRING`. Bytes are copied once into a shared allocation that every target reuses.
pub fn text_payloads(text: &str) -> Payloads {
    let bytes = shared(text.as_bytes().to_vec());
    let mut payloads = vec![
        ("UTF8_STRING", Arc::clone(&bytes)),
        (TEXT_PLAIN_CHARSET_UTF8, Arc::clone(&bytes)),
        (TEXT_PLAIN, Arc::clone(&bytes)),
        (TEXT, Arc::clone(&bytes)),
    ];
    if text.is_ascii() {
        payloads.push(("STRING", bytes));
    }
    payloads
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn encodes_spaces_hash_percent_unicode_and_newline() {
        assert_eq!(
            file_uri(&path("/tmp/a b#%ü\nx")),
            "file:///tmp/a%20b%23%25%C3%BC%0Ax"
        );
        assert_eq!(file_uri(&path("/a-._~/Z9")), "file:///a-._~/Z9");
    }

    #[test]
    fn decodes_round_trip_and_hex_case() {
        for raw in ["/tmp/a b#%ü\nx", "/", "/x/ünï cödé/€.txt", "/a%2Fb"] {
            assert_eq!(parse_file_uri(&file_uri(&path(raw))), Some(path(raw)));
        }
        assert_eq!(parse_file_uri("file:///%c3%bc"), Some(path("/ü")));
        assert_eq!(parse_file_uri("file://localhost/x"), Some(path("/x")));
    }

    #[test]
    fn rejects_non_file_and_malformed_uris() {
        assert_eq!(parse_file_uri("http://host/x"), None);
        assert_eq!(parse_file_uri("file://remote/x"), None);
        assert_eq!(parse_file_uri("file:relative"), None);
        assert_eq!(parse_file_uri("file://"), None);
        assert_eq!(parse_file_uri("file:///%zz"), None);
        assert_eq!(parse_file_uri("file:///%2"), None);
        assert_eq!(parse_file_uri("file:///%+1"), None);
    }

    #[test]
    fn uri_list_is_crlf_terminated_and_empty_for_no_paths() {
        assert_eq!(uri_list(&[]), b"");
        assert_eq!(
            uri_list(&[path("/a"), path("/b c")]),
            b"file:///a\r\nfile:///b%20c\r\n"
        );
    }

    #[test]
    fn uri_list_parses_crlf_lf_comments_blanks_and_foreign_uris() {
        let input = b"# comment\r\nfile:///a\r\n\r\nhttp://x/y\nfile:///b%20c\n\nfile:///d";
        assert_eq!(
            parse_uri_list(input),
            vec![path("/a"), path("/b c"), path("/d")]
        );
        assert_eq!(parse_uri_list(b""), [] as [std::path::PathBuf; 0]);
        assert_eq!(parse_uri_list(b"# only\r\n"), [] as [std::path::PathBuf; 0]);
    }

    #[test]
    fn uri_list_round_trips_awkward_names() {
        let paths = vec![path("/tmp/a b#%ü\nx"), path("/tmp/crlf\r")];
        assert_eq!(parse_uri_list(&uri_list(&paths)), paths);
    }

    #[test]
    fn gnome_payload_round_trips_copy_and_cut() {
        let paths = vec![path("/a b"), path("/ü#")];
        assert_eq!(
            gnome_files(FileOp::Cut, &paths),
            b"cut\nfile:///a%20b\nfile:///%C3%BC%23"
        );
        assert_eq!(
            parse_gnome_files(&gnome_files(FileOp::Copy, &paths)),
            Some((FileOp::Copy, paths.clone()))
        );
        assert_eq!(
            parse_gnome_files(&gnome_files(FileOp::Cut, &paths)),
            Some((FileOp::Cut, paths))
        );
    }

    #[test]
    fn gnome_parse_tolerates_crlf_nul_and_skips_foreign_lines() {
        assert_eq!(
            parse_gnome_files(b"copy\r\nfile:///a\r\nhttp://x\0\n"),
            Some((FileOp::Copy, vec![path("/a")]))
        );
        assert_eq!(parse_gnome_files(b"copy"), Some((FileOp::Copy, vec![])));
    }

    #[test]
    fn gnome_parse_rejects_unknown_operation_and_empty_input() {
        assert_eq!(parse_gnome_files(b"paste\nfile:///a"), None);
        assert_eq!(parse_gnome_files(b""), None);
    }

    #[test]
    fn kde_cutselection_detects_cut_and_defaults_to_copy() {
        assert_eq!(kde_cut(FileOp::Cut), b"1");
        assert_eq!(kde_cut(FileOp::Copy), b"0");
        assert_eq!(parse_kde_cut(b"1"), FileOp::Cut);
        assert_eq!(parse_kde_cut(b" 1\n"), FileOp::Cut);
        assert_eq!(parse_kde_cut(b"0"), FileOp::Copy);
        assert_eq!(parse_kde_cut(b""), FileOp::Copy);
        assert_eq!(parse_kde_cut(b"yes"), FileOp::Copy);
    }

    #[test]
    fn text_plain_is_one_raw_path_per_line() {
        assert_eq!(
            text_plain(&[path("/a b"), path("/ü")]),
            "/a b\n/ü\n".as_bytes()
        );
        assert_eq!(text_plain(&[]), [] as [u8; 0]);
    }

    #[test]
    fn payloads_cover_every_advertised_target() {
        let names: Vec<_> = payloads(&[path("/a")], FileOp::Cut)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, [URI_LIST, GNOME_FILES, KDE_CUT, TEXT_PLAIN]);
    }

    #[test]
    fn file_payload_bytes_match_the_encodings_exactly() {
        let paths = [path("/a b"), path("/ü#")];
        let payloads = payloads(&paths, FileOp::Cut);
        assert_eq!(payloads[0].1.as_slice(), uri_list(&paths).as_slice());
        assert_eq!(
            payloads[1].1.as_slice(),
            gnome_files(FileOp::Cut, &paths).as_slice()
        );
        assert_eq!(payloads[2].1.as_slice(), kde_cut(FileOp::Cut));
        assert_eq!(payloads[3].1.as_slice(), text_plain(&paths).as_slice());
    }
}

#[cfg(test)]
mod text_tests {
    use super::*;

    #[test]
    fn ascii_text_offers_utf8_mime_and_string_targets() {
        let targets: Vec<&str> = text_payloads("hi").iter().map(|(name, _)| *name).collect();
        assert_eq!(
            targets,
            [
                "UTF8_STRING",
                "text/plain;charset=utf-8",
                "text/plain",
                "TEXT",
                "STRING"
            ]
        );
    }

    #[test]
    fn text_targets_share_one_byte_allocation() {
        let payloads = text_payloads("one copy");
        for (_, payload) in &payloads {
            assert!(Arc::ptr_eq(&payloads[0].1, payload));
            assert_eq!(payload.as_slice(), b"one copy".as_slice());
        }
    }

    #[test]
    fn non_ascii_text_offers_utf8_targets_without_latin1_string() {
        let payloads = text_payloads("é界");
        let targets: Vec<&str> = payloads.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            targets,
            [
                "UTF8_STRING",
                "text/plain;charset=utf-8",
                "text/plain",
                "TEXT"
            ]
        );
        for (_, payload) in &payloads {
            assert_eq!(payload.as_slice(), "é界".as_bytes());
        }
    }

    #[test]
    fn wipe_zeroes_every_byte() {
        let mut bytes = b"clipboard secret".to_vec();
        wipe_bytes(&mut bytes);
        assert!(bytes.iter().all(|&byte| byte == 0));
        assert_eq!(bytes.len(), 16);
    }

    #[test]
    fn secret_debug_never_prints_the_bytes() {
        let secret = Secret(b"hunter2".to_vec());
        assert_eq!(format!("{secret:?}"), "Secret(7 bytes)");
    }

    #[test]
    fn png_payload_requires_signature_and_serves_image_png() {
        let mut png = PNG_SIGNATURE.to_vec();
        png.extend_from_slice(b"IHDR");
        let payloads = png_payloads(&png).expect("png signature");
        assert_eq!(payloads[0].0, IMAGE_PNG);
        assert_eq!(payloads[0].1.as_slice(), png.as_slice());
        assert!(png_payloads(b"GIF89a").is_none());
        assert!(png_payloads(b"").is_none());
    }
}
