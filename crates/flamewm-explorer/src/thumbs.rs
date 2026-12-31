//! Row thumbnails for image, SVG, ICO and `.desktop` rows. Decoding and downscaling run on a
//! worker; the UI only reads the bounded LRU cache, keyed by path plus the entry's mtime and size,
//! so an edited file gets a fresh thumbnail. A row that leaves the view while its decode is running
//! is abandoned at the next read/decode stage instead of finishing into a cache nobody reads.
//! A window left covered for `HIDDEN_CACHE_GRACE` drops the whole cache and its queue, so an
//! explorer hidden in the background holds no thumbnail pixels until it is shown again.
//!
//! A row slot shows either a thumbnail or the embedded type icon (`row-*.svg`), never nothing:
//! every miss, failure, oversized source, corrupt file or fully transparent result is cached as a
//! failure so the UI keeps the type icon in the slot.
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{Read, Take, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use flamewm_image_core::scale::{ScaleFilter, scale_rgba};
use flamewm_image_core::{
    ImageSourceFormat, RgbaImage, WrappedImageFormat, decode_bytes_at, decode_icon_container_at,
    decode_rgba_fit, svg,
};

use crate::{Entry, appicon};

mod folder;
mod video;

/// Edge length of a row thumbnail in pixels. Matches the `.row-ico` box in `ui/explorer/explorer.css`
/// (18 px) so the thumbnail and the type icon occupy the same slot and never shift the name cell.
pub const THUMB_SIZE: u32 = 18;
/// Edge length used by the explorer's large thumbnail grid.
pub const GRID_THUMB_SIZE: u32 = 96;
/// Larger files are never read for a thumbnail.
pub const MAX_SOURCE_BYTES: u64 = 25 * 1024 * 1024;
/// Images above this many pixels are skipped before decoding, bounding the RGBA decode buffer to about 100 MB.
pub const MAX_SOURCE_PIXELS: u64 = 25_000_000;
/// Decoded thumbnails kept in memory (256 x 1296 B is about 330 KB at 18 px, but `CACHE_BYTES` binds first, at about 200 entries).
pub const CACHE_CAPACITY: usize = 256;
/// Pixel bytes kept across all cached thumbnails (LRU evicts past this, so large edges can never grow the cache).
// Must hold every visible grid cell (128 slots of up to 128x128 RGBA), or thumbnails evict each other.
pub const CACHE_BYTES: usize = 8 * 1024 * 1024;
/// Maximum queued requests; visible row slots are the only producer, so overflow is a safety bound.
pub const QUEUE_CAPACITY: usize = 64;
/// Failed decodes kept in their own bounded map, keyed by path plus mtime and size. Failures cost no
/// pixel bytes and are kept apart from `CACHE_CAPACITY`, so a folder larger than the thumbnail cache
/// never evicts a broken file and re-decodes it on every scroll back.
pub const FAILURE_CAPACITY: usize = 4096;
/// How long a covered or minimized window keeps its thumbnail cache before it is dropped. A quick
/// uncover (an alt-tab back) still finds its rows ready; a window left hidden holds no pixels.
pub const HIDDEN_CACHE_GRACE: Duration = Duration::from_secs(30);
/// Alpha at or above this value counts as a visible pixel; anything less is an invisible thumbnail.
pub const MIN_VISIBLE_ALPHA: u8 = 8;
/// Cache file name. Folder and video previews are composed here, so their names carry the
/// composition version and an older drawing is regenerated instead of reused.
fn cache_name(path: &Path, uri: &str) -> String {
    let composed = path.is_dir() || thumb_format(path).is_some_and(|format| !format.is_image());
    let version = if composed { "#flamewm-preview-5" } else { "" };
    format!("{}.png", md5_hex(format!("{uri}{version}").as_bytes()))
}

/// Shared freedesktop thumbnail cache rooted in the user's cache directory.
#[derive(Clone, Debug)]
pub struct DiskThumbCache {
    root: PathBuf,
}

impl DiskThumbCache {
    /// Uses `$XDG_CACHE_HOME/thumbnails` or `$HOME/.cache/thumbnails`.
    #[must_use]
    pub fn user_cache() -> Option<Self> {
        let root = std::env::var_os("XDG_CACHE_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .map(|home| home.join(".cache"))
            })?
            .join("thumbnails");
        Some(Self { root })
    }

    /// Looks up a valid shared thumbnail. Filesystem work belongs on a worker thread.
    #[must_use]
    pub fn load(&self, key: &ThumbKey) -> Option<Option<Vec<u8>>> {
        let uri = file_uri(&key.path)?;
        let name = cache_name(&key.path, &uri);
        let failed = self.root.join("fail/flamewm").join(&name);
        if let Ok(bytes) = fs::read(failed)
            && png_text_metadata(&bytes).is_some_and(|metadata| {
                metadata.get("Thumb::URI") == Some(&uri)
                    && metadata.get("Thumb::MTime") == mtime_seconds(key).as_ref()
            })
        {
            return Some(None);
        }
        let path = self.root.join("normal").join(name);
        let bytes = fs::read(path).ok()?;
        let metadata = png_text_metadata(&bytes)?;
        if metadata.get("Thumb::URI")? != &uri
            || metadata.get("Thumb::MTime")? != &mtime_seconds(key)?
        {
            return None;
        }
        let image = flamewm_image_core::png::decode(&bytes).ok()?;
        if image.width != THUMB_SIZE || image.height != THUMB_SIZE {
            return None;
        }
        Some(visible_canvas(&image.pixels).then_some(image.pixels))
    }

    /// Atomically writes a successful thumbnail or a freedesktop failure marker.
    pub fn store(&self, key: &ThumbKey, pixels: Option<&[u8]>) {
        let Some(uri) = file_uri(&key.path) else {
            return;
        };
        let Some(mtime) = mtime_seconds(key) else {
            return;
        };
        let directory = self.root.join(if pixels.is_some() {
            "normal"
        } else {
            "fail/flamewm"
        });
        if fs::create_dir_all(&directory).is_err() {
            return;
        }
        let name = cache_name(&key.path, &uri);
        let destination = directory.join(name);
        let opposite = self
            .root
            .join(if pixels.is_some() {
                "fail/flamewm"
            } else {
                "normal"
            })
            .join(destination.file_name().unwrap_or_default());
        let Some(bytes) = encode_disk_thumbnail(&uri, &mtime, pixels) else {
            return;
        };
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temporary = directory.join(format!(
            ".{}.{}.{}.tmp",
            std::process::id(),
            nonce,
            md5_hex(key.path.to_string_lossy().as_bytes())
        ));
        let result = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&temporary, &destination)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        } else {
            let _ = fs::remove_file(opposite);
        }
    }
}

fn mtime_seconds(key: &ThumbKey) -> Option<String> {
    key.modified?
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .map(|time| time.as_secs().to_string())
}

fn file_uri(path: &Path) -> Option<String> {
    let path = path.canonicalize().ok()?;
    let bytes = path.to_str()?.as_bytes();
    let mut uri = String::from("file://");
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(byte) {
            uri.push(char::from(*byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    Some(uri)
}

fn png_text_metadata(bytes: &[u8]) -> Option<HashMap<String, String>> {
    if bytes.get(..8)? != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut result = HashMap::new();
    let mut at = 8usize;
    while at.checked_add(12)? <= bytes.len() {
        let length = u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
        let kind = bytes.get(at + 4..at + 8)?;
        let end = at.checked_add(12)?.checked_add(length)?;
        let payload = bytes.get(at + 8..at + 8 + length)?;
        if kind == b"tEXt"
            && let Some(split) = payload.iter().position(|byte| *byte == 0)
        {
            result.insert(
                String::from_utf8(payload[..split].to_vec()).ok()?,
                String::from_utf8(payload[split + 1..].to_vec()).ok()?,
            );
        }
        if kind == b"IEND" {
            break;
        }
        at = end;
    }
    Some(result)
}

fn encode_disk_thumbnail(uri: &str, mtime: &str, pixels: Option<&[u8]>) -> Option<Vec<u8>> {
    let (width, height, data) = pixels.map_or((1, 1, &[0, 0, 0, 0][..]), |data| {
        (THUMB_SIZE, THUMB_SIZE, data)
    });
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .add_text_chunk("Thumb::URI".into(), uri.into())
            .ok()?;
        encoder
            .add_text_chunk("Thumb::MTime".into(), mtime.into())
            .ok()?;
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(data).ok()?;
    }
    Some(bytes)
}

/// RFC 1321 MD5 for freedesktop filenames; this is an identifier, not a security primitive.
fn md5_hex(input: &[u8]) -> String {
    const K: [u32; 64] = [
        0xd76a_a478,
        0xe8c7_b756,
        0x2420_70db,
        0xc1bd_ceee,
        0xf57c_0faf,
        0x4787_c62a,
        0xa830_4613,
        0xfd46_9501,
        0x6980_98d8,
        0x8b44_f7af,
        0xffff_5bb1,
        0x895c_d7be,
        0x6b90_1122,
        0xfd98_7193,
        0xa679_438e,
        0x49b4_0821,
        0xf61e_2562,
        0xc040_b340,
        0x265e_5a51,
        0xe9b6_c7aa,
        0xd62f_105d,
        0x0244_1453,
        0xd8a1_e681,
        0xe7d3_fbc8,
        0x21e1_cde6,
        0xc337_07d6,
        0xf4d5_0d87,
        0x455a_14ed,
        0xa9e3_e905,
        0xfcef_a3f8,
        0x676f_02d9,
        0x8d2a_4c8a,
        0xfffa_3942,
        0x8771_f681,
        0x6d9d_6122,
        0xfde5_380c,
        0xa4be_ea44,
        0x4bde_cfa9,
        0xf6bb_4b60,
        0xbebf_bc70,
        0x289b_7ec6,
        0xeaa1_27fa,
        0xd4ef_3085,
        0x0488_1d05,
        0xd9d4_d039,
        0xe6db_99e5,
        0x1fa2_7cf8,
        0xc4ac_5665,
        0xf429_2244,
        0x432a_ff97,
        0xab94_23a7,
        0xfc93_a039,
        0x655b_59c3,
        0x8f0c_cc92,
        0xffef_f47d,
        0x8584_5dd1,
        0x6fa8_7e4f,
        0xfe2c_e6e0,
        0xa301_4314,
        0x4e08_11a1,
        0xf753_7e82,
        0xbd3a_f235,
        0x2ad7_d2bb,
        0xeb86_d391,
    ];
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let mut data = input.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bits.to_le_bytes());
    let mut state = [0x6745_2301_u32, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    for block in data.as_chunks::<64>().0 {
        let mut words = [0u32; 16];
        for (word, chunk) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_le_bytes(*chunk);
        }
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let next = a
                .wrapping_add(f)
                .wrapping_add(K[i])
                .wrapping_add(words[g])
                .rotate_left(S[i])
                .wrapping_add(b);
            (a, b, c, d) = (d, next, b, c);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d]) {
            *slot = slot.wrapping_add(value);
        }
    }
    state
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod disk_cache_tests {
    use super::*;

    #[test]
    fn md5_matches_rfc_1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
    }

    #[test]
    fn freedesktop_metadata_round_trips_and_checks_uri_and_mtime() {
        let bytes = encode_disk_thumbnail(
            "file:///tmp/a%20b.png",
            "42",
            Some(&[255; (THUMB_SIZE * THUMB_SIZE * 4) as usize]),
        )
        .expect("encode PNG");
        let metadata = png_text_metadata(&bytes).expect("PNG metadata");
        assert_eq!(
            metadata.get("Thumb::URI").map(String::as_str),
            Some("file:///tmp/a%20b.png")
        );
        assert_eq!(metadata.get("Thumb::MTime").map(String::as_str), Some("42"));
    }
}
/// Front bytes probed before the rest of a source is read. Every container this pipeline accepts
/// advertises its canvas near the front, so an oversized source is refused without reading it whole.
const HEADER_BYTES: usize = 64 * 1024;

/// Source kind behind one row thumbnail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThumbFormat {
    /// A single-bitmap raster the shared decoder already owns.
    Raster(ImageSourceFormat),
    /// Scalable vector, rendered straight at the thumbnail size.
    Svg,
    /// Scalable vector named by a `.desktop` `Icon=`: an icon, so it takes the flame colour scheme.
    SvgIcon,
    /// Windows icon container, decoded to its largest entry.
    Ico,
    /// `.desktop` launcher: the app icon named by its own `Icon=` metadata.
    Desktop,
    /// Video frame extracted by the thumbnail worker.
    Video,
}

impl ThumbFormat {
    /// Formats whose bytes are an image the pipeline can decode directly.
    #[must_use]
    pub fn is_image(self) -> bool {
        matches!(
            self,
            Self::Raster(_) | Self::Svg | Self::SvgIcon | Self::Ico
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ThumbKey {
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
    pub size: u64,
}

impl ThumbKey {
    /// Key for a row entry, or `None` when the entry is not a thumbnailable file.
    #[must_use]
    pub fn of(entry: &Entry) -> Option<Self> {
        (entry.directory || thumb_format(&entry.path).is_some()).then(|| Self {
            path: entry.path.clone(),
            modified: entry.modified,
            size: if entry.directory { 0 } else { entry.size },
        })
    }
}

/// Source kind for a path: raster (png/jpg/jpeg/gif/webp), SVG, ICO or `.desktop`.
/// PPM stays excluded: it is a development format, not a document a file manager previews.
#[must_use]
pub fn thumb_format(path: &Path) -> Option<ThumbFormat> {
    // Case-fold in place: this runs for every visible row (and again at decode time),
    // so `to_ascii_lowercase` plus the decoder's own copy were two short String allocations per row.
    let ext = path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("svg") {
        return Some(ThumbFormat::Svg);
    }
    if ext.eq_ignore_ascii_case("ico") || ext.eq_ignore_ascii_case("cur") {
        return Some(ThumbFormat::Ico);
    }
    if ext.eq_ignore_ascii_case("desktop") {
        return Some(ThumbFormat::Desktop);
    }
    if ["mp4", "m4v", "mkv", "mov", "webm", "avi", "mpeg", "mpg"]
        .iter()
        .any(|known| ext.eq_ignore_ascii_case(known))
    {
        return Some(ThumbFormat::Video);
    }
    let raster = if ext.eq_ignore_ascii_case("png") {
        ImageSourceFormat::Png
    } else if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
        ImageSourceFormat::Jpeg
    } else if ext.eq_ignore_ascii_case("gif") {
        ImageSourceFormat::Gif
    } else if ext.eq_ignore_ascii_case("webp") {
        ImageSourceFormat::Webp
    } else {
        return None;
    };
    Some(ThumbFormat::Raster(raster))
}

fn read_uint(bytes: &[u8], at: usize, len: usize, big_endian: bool) -> Option<u32> {
    let raw = bytes.get(at..at.checked_add(len)?)?;
    let value = if big_endian {
        raw.iter().fold(0u32, |acc, b| (acc << 8) | u32::from(*b))
    } else {
        raw.iter()
            .rev()
            .fold(0u32, |acc, b| (acc << 8) | u32::from(*b))
    };
    Some(value)
}

/// JPEG start-of-frame scan: returns the dimensions from the first `SOFn` marker (SOF4/8/12 are not frames).
fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        if marker == 0xFF {
            i += 1;
        } else if marker == 0x01 || (0xD0..=0xD9).contains(&marker) {
            i += 2;
        } else if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            let height = read_uint(bytes, i + 5, 2, true)?;
            let width = read_uint(bytes, i + 7, 2, true)?;
            return Some((width, height));
        } else {
            i += 2 + read_uint(bytes, i + 2, 2, true)? as usize;
        }
    }
    None
}

/// EXIF Orientation (tag 0x0112) of a JPEG, read from the bytes already in hand. Only the marker
/// segments before the entropy-coded data are walked, and every read is bounds-checked. Anything
/// missing or malformed means upright (1).
fn jpeg_exif_orientation(bytes: &[u8]) -> u8 {
    let mut i = 2;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            break;
        }
        let marker = bytes[i + 1];
        match marker {
            0xFF => {
                i += 1;
                continue;
            }
            0x01 | 0xD0..=0xD9 => {
                i += 2;
                continue;
            }
            // Start of scan: the entropy-coded image data follows, so no later segment is a header.
            0xDA => break,
            _ => {}
        }
        let Some(len) = read_uint(bytes, i + 2, 2, true) else {
            break;
        };
        let len = len as usize;
        if len < 2 {
            break;
        }
        let Some(segment) = bytes.get(i + 4..i + 2 + len) else {
            break;
        };
        if marker == 0xE1
            && let Some(tiff) = segment.strip_prefix(b"Exif\0\0")
        {
            return tiff_orientation(tiff).unwrap_or(1);
        }
        i += 2 + len;
    }
    1
}

/// Orientation value (1-8) of IFD0 in a TIFF block; `None` when the tag is absent or out of range.
fn tiff_orientation(tiff: &[u8]) -> Option<u8> {
    let big_endian = match tiff.get(0..2)? {
        b"MM" => true,
        b"II" => false,
        _ => return None,
    };
    if read_uint(tiff, 2, 2, big_endian)? != 42 {
        return None;
    }
    let ifd = read_uint(tiff, 4, 4, big_endian)? as usize;
    let count = read_uint(tiff, ifd, 2, big_endian)?;
    for n in 0..count as usize {
        let entry = ifd.checked_add(2)?.checked_add(n * 12)?;
        if read_uint(tiff, entry, 2, big_endian)? != 0x0112 {
            continue;
        }
        // SHORT (type 3) with at least one value; the value sits in the first two bytes of the field.
        let field = |offset: usize| entry.checked_add(offset);
        if read_uint(tiff, field(2)?, 2, big_endian)? != 3
            || read_uint(tiff, field(4)?, 4, big_endian)? < 1
        {
            return None;
        }
        let value = u8::try_from(read_uint(tiff, field(8)?, 2, big_endian)?).ok()?;
        return (1..=8).contains(&value).then_some(value);
    }
    None
}

/// EXIF orientation for the decoded image in `bytes`. Only JPEG carries it in this pipeline.
fn exif_orientation(bytes: &[u8], format: ImageSourceFormat) -> u8 {
    match format {
        ImageSourceFormat::Jpeg => jpeg_exif_orientation(bytes),
        _ => 1,
    }
}

/// Turns `image` upright for EXIF `orientation` (TIFF/EXIF spec, values 2-8; 1 and anything else
/// return it unchanged). Values 5-8 swap width and height. Runs after the fit, which is square, so
/// the rotated image fits the same box.
fn apply_orientation(image: RgbaImage, orientation: u8) -> RgbaImage {
    if !(2..=8).contains(&orientation) {
        return image;
    }
    let (w, h) = (image.width as usize, image.height as usize);
    if w == 0 || h == 0 || image.pixels.len() != w * h * 4 {
        return image;
    }
    let (ow, oh) = if orientation >= 5 { (h, w) } else { (w, h) };
    let mut pixels = vec![0u8; ow * oh * 4];
    for oy in 0..oh {
        for ox in 0..ow {
            // The source pixel (ix, iy) that lands at output (ox, oy).
            let (ix, iy) = match orientation {
                2 => (w - 1 - ox, oy),
                3 => (w - 1 - ox, h - 1 - oy),
                4 => (ox, h - 1 - oy),
                5 => (oy, ox),
                6 => (oy, h - 1 - ox),
                7 => (w - 1 - oy, h - 1 - ox),
                _ => (w - 1 - oy, ox),
            };
            let src = (iy * w + ix) * 4;
            let dst = (oy * ow + ox) * 4;
            pixels[dst..dst + 4].copy_from_slice(&image.pixels[src..src + 4]);
        }
    }
    RgbaImage {
        width: ow as u32,
        height: oh as u32,
        pixels,
    }
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(0..4)? != b"RIFF" || bytes.get(8..12)? != b"WEBP" {
        return None;
    }
    match bytes.get(12..16)? {
        b"VP8 " if bytes.get(23..26)? == [0x9d, 0x01, 0x2a] => Some((
            read_uint(bytes, 26, 2, false)? & 0x3fff,
            read_uint(bytes, 28, 2, false)? & 0x3fff,
        )),
        b"VP8L" if *bytes.get(20)? == 0x2f => {
            let bits = read_uint(bytes, 21, 4, false)?;
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        b"VP8X" => Some((
            read_uint(bytes, 24, 3, false)? + 1,
            read_uint(bytes, 27, 3, false)? + 1,
        )),
        _ => None,
    }
}

/// Canvas size from the container header, read without decoding. `None` when the header is not recognised.
#[must_use]
pub fn header_dimensions(bytes: &[u8], format: ImageSourceFormat) -> Option<(u32, u32)> {
    match format {
        // The shared PNG probe accepts any signed file; the IHDR tag stays required here.
        ImageSourceFormat::Png if bytes.get(12..16)? == b"IHDR" => {
            flamewm_image_core::png::header_size(bytes)
        }
        ImageSourceFormat::Gif => flamewm_image_core::gif_frame::header_size(bytes),
        ImageSourceFormat::Jpeg => jpeg_dimensions(bytes),
        ImageSourceFormat::Webp => webp_dimensions(bytes),
        _ => None,
    }
}

/// Header probe for every thumbnail format. Runs before any decoding so an oversized or malformed
/// source is rejected without allocating pixels.
#[must_use]
pub fn probe_dimensions(bytes: &[u8], format: ThumbFormat) -> Option<(u32, u32)> {
    match format {
        ThumbFormat::Raster(format) => header_dimensions(bytes, format),
        ThumbFormat::Svg | ThumbFormat::SvgIcon => svg::natural_size(bytes).ok(),
        ThumbFormat::Ico => WrappedImageFormat::Ico.dimensions(bytes),
        ThumbFormat::Desktop | ThumbFormat::Video => None,
    }
}

/// Size of the image after fitting it inside an `edge` square. Images that already fit are never upscaled.
#[must_use]
pub fn fit_dimensions(width: u32, height: u32, edge: u32) -> (u32, u32) {
    if width <= edge && height <= edge {
        return (width, height);
    }
    let scaled =
        |num: u32, den: u32| ((u64::from(num) * u64::from(edge)) / u64::from(den)).max(1) as u32;
    if width >= height {
        (edge, scaled(height, width))
    } else {
        (scaled(width, height), edge)
    }
}

/// Fits `source` into a `THUMB_SIZE` square of straight RGBA8, centred, with transparent margins.
#[must_use]
pub fn fit_canvas(source: &RgbaImage) -> Vec<u8> {
    fit_canvas_at(source, THUMB_SIZE)
}

#[must_use]
pub fn fit_canvas_at(source: &RgbaImage, edge: u32) -> Vec<u8> {
    let (width, height) = fit_dimensions(source.width, source.height, edge);
    if (width, height) == (source.width, source.height) {
        return centre_on_canvas_at(source, edge);
    }
    let Some(scaled) = scale_rgba(source, width, height, ScaleFilter::Area) else {
        // A failed scale must never centre a source that does not fit: `centre_on_canvas` requires
        // that, so an oversized source would underflow its offsets. An empty canvas keeps the type
        // icon in the slot instead.
        return vec![0; edge as usize * edge as usize * 4];
    };
    // A square source (the common photo) fits exactly: the scaled buffer already is the cached
    // canvas, so it is moved instead of allocating a second one and copying row by row.
    if (scaled.width, scaled.height) == (edge, edge) {
        return scaled.pixels;
    }
    centre_on_canvas_at(&scaled, edge)
}

/// Centres `image` in a transparent `THUMB_SIZE` square; `image` must already fit.
#[allow(dead_code)] // wrapper used by tests
fn centre_on_canvas(image: &RgbaImage) -> Vec<u8> {
    centre_on_canvas_at(image, THUMB_SIZE)
}

fn centre_on_canvas_at(image: &RgbaImage, side: u32) -> Vec<u8> {
    let edge = side as usize;
    let mut canvas = vec![0u8; edge * edge * 4];
    let (left, top) = ((side - image.width) / 2, (side - image.height) / 2);
    let row_bytes = image.width as usize * 4;
    for y in 0..image.height as usize {
        let src = y * row_bytes;
        let dst = ((top as usize + y) * edge + left as usize) * 4;
        canvas[dst..dst + row_bytes].copy_from_slice(&image.pixels[src..src + row_bytes]);
    }
    canvas
}

/// True when at least one pixel would actually be painted. A fully transparent canvas (an image
/// that is nothing but alpha, or a broken encoder) is treated as "no thumbnail" so the row keeps
/// its type icon instead of showing an empty slot.
#[must_use]
pub fn visible_canvas(canvas: &[u8]) -> bool {
    canvas
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[3] >= MIN_VISIBLE_ALPHA)
}

/// Decodes image bytes of a known thumbnail format into a fitted canvas. `None` means "no thumbnail".
#[must_use]
pub fn thumbnail_from_bytes(bytes: &[u8], format: ThumbFormat) -> Option<Vec<u8>> {
    thumbnail_from_bytes_at(bytes, THUMB_SIZE, format)
}

#[must_use]
pub fn thumbnail_from_bytes_at(bytes: &[u8], edge: u32, format: ThumbFormat) -> Option<Vec<u8>> {
    let (width, height) = probe_dimensions(bytes, format)?;
    match decode_canvas(bytes, format, width, height, edge, &mut || true) {
        ThumbRender::Ready(canvas) => Some(canvas),
        _ => None,
    }
}

/// Decodes bytes that are already fully read; `wanted` is checked before the decode so a source that
#[allow(dead_code)] // wrapper used by tests
/// scrolled away is not decoded.
fn thumbnail_from_bytes_while(
    bytes: &[u8],
    format: ThumbFormat,
    wanted: &mut impl FnMut() -> bool,
) -> ThumbRender {
    let Some((width, height)) = probe_dimensions(bytes, format) else {
        return ThumbRender::None;
    };
    decode_canvas(bytes, format, width, height, THUMB_SIZE, wanted)
}

/// Decodes bytes whose canvas size the caller already probed. Keeping the probe separate lets a
/// header-first reader reject an oversized source without reading (or probing) it a second time.
fn decode_canvas(
    bytes: &[u8],
    format: ThumbFormat,
    width: u32,
    height: u32,
    edge: u32,
    wanted: &mut impl FnMut() -> bool,
) -> ThumbRender {
    match decode_image_at(bytes, format, width, height, edge, wanted) {
        ImageRender::Ready(image) => ThumbRender::Ready(fit_canvas_at(&image, edge)),
        ImageRender::None => ThumbRender::None,
        ImageRender::Cancelled => ThumbRender::Cancelled,
    }
}

/// Decodes bytes whose canvas size the caller already probed into an image fitted inside an `edge`
/// square (aspect kept, never upscaled). Unlike a thumbnail, nothing is centred on a square canvas:
/// the ready image keeps its own width and height.
fn decode_image_at(
    bytes: &[u8],
    format: ThumbFormat,
    width: u32,
    height: u32,
    edge: u32,
    wanted: &mut impl FnMut() -> bool,
) -> ImageRender {
    if u64::from(width) * u64::from(height) > MAX_SOURCE_PIXELS {
        return ImageRender::None;
    }
    if !wanted() {
        return ImageRender::Cancelled;
    }
    let image = match format {
        ThumbFormat::Raster(format) => {
            // The decoder fits the image inside the box itself: a JPEG is box-scaled from its RGB
            // frame, so no natural-size RGBA copy (up to ~100 MB at the source cap) is ever built.
            let Ok(image) = decode_rgba_fit(bytes, format, edge, edge, MAX_SOURCE_PIXELS) else {
                return ImageRender::None;
            };
            // The decode cannot be interrupted, but an image nobody shows is dropped here.
            if !wanted() {
                return ImageRender::Cancelled;
            }
            // Upright for the EXIF tag: camera portraits are stored as landscape pixels plus a tag.
            apply_orientation(image, exif_orientation(bytes, format))
        }
        // Vectors render straight at the fitted size: no full-size raster is ever allocated.
        ThumbFormat::Svg | ThumbFormat::SvgIcon | ThumbFormat::Ico => {
            let (fit_w, fit_h) = fit_dimensions(width, height, edge);
            let decoded = match format {
                ThumbFormat::Svg => decode_bytes_at(
                    bytes,
                    ImageSourceFormat::Svg,
                    fit_w,
                    fit_h,
                    ScaleFilter::Area,
                ),
                ThumbFormat::SvgIcon => svg::render_icon(bytes, fit_w, fit_h),
                _ => decode_icon_container_at(
                    bytes,
                    WrappedImageFormat::Ico,
                    fit_w,
                    fit_h,
                    ScaleFilter::Area,
                ),
            };
            let Ok(decoded) = decoded else {
                return ImageRender::None;
            };
            decoded
        }
        ThumbFormat::Desktop | ThumbFormat::Video => return ImageRender::None,
    };
    if !wanted() {
        return ImageRender::Cancelled;
    }
    if visible_canvas(&image.pixels) {
        ImageRender::Ready(image)
    } else {
        ImageRender::None
    }
}

/// Opens a source that is a regular file within the byte cap. The file is opened first and
/// non-blocking, then the type and size are checked on the opened handle: a FIFO or device swapped
/// in after a path check can neither park the only worker in `open` (a FIFO without a writer fails
/// with ENXIO) nor be read. The handle is capped at `MAX_SOURCE_BYTES` too: a file that grows later
/// cannot make the worker read (and hold) more than the documented cap.
fn open_source(path: &Path) -> Option<Take<fs::File>> {
    use std::os::unix::fs::OpenOptionsExt;
    // Linux O_NONBLOCK; the crate carries no libc dependency (same value the wallpaper loader uses).
    const O_NONBLOCK: i32 = 0o4000;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_SOURCE_BYTES {
        return None;
    }
    Some(file.take(MAX_SOURCE_BYTES))
}

/// Reads at most `limit` bytes from the front of `file`, stopping early at end of file.
fn read_prefix(file: &mut impl Read, limit: usize) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    (&mut *file)
        .take(limit as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

/// Reads the rest of `file` into `bytes`.
fn read_rest(file: &mut impl Read, mut bytes: Vec<u8>) -> Option<Vec<u8>> {
    file.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}
#[allow(dead_code)] // wrapper used by tests
/// Decodes one opened source into a thumbnail canvas, centred on a `THUMB_SIZE` square.
fn thumbnail_from_file(
    file: Take<fs::File>,
    format: ThumbFormat,
    wanted: &mut impl FnMut() -> bool,
) -> ThumbRender {
    match image_from_file(file, format, THUMB_SIZE, wanted) {
        ImageRender::Ready(image) => ThumbRender::Ready(fit_canvas_at(&image, THUMB_SIZE)),
        ImageRender::None => ThumbRender::None,
        ImageRender::Cancelled => ThumbRender::Cancelled,
    }
}

/// Decodes one opened source into an image fitted inside an `edge` square without reading a
/// rejected source whole: the header probe alone proves an oversized canvas, and a source already
/// fully in the prefix is decoded from it. `wanted` is re-checked before the rest of the file is
/// read and before it is decoded.
fn image_from_file(
    mut file: Take<fs::File>,
    format: ThumbFormat,
    edge: u32,
    wanted: &mut impl FnMut() -> bool,
) -> ImageRender {
    let Some(mut header) = read_prefix(&mut file, HEADER_BYTES) else {
        return ImageRender::None;
    };
    if !wanted() {
        return ImageRender::Cancelled;
    }
    let whole = header.len() < HEADER_BYTES;
    if let Some((width, height)) = probe_dimensions(&header, format) {
        if u64::from(width) * u64::from(height) > MAX_SOURCE_PIXELS {
            return ImageRender::None;
        }
        if whole {
            return decode_image_at(&header, format, width, height, edge, wanted);
        }
    }
    // The header did not finish the probe (a JPEG whose frame header sits past the prefix) or the
    // source is longer than the prefix: read the rest and decode from the complete bytes.
    if !whole {
        if !wanted() {
            return ImageRender::Cancelled;
        }
        let Some(rest) = read_rest(&mut file, header) else {
            return ImageRender::None;
        };
        header = rest;
    }
    let Some((width, height)) = probe_dimensions(&header, format) else {
        return ImageRender::None;
    };
    decode_image_at(&header, format, width, height, edge, wanted)
}

/// Whole-file read used by the pipeline tests.
#[cfg(test)]
fn read_source(path: &Path) -> Option<Vec<u8>> {
    let mut file = open_source(path)?;
    read_rest(&mut file, Vec::new())
}

/// Reads and decodes one image into a thumbnail canvas. Runs on the worker thread; `None` means no thumbnail.
#[must_use]
pub fn render_thumbnail(key: &ThumbKey) -> Option<Vec<u8>> {
    match render_thumbnail_while(key, &mut || true) {
        ThumbRender::Ready(canvas) => Some(canvas),
        _ => None,
    }
}

/// Worker decode that gives up when `wanted` turns false. The check runs after the header probe, before
/// the rest of the file is read and before the decode, so a row scrolled away costs one prefix read
/// instead of a whole-file read plus a full-resolution decode.
#[must_use]
pub fn render_thumbnail_while(key: &ThumbKey, wanted: &mut impl FnMut() -> bool) -> ThumbRender {
    render_thumbnail_at(key, THUMB_SIZE, wanted)
}

/// Decodes a thumbnail at the requested square edge while preserving the worker cancellation checks.
#[must_use]
pub fn render_thumbnail_at(
    key: &ThumbKey,
    edge: u32,
    wanted: &mut impl FnMut() -> bool,
) -> ThumbRender {
    if key.path.is_dir() {
        return if wanted() {
            folder::render_at(&key.path, edge).map_or(ThumbRender::None, ThumbRender::Ready)
        } else {
            ThumbRender::Cancelled
        };
    }
    let Some(format) = thumb_format(&key.path) else {
        return ThumbRender::None;
    };
    if format == ThumbFormat::Video {
        return if wanted() {
            video::render_at(&key.path, edge).map_or(ThumbRender::None, ThumbRender::Ready)
        } else {
            ThumbRender::Cancelled
        };
    }
    if format == ThumbFormat::Desktop {
        // The .desktop file itself is data, not a picture: its Icon= names the artwork to decode.
        if !wanted() {
            return ThumbRender::Cancelled;
        }
        let Some(icon) = appicon::icon_file(&key.path) else {
            return ThumbRender::None;
        };
        let Some(icon_format) = thumb_format(&icon).filter(|format| format.is_image()) else {
            return ThumbRender::None;
        };
        let icon_format = match icon_format {
            ThumbFormat::Svg => ThumbFormat::SvgIcon,
            other => other,
        };
        let Some(file) = open_source(&icon) else {
            return ThumbRender::None;
        };
        return image_from_file(file, icon_format, edge, wanted).map_pixels();
    }
    // Checked before the open and header read too: a row scrolled away while queued costs nothing.
    if !wanted() {
        return ThumbRender::Cancelled;
    }
    let Some(file) = open_source(&key.path) else {
        return ThumbRender::None;
    };
    match image_from_file(file, format, edge, wanted) {
        ImageRender::Ready(image) => ThumbRender::Ready(fit_canvas_at(&image, edge)),
        ImageRender::None => ThumbRender::None,
        ImageRender::Cancelled => ThumbRender::Cancelled,
    }
}

/// Decodes one image source for the Quick Look preview into an image fitted inside an `edge`
/// square (aspect kept). A non-image, including `.desktop` whose bytes are launcher text, is left
/// to the text preview. Runs on the preview worker; `wanted` is checked between the read and decode
/// stages, so a superseded preview stops early instead of finishing into a panel nobody shows.
#[must_use]
pub fn render_image_while(
    path: &Path,
    edge: u32,
    wanted: &mut impl FnMut() -> bool,
) -> ImageRender {
    let Some(format) = thumb_format(path).filter(|format| format.is_image()) else {
        return ImageRender::None;
    };
    if !wanted() {
        return ImageRender::Cancelled;
    }
    let Some(file) = open_source(path) else {
        return ImageRender::None;
    };
    image_from_file(file, format, edge, wanted)
}

/// Outcome of one worker decode. `Cancelled` means the row left the view while the worker was
/// running, so nothing is cached: the file is still decodable when it scrolls back.
pub enum ThumbRender {
    Ready(Vec<u8>),
    /// No thumbnail to show; cached as a failure so the row keeps its type icon.
    None,
    /// The row was scrolled away between two read/decode stages.
    Cancelled,
}

/// Outcome of one worker image decode for the Quick Look preview. Like [`ThumbRender`], but a
/// ready image keeps its fitted (non-square) width, height and pixels.
pub enum ImageRender {
    Ready(RgbaImage),
    /// No image to show; the preview falls back to its text/binary content.
    None,
    /// The preview was closed or the selection changed between two read/decode stages.
    Cancelled,
}

impl ImageRender {
    fn map_pixels(self) -> ThumbRender {
        match self {
            Self::Ready(image) => ThumbRender::Ready(image.pixels),
            Self::None => ThumbRender::None,
            Self::Cancelled => ThumbRender::Cancelled,
        }
    }
}

impl ThumbRender {
    pub(crate) fn ready_pixels(self) -> Option<Vec<u8>> {
        match self {
            Self::Ready(pixels) => Some(pixels),
            Self::None | Self::Cancelled => None,
        }
    }
}

/// Result of a cache lookup on the UI thread.
pub enum Lookup {
    Missing,
    Failed,
    /// Monotonic id (new per decode, so a re-decoded file rebinds its row image) and the RGBA canvas.
    Ready(u64, Arc<Vec<u8>>),
}

/// One cached thumbnail: its monotonic id, the pixels, and the last-use tick. Failures live in
/// `Thumbnails::failures` instead, so every slot here holds pixels.
struct Slot {
    id: u64,
    pixels: Arc<Vec<u8>>,
    used: u64,
}

impl Slot {
    fn size(&self) -> usize {
        self.pixels.len()
    }
}

/// The decode the single worker is running, and whether a pass already cancelled it.
struct InFlight {
    key: ThumbKey,
    cancelled: bool,
}

/// UI-to-decoder handoff. The UI pushes misses in row order during a full projection; the decoder
/// pops the front. `retain` lets the UI drop jobs that no longer match the view before they decode,
/// and also abandons the decode already in flight, so a scroll never waits for a row that left the view.
#[derive(Default)]
pub struct ThumbQueue {
    jobs: Mutex<VecDeque<ThumbKey>>,
    ready: Condvar,
    /// The single decoder's key and cancellation state. Keep a cancelled job identifiable until it
    /// releases, so a replacement request for the same key cannot revive the old decode.
    in_flight: Mutex<Option<InFlight>>,
}

impl ThumbQueue {
    /// Enqueues a unique request unless the bounded queue is full or the same key is already
    /// decoding. `false` lets the UI avoid marking a request pending when it cannot be serviced.
    pub fn push(&self, key: ThumbKey) -> bool {
        let mut jobs = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if jobs.contains(&key) || jobs.len() >= QUEUE_CAPACITY {
            return false;
        }
        // A decode already running for this key caches its own result, so queueing it again would
        // decode the same file twice. A cancelled decode is the exception: the worker is about to
        // abandon it, and the row that scrolled back needs its replacement queued (see `retain`).
        let running = self
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|job| job.key == key && !job.cancelled);
        if running {
            return false;
        }
        jobs.push_back(key);
        drop(jobs);
        self.ready.notify_one();
        true
    }

    /// Takes the oldest queued job and records it as the decode in flight. The caller holds the
    /// jobs lock, so a pass cannot cancel the job between the pop and the in-flight mark.
    fn take_next(&self, jobs: &mut VecDeque<ThumbKey>) -> Option<ThumbKey> {
        let key = jobs.pop_front()?;
        *self
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(InFlight {
            key: key.clone(),
            cancelled: false,
        });
        Some(key)
    }

    /// Blocks until a job is queued, then takes the oldest one and marks it in flight.
    pub fn pop(&self) -> ThumbKey {
        let mut jobs = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(key) = self.take_next(&mut jobs) {
                return key;
            }
            jobs = self
                .ready
                .wait(jobs)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// Like `pop`, but returns `None` when no job is queued within `timeout`. The decoder uses it while a
    /// finished result waits for its wake: a `retain` or `clear` can empty the queue without any decode
    /// finishing, so the wait must end on its own instead of blocking until the next job arrives.
    pub fn pop_timeout(&self, timeout: Duration) -> Option<ThumbKey> {
        let deadline = Instant::now() + timeout;
        let mut jobs = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(key) = self.take_next(&mut jobs) {
                return Some(key);
            }
            let remaining = deadline.checked_duration_since(Instant::now())?;
            jobs = self
                .ready
                .wait_timeout(jobs, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    /// True while `key` is still wanted: it is queued or it is the job being decoded. The decoder
    /// re-checks it between the header probe, the full read and the decode, so a row scrolled away
    /// stops at the next stage instead of paying for the rest of the file.
    #[must_use]
    pub fn wants(&self, key: &ThumbKey) -> bool {
        let in_flight = self
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(in_flight) = in_flight.as_ref().filter(|job| &job.key == key) {
            return !in_flight.cancelled;
        }
        drop(in_flight);
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(key)
    }

    /// Clears the in-flight mark for a finished (or abandoned) decode.
    pub fn release(&self, key: &ThumbKey) {
        let mut in_flight = self
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if in_flight.as_ref().is_some_and(|job| &job.key == key) {
            *in_flight = None;
        }
    }

    /// Keeps the queued jobs `keep` accepts and returns the rest, in queue order. A decode already in
    /// flight whose row left the view is returned too, so the caller drops its pending mark and the
    /// row can be requested again when it scrolls back.
    pub fn retain(&self, mut keep: impl FnMut(&ThumbKey) -> bool) -> Vec<ThumbKey> {
        let mut jobs = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Keep the cancellation marker until the worker releases this exact decode. If the same key
        // is queued again before then, it must not make the older decode look wanted again.
        let cancelled = {
            let mut in_flight = self
                .in_flight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            in_flight.as_mut().and_then(|job| {
                if !job.cancelled && !keep(&job.key) {
                    job.cancelled = true;
                    Some(job.key.clone())
                } else {
                    None
                }
            })
        };
        let mut dropped: Vec<ThumbKey> = cancelled.into_iter().collect();
        jobs.retain(|key| {
            let kept = keep(key);
            if !kept {
                dropped.push(key.clone());
            }
            kept
        });
        dropped
    }

    /// True when no job waits. The decoder reads it to wake the UI only for the last job of a burst
    /// (or once per interval), so a run of fast decodes costs a few projections instead of one each.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    /// Drops every queued job and cancels the decode in flight, whose worker stops at its next
    /// `wants` check. Returns how many jobs were dropped, the in-flight one included.
    pub fn clear(&self) -> usize {
        let mut jobs = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let abandoned = {
            let mut in_flight = self
                .in_flight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            in_flight.as_mut().is_some_and(|job| {
                if job.cancelled {
                    false
                } else {
                    job.cancelled = true;
                    true
                }
            })
        };
        let queued = jobs.len();
        jobs.clear();
        queued + usize::from(abandoned)
    }
}

/// Bounded LRU of decoded thumbnails, a separate bounded LRU of failed decodes, plus the set of keys
/// whose decode is queued. Failures never count against `CACHE_CAPACITY` or `CACHE_BYTES`.
/// A lookup only bumps a tick (O(1)); the oldest tick is scanned for only when an insert overflows.
#[derive(Default)]
pub struct Thumbnails {
    entries: HashMap<ThumbKey, Slot>,
    /// Failed decodes, keyed like `entries`, mapped to their last-use tick.
    failures: HashMap<ThumbKey, u64>,
    pending: HashSet<ThumbKey>,
    /// Sum of cached pixel bytes; kept in step with `entries`.
    bytes: usize,
    next_id: u64,
    clock: u64,
}

impl Thumbnails {
    /// Looks up `key` and marks it most recently used.
    pub fn lookup(&mut self, key: &ThumbKey) -> Lookup {
        self.clock += 1;
        if let Some(slot) = self.entries.get_mut(key) {
            slot.used = self.clock;
            return Lookup::Ready(slot.id, Arc::clone(&slot.pixels));
        }
        if let Some(used) = self.failures.get_mut(key) {
            *used = self.clock;
            return Lookup::Failed;
        }
        Lookup::Missing
    }

    /// Marks `key` as queued. Returns `true` only for the first request, so each file decodes once.
    /// A re-projection of a row whose decode is still waiting keeps the pending set untouched, so
    /// no key (path allocation) is cloned per frame while decodes lag behind the scroll.
    pub fn begin(&mut self, key: &ThumbKey) -> bool {
        if self.pending.contains(key) {
            return false;
        }
        self.pending.insert(key.clone());
        true
    }

    /// Forgets a finished decode without caching it (a covered window holds no pixels). The key leaves
    /// `pending`, so a visible row requests it again on uncover.
    pub fn discard(&mut self, key: &ThumbKey) {
        self.pending.remove(key);
    }

    /// Starts a full projection pass. Jobs still waiting in `queue` came from earlier passes; the pass
    /// re-requests every row it shows, so jobs whose row left the view are dropped (those rows never
    /// decode) and their keys leave `pending`, which lets a visible row request them again.
    /// Returns the number of dropped jobs.
    pub fn start_pass(&mut self, queue: &ThumbQueue) -> usize {
        self.start_pass_keeping(queue, |_| false)
    }

    /// Starts a full projection pass, keeping the queued jobs `keep` accepts.
    ///
    /// A kept job stays in the queue with its pending mark untouched, so a one-row scroll no longer
    /// re-clones and re-hashes the key of every row that is still shown; only rows that scrolled away
    /// lose their job and their pending mark.
    pub fn start_pass_keeping(
        &mut self,
        queue: &ThumbQueue,
        keep: impl FnMut(&ThumbKey) -> bool,
    ) -> usize {
        let dropped = queue.retain(keep);
        for key in &dropped {
            self.pending.remove(key);
        }
        dropped.len()
    }

    /// Stores a finished decode (`None` caches the failure) and evicts the least recently used entries.
    pub fn complete(&mut self, key: ThumbKey, pixels: Option<Vec<u8>>) {
        self.pending.remove(&key);
        self.next_id += 1;
        self.clock += 1;
        // A canvas larger than the whole pixel budget is refused instead of held: one oversized
        // decode must not break the byte bound, so it is cached as a failure and the row keeps its
        // type icon. Real thumbnails are at most `THUMB_SIZE * THUMB_SIZE * 4` bytes, so no visible
        // row changes (FileWheel's hard-cap-at-insertion precedent).
        let Some(canvas) = pixels.filter(|canvas| canvas.len() <= CACHE_BYTES) else {
            // A failure goes to its own bounded map: it costs no pixel bytes and must not push out
            // positive thumbnails, nor be pushed out by them.
            if let Some(old) = self.entries.remove(&key) {
                self.bytes -= old.size();
            }
            self.failures.insert(key, self.clock);
            while self.failures.len() > FAILURE_CAPACITY {
                let oldest = self
                    .failures
                    .iter()
                    .min_by_key(|(_, used)| **used)
                    .map(|(key, _)| key.clone());
                let Some(oldest) = oldest else { break };
                self.failures.remove(&oldest);
            }
            return;
        };
        self.failures.remove(&key);
        let slot = Slot {
            id: self.next_id,
            pixels: Arc::new(canvas),
            used: self.clock,
        };
        self.bytes += slot.size();
        if let Some(old) = self.entries.insert(key, slot) {
            self.bytes -= old.size();
        }
        while self.entries.len() > 1
            && (self.entries.len() > CACHE_CAPACITY || self.bytes > CACHE_BYTES)
        {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, slot)| slot.used)
                .map(|(key, _)| key.clone());
            let Some(oldest) = oldest else { break };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.bytes -= removed.size();
            }
        }
    }

    /// Pixel bytes currently held across every cached thumbnail and failure.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Drops every cached decode and pending mark, returning the freed pixel bytes. The id counter
    /// keeps rising, so a row that decodes again after the drop rebinds its image instead of
    /// reusing a stale id.
    pub fn clear(&mut self) -> usize {
        let freed = self.bytes;
        self.entries.clear();
        self.failures.clear();
        self.pending.clear();
        self.bytes = 0;
        freed
    }
}

/// What dropping a hidden window's thumbnail state freed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DroppedThumbs {
    /// Pixel bytes released from the cache.
    pub bytes: usize,
    /// Queued or in-flight decodes abandoned.
    pub jobs: usize,
}

/// True once a window has been hidden for the whole `HIDDEN_CACHE_GRACE`.
#[must_use]
pub fn hidden_cache_expired(hidden_for: Duration) -> bool {
    hidden_for >= HIDDEN_CACHE_GRACE
}

/// Shared state of the hidden-grace thread. `deadline` is the end of the current covered period's
/// grace (its first covered moment plus `HIDDEN_CACHE_GRACE`) and is cleared by an uncover. `armed`
/// means one thread request is outstanding, so covered transitions never queue more than one wake.
#[derive(Debug, Default)]
pub struct GraceClock {
    deadline: Option<Instant>,
    armed: bool,
}

/// What the grace thread does after reading a `GraceClock`.
#[derive(Debug, PartialEq, Eq)]
pub enum GraceStep {
    /// The grace is not over (or a re-cover moved the deadline): sleep this long and read again.
    Sleep(Duration),
    /// The grace elapsed while covered: send one `HiddenCacheDue` wake. The clock is disarmed.
    Fire,
    /// Uncovered, so the pending drop is cancelled. The clock is disarmed.
    Idle,
}

impl GraceClock {
    /// A covered transition at `now`. Returns true when the caller must send one thread request. A
    /// covered period that already has a deadline keeps it, and an outstanding request is reused.
    pub fn cover(&mut self, now: Instant) -> bool {
        if self.deadline.is_some() {
            return false;
        }
        self.deadline = Some(now + HIDDEN_CACHE_GRACE);
        if self.armed {
            false
        } else {
            self.armed = true;
            true
        }
    }

    /// An uncover cancels the pending drop. An outstanding request stays armed and finds no deadline.
    pub fn uncover(&mut self) {
        self.deadline = None;
    }

    /// One read by the grace thread at `now`.
    pub fn step(&mut self, now: Instant) -> GraceStep {
        match self.deadline {
            None => {
                self.armed = false;
                GraceStep::Idle
            }
            Some(due) if now < due => GraceStep::Sleep(due - now),
            Some(_) => {
                self.armed = false;
                GraceStep::Fire
            }
        }
    }
}

/// Hidden-window policy for the thumbnail and app-icon cache. The UI forwards each `Visibility`
/// change and each wake; once the window has stayed covered for `HIDDEN_CACHE_GRACE` the cache and
/// its queued decodes are dropped, so a background explorer holds no thumbnail pixels. The grace
/// thread (`scroll::spawn_hidden_grace`) reads the shared `GraceClock` for its wake, and revealed
/// rows decode again on demand.
#[derive(Debug, Default)]
pub struct HiddenCache {
    hidden_since: Option<Instant>,
    /// The grace has already dropped the cache for this covered period. The window stays covered
    /// (`is_hidden` is still true), so the drop is charged once and no new decode is requested.
    dropped: bool,
    /// Shared with the grace thread. Only `grace_cover` and `grace_uncover` change it from the UI.
    grace: Arc<Mutex<GraceClock>>,
}

impl HiddenCache {
    /// Records a visibility change at `now`. Becoming obscured starts the grace; an uncover cancels
    /// it so a quick alt-tab back keeps every ready row.
    pub fn set_hidden(&mut self, hidden: bool, now: Instant) {
        if hidden {
            self.hidden_since.get_or_insert(now);
        } else {
            self.hidden_since = None;
            self.dropped = false;
        }
    }

    /// The clock the grace thread reads.
    #[must_use]
    pub fn grace_clock(&self) -> Arc<Mutex<GraceClock>> {
        Arc::clone(&self.grace)
    }

    /// Forwards a covered transition at `now`. True when one thread request must be sent.
    #[must_use]
    pub fn grace_cover(&self, now: Instant) -> bool {
        self.clock().cover(now)
    }

    /// Forwards an uncover, which cancels the pending drop.
    pub fn grace_uncover(&self) {
        self.clock().uncover();
    }

    fn clock(&self) -> std::sync::MutexGuard<'_, GraceClock> {
        self.grace
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// True while the window is covered (hidden since a change and not yet uncovered). It stays true
    /// after the grace drops the cache, so a covered window never looks visible to the refresh path.
    #[must_use]
    pub fn is_hidden(&self) -> bool {
        self.hidden_since.is_some()
    }

    /// When the grace ends, so the caller arms a single wake instead of polling.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        if self.dropped {
            return None;
        }
        self.hidden_since?.checked_add(HIDDEN_CACHE_GRACE)
    }

    /// True once the grace has dropped the cache for the current covered period. Cleared by an uncover.
    #[must_use]
    pub fn is_dropped(&self) -> bool {
        self.dropped
    }

    /// True once the window has been hidden for the whole grace and the cache is still held.
    #[must_use]
    pub fn is_due(&self, now: Instant) -> bool {
        !self.dropped
            && self
                .hidden_since
                .is_some_and(|since| hidden_cache_expired(now.saturating_duration_since(since)))
    }

    /// Drops the cache and its queued decodes once the grace has elapsed. `None` means the window is
    /// visible, still inside the grace, or its cache was already dropped.
    pub fn check(
        &mut self,
        now: Instant,
        cache: &mut Thumbnails,
        queue: &ThumbQueue,
    ) -> Option<DroppedThumbs> {
        if !self.is_due(now) {
            return None;
        }
        self.dropped = true;
        Some(DroppedThumbs {
            bytes: cache.clear(),
            jobs: queue.clear(),
        })
    }
}

#[cfg(test)]
mod grace_clock_tests {
    use super::*;

    #[test]
    fn covered_period_arms_one_request_and_measures_from_first_cover() {
        let t0 = Instant::now();
        let mut clock = GraceClock::default();
        assert!(clock.cover(t0), "first cover needs a request");
        // Still covered later: no second request, and the deadline stays at t0 + grace.
        assert!(!clock.cover(t0 + Duration::from_secs(5)));
        assert!(!clock.cover(t0 + Duration::from_secs(20)));
        assert_eq!(
            clock.step(t0 + Duration::from_secs(5)),
            GraceStep::Sleep(Duration::from_secs(25))
        );
        assert_eq!(clock.step(t0 + HIDDEN_CACHE_GRACE), GraceStep::Fire);
        // Fired but still covered: a repeated cover queues nothing.
        assert!(!clock.cover(t0 + Duration::from_secs(40)));
    }

    #[test]
    fn uncover_cancels_and_recover_reuses_the_outstanding_request() {
        let t0 = Instant::now();
        let mut clock = GraceClock::default();
        assert!(clock.cover(t0));
        clock.uncover();
        let t1 = t0 + Duration::from_secs(10);
        assert!(!clock.cover(t1), "the request from t0 is still outstanding");
        // The old deadline is not the grace end: the drop waits for t1 + grace.
        assert_eq!(
            clock.step(t0 + HIDDEN_CACHE_GRACE),
            GraceStep::Sleep(Duration::from_secs(10))
        );
        assert_eq!(clock.step(t1 + HIDDEN_CACHE_GRACE), GraceStep::Fire);
    }

    #[test]
    fn uncovered_wake_goes_idle_and_the_next_cover_requests_again() {
        let t0 = Instant::now();
        let mut clock = GraceClock::default();
        assert!(clock.cover(t0));
        clock.uncover();
        assert_eq!(clock.step(t0 + HIDDEN_CACHE_GRACE), GraceStep::Idle);
        assert!(
            clock.cover(t0 + HIDDEN_CACHE_GRACE + Duration::from_secs(1)),
            "the disarmed clock needs a fresh request"
        );
    }
}

#[cfg(test)]
mod tests;
