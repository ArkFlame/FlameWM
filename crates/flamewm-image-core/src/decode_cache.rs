//! On-disk cache of decoded wallpaper rasters under `$XDG_CACHE_HOME/flamewm/decoded`.
//!
//! An entry is keyed by source path, byte length, mtime and file identity (device, inode, ctime),
//! so an edited or replaced file never serves stale pixels even when path, length and mtime are
//! unchanged. File name: `<path hash>-<key hash>.rgba`, so every entry for one source
//! path shares a prefix. Layout: 8-byte magic, `u32` LE width, `u32` LE height, then straight RGBA8.
//! Every cache failure (missing dir, short or corrupt entry, unwritable cache) falls back to a
//! plain decode, so the cache can only remove work, never change the result.
//!
//! Bounds: a write removes older entries for the same source path, then evicts least recently
//! used entries (mtime; a hit refreshes it) until the directory is at most [`MAX_CACHE_BYTES`].
//! The entry just written is never evicted. Temp files left by an interrupted write are swept on
//! that same scan once they are stale, and an entry that fails to read is removed instead of
//! being retried on every access.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::RgbaImage;
use crate::wallpaper::{WallpaperFit, check_cancelled, compose, compose_region_until};

const MAGIC: &[u8; 8] = b"FWRGBA01";
const HEADER_LEN: usize = 16;
/// Total size budget for the decoded-wallpaper cache directory.
pub const MAX_CACHE_BYTES: u64 = 64 * 1024 * 1024;
/// Total entry budget for the decoded-wallpaper cache directory.
const MAX_CACHE_ENTRIES: usize = 256;
/// A temp file older than this is an orphan from a crashed writer, never an active write.
const TEMP_MAX_AGE: Duration = Duration::from_secs(60 * 60);
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Decodes `path` to natural-size straight RGBA8, reusing a cached raster when its key matches.
pub fn decode_file_cached(path: &Path) -> Result<RgbaImage, String> {
    decode_file_cached_until(path, &|| false)
}

/// Reads or decodes a natural raster, checking cancellation between I/O and codec stages.
pub fn decode_file_cached_until(
    path: &Path,
    cancelled: &impl Fn() -> bool,
) -> Result<RgbaImage, String> {
    let meta = fs::metadata(path).ok();
    let key = meta.as_ref().and_then(|meta| source_key(path, meta));
    decode_file_cached_keyed(path, key.as_ref(), cancelled)
}

fn decode_file_cached_keyed(
    path: &Path,
    key: Option<&MemoryKey>,
    cancelled: &impl Fn() -> bool,
) -> Result<RgbaImage, String> {
    check_cancelled(cancelled)?;
    let entry = key.and_then(entry_for);
    if let Some(image) = entry.as_deref().and_then(read_entry) {
        check_cancelled(cancelled)?;
        return Ok(image);
    }
    let image = crate::wallpaper::decode_file_checked(path, cancelled)?;
    check_cancelled(cancelled)?;
    if let Some(entry) = entry.as_deref() {
        write_entry(entry, &image);
    }
    Ok(image)
}

/// Decodes `path`, composes it to exactly `width` x `height` with `fit`, and reuses a bounded
/// on-disk entry keyed by source identity *and* requested output. The natural-size source lives
/// only inside this call and is dropped before return, so a cache hit returns output-sized
/// pixels without ever materialising a full-resolution buffer.
pub fn decode_file_composed_cached(
    path: &Path,
    width: u32,
    height: u32,
    fit: WallpaperFit,
) -> Result<RgbaImage, String> {
    decode_composed(path, width, height, fit, &|| false, |natural| {
        // Same-size natural is already the composed result (every fit maps it onto itself), so
        // move it instead of letting `compose` clone the full frame.
        if (natural.width, natural.height) == (width, height) {
            Some(natural)
        } else {
            compose(&natural, width, height, fit)
        }
    })
}

/// Reuses the composed cache and stops superseded work between decode stages and output rows.
pub fn decode_file_composed_cached_until(
    path: &Path,
    width: u32,
    height: u32,
    fit: WallpaperFit,
    cancelled: &impl Fn() -> bool,
) -> Result<RgbaImage, String> {
    crate::check_size_limits(width, height)?;
    let meta = fs::metadata(path).ok();
    let key = meta.as_ref().and_then(|meta| source_key(path, meta));
    decode_composed_cached_keyed(path, key.as_ref(), width, height, fit, cancelled)
}

/// Composed decode shared by the public path and the shared-handle path, so one metadata
/// snapshot both validates the memo key and names the on-disk entry.
fn decode_composed_cached_keyed(
    path: &Path,
    key: Option<&MemoryKey>,
    width: u32,
    height: u32,
    fit: WallpaperFit,
    cancelled: &impl Fn() -> bool,
) -> Result<RgbaImage, String> {
    decode_composed_keyed(path, key, width, height, fit, cancelled, |natural| {
        if (natural.width, natural.height) == (width, height) {
            Some(natural)
        } else {
            compose_region_until(
                &natural,
                width,
                height,
                fit,
                (0, 0, width, height),
                cancelled,
            )
        }
    })
}

fn decode_composed(
    path: &Path,
    width: u32,
    height: u32,
    fit: WallpaperFit,
    cancelled: &impl Fn() -> bool,
    compose: impl FnOnce(RgbaImage) -> Option<RgbaImage>,
) -> Result<RgbaImage, String> {
    let meta = fs::metadata(path).ok();
    let key = meta.as_ref().and_then(|meta| source_key(path, meta));
    decode_composed_keyed(path, key.as_ref(), width, height, fit, cancelled, compose)
}

fn decode_composed_keyed(
    path: &Path,
    key: Option<&MemoryKey>,
    width: u32,
    height: u32,
    fit: WallpaperFit,
    cancelled: &impl Fn() -> bool,
    compose: impl FnOnce(RgbaImage) -> Option<RgbaImage>,
) -> Result<RgbaImage, String> {
    check_cancelled(cancelled)?;
    let entry = key
        .and_then(entry_for)
        .map(|base| composed_entry(&base, width, height, fit));
    if let Some(image) = entry.as_deref().and_then(read_entry) {
        check_cancelled(cancelled)?;
        return Ok(image);
    }
    let natural = crate::wallpaper::decode_file_checked(path, cancelled)?;
    check_cancelled(cancelled)?;
    let composed = compose(natural);
    check_cancelled(cancelled)?;
    let composed =
        composed.ok_or_else(|| format!("wallpaper {} has no composable size", path.display()))?;
    if let Some(entry) = entry.as_deref() {
        write_entry(entry, &composed);
    }
    Ok(composed)
}

/// Derives the output-sized entry name from a source-identity entry. `prune` keeps the same
/// path-hash owner prefix, so older variants for this source remain bounded like any other entry.
fn composed_entry(base: &Path, width: u32, height: u32, fit: WallpaperFit) -> PathBuf {
    let stem = base
        .file_stem()
        .map_or_else(|| "entry".to_string(), |s| s.to_string_lossy().into_owned());
    base.with_file_name(format!("{stem}-{width}x{height}-{}.rgba", fit_code(fit)))
}

fn fit_code(fit: WallpaperFit) -> u8 {
    match fit {
        WallpaperFit::Fill => 0,
        WallpaperFit::Fit => 1,
        WallpaperFit::Stretch => 2,
        WallpaperFit::Center => 3,
        WallpaperFit::Tile => 4,
    }
}

/// Identity of one decoded raster in this process. The same tuple that selects the on-disk
/// entry also selects the in-process handle, so an edited file can never reuse stale pixels.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct MemoryKey {
    path_hash: u64,
    len: u64,
    mtime_ns: u128,
    dev: u64,
    ino: u64,
    ctime_ns: i128,
}

/// At most one root-sized raster is kept here. A new source replaces the old handle, so the
/// previous full-resolution buffer is released instead of being retained beside the new one.
fn memory() -> &'static Mutex<HashMap<MemoryKey, Arc<RgbaImage>>> {
    static MEMORY: OnceLock<Mutex<HashMap<MemoryKey, Arc<RgbaImage>>>> = OnceLock::new();
    MEMORY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Identity of one source file from a single metadata snapshot. Both the in-process memo key
/// and the on-disk entry name derive from this, so one access never stats the source twice.
fn source_key(path: &Path, meta: &fs::Metadata) -> Option<MemoryKey> {
    let mtime_ns = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let (dev, ino, ctime_ns) = file_identity(meta);
    // Hash the exact OS bytes: a lossy form maps distinct non-UTF-8 names onto one key.
    // For UTF-8 paths the encoded bytes are identical to the old lossy bytes.
    Some(MemoryKey {
        path_hash: fnv1a(0xcbf2_9ce4_8422_2325, path.as_os_str().as_encoded_bytes()),
        len: meta.len(),
        mtime_ns,
        dev,
        ino,
        ctime_ns,
    })
}

/// Extra identity from metadata already fetched for the key. `dev`/`ino` distinguish a replaced
/// file, and `ctime` changes on every write and cannot be set from userspace, so a content change
/// that keeps path, length and mtime (coarse-mtime filesystems, restored timestamps) still misses.
#[cfg(unix)]
fn file_identity(meta: &fs::Metadata) -> (u64, u64, i128) {
    use std::os::unix::fs::MetadataExt;
    let ctime_ns = i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec());
    (meta.dev(), meta.ino(), ctime_ns)
}

#[cfg(not(unix))]
fn file_identity(_meta: &fs::Metadata) -> (u64, u64, i128) {
    (0, 0, 0)
}

fn memory_get(key: &MemoryKey) -> Option<Arc<RgbaImage>> {
    let map = memory()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.get(key).cloned()
}

fn memory_put(key: MemoryKey, image: Arc<RgbaImage>) {
    let mut map = memory()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.clear();
    map.insert(key, image);
}

/// Composed rasters for the current source, keyed by source identity and requested output.
/// Bounded by [`MAX_COMPOSED_MEMO_BYTES`] and [`MAX_COMPOSED_MEMO_ENTRIES`]; entries of other
/// sources are dropped when a new source is stored.
type ComposedKey = (MemoryKey, u32, u32, u8);
const MAX_COMPOSED_MEMO_BYTES: usize = 64 * 1024 * 1024;
const MAX_COMPOSED_MEMO_ENTRIES: usize = 8;

fn composed_memo() -> &'static Mutex<HashMap<ComposedKey, Arc<RgbaImage>>> {
    static MEMO: OnceLock<Mutex<HashMap<ComposedKey, Arc<RgbaImage>>>> = OnceLock::new();
    MEMO.get_or_init(|| Mutex::new(HashMap::new()))
}

fn composed_memo_get(key: &ComposedKey) -> Option<Arc<RgbaImage>> {
    let map = composed_memo()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.get(key).cloned()
}

fn composed_memo_put(key: ComposedKey, image: Arc<RgbaImage>) {
    let bytes = image.pixels.len();
    if bytes > MAX_COMPOSED_MEMO_BYTES {
        return;
    }
    let mut map = composed_memo()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.retain(|existing, _| existing.0 == key.0);
    let held: usize = map.values().map(|held| held.pixels.len()).sum();
    if held + bytes > MAX_COMPOSED_MEMO_BYTES || map.len() >= MAX_COMPOSED_MEMO_ENTRIES {
        map.clear();
    }
    map.insert(key, image);
}

/// Like [`decode_file_composed_cached_until`], but returns a shared handle. Outputs that request the
/// same size and fit for an unchanged source borrow one composed raster instead of re-reading it.
pub fn decode_file_composed_shared_until(
    path: &Path,
    width: u32,
    height: u32,
    fit: WallpaperFit,
    cancelled: &impl Fn() -> bool,
) -> Result<Arc<RgbaImage>, String> {
    check_cancelled(cancelled)?;
    let meta = fs::metadata(path).ok();
    let source = meta.as_ref().and_then(|meta| source_key(path, meta));
    let key = source.map(|key| (key, width, height, fit_code(fit)));
    if let Some(image) = key.and_then(|key| composed_memo_get(&key)) {
        return Ok(image);
    }
    crate::check_size_limits(width, height)?;
    let image = Arc::new(decode_composed_cached_keyed(
        path,
        source.as_ref(),
        width,
        height,
        fit,
        cancelled,
    )?);
    // A decode the caller has already superseded (a newer request, a solid switch) must not park
    // its output-sized raster in the memo, where it would stay held with nothing showing it.
    if let Some(key) = key
        && !cancelled()
    {
        composed_memo_put(key, Arc::clone(&image));
    }
    Ok(image)
}

/// Decodes `path` once per process for an unchanged path, byte length and mtime, returning a
/// shared handle that every consumer can borrow. Other processes still reuse the on-disk entry
/// produced by [`decode_file_cached`], so no consumer re-decodes the same pixels.
pub fn decode_file_shared(path: &Path) -> Result<Arc<RgbaImage>, String> {
    let meta = fs::metadata(path).ok();
    let key = meta.as_ref().and_then(|meta| source_key(path, meta));
    if let Some(image) = key.as_ref().and_then(memory_get) {
        return Ok(image);
    }
    let image = Arc::new(decode_file_cached_keyed(path, key.as_ref(), &|| false)?);
    if let Some(key) = key {
        memory_put(key, Arc::clone(&image));
    }
    Ok(image)
}

/// Drops the process-local decoded raster. Call when no consumer needs it, for example when a
/// solid fill covers the desktop, so the full-resolution buffer is not retained unnecessarily.
/// The on-disk cache remains valid and the next request produces identical pixels.
pub fn release_shared_raster() {
    let mut map = memory()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.clear();
    composed_memo()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

fn fnv1a(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// On-disk entry name for one source identity, hashed from the same snapshot that selects the
/// in-process handle.
fn entry_for(key: &MemoryKey) -> Option<PathBuf> {
    let mut hash = fnv1a(key.path_hash, &key.len.to_le_bytes());
    hash = fnv1a(hash, &key.mtime_ns.to_le_bytes());
    hash = fnv1a(hash, &key.dev.to_le_bytes());
    hash = fnv1a(hash, &key.ino.to_le_bytes());
    hash = fnv1a(hash, &key.ctime_ns.to_le_bytes());
    Some(cache_dir()?.join(format!("{:016x}-{hash:016x}.rgba", key.path_hash)))
}

fn cache_dir() -> Option<PathBuf> {
    let base = flamewm_api::paths::XdgDirs::from_env()
        .cache_dir()?
        .to_path_buf();
    Some(base.join("flamewm").join("decoded"))
}

fn read_entry(entry: &Path) -> Option<RgbaImage> {
    let mut file = fs::File::open(entry).ok()?;
    let opened = file.metadata().ok()?;
    let image = read_entry_data(entry, &mut file, &opened);
    if image.is_none() && fs::metadata(entry).is_ok_and(|current| same_file(&opened, &current)) {
        // A failed read would be retried on every access. Remove it so the next decode rewrites
        // it, but only while the path still names the file that failed: a concurrent writer may
        // have renamed a fresh entry over it.
        let _ = fs::remove_file(entry);
    }
    image
}

/// Whether two metadata snapshots name the same file.
#[cfg(unix)]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.len() == b.len() && a.modified().ok() == b.modified().ok()
}

fn read_entry_data(entry: &Path, file: &mut fs::File, opened: &fs::Metadata) -> Option<RgbaImage> {
    let mut header = [0u8; HEADER_LEN];
    file.read_exact(&mut header).ok()?;
    if &header[..8] != MAGIC {
        return None;
    }
    let width = u32::from_le_bytes(header[8..12].try_into().ok()?);
    let height = u32::from_le_bytes(header[12..16].try_into().ok()?);
    let expected = validated_raster_len(width, height, opened.len())?;
    // Read the raster directly into its final allocation: reading the whole file and then
    // draining the header shifted every pixel once.
    let mut bytes = vec![0u8; expected];
    file.read_exact(&mut bytes).ok()?;
    // Any trailing byte means a corrupt length, as the old exact-length check rejected.
    let mut trailing = [0u8; 1];
    if file.read(&mut trailing).ok()? != 0 {
        return None;
    }
    let image = RgbaImage::from_rgba8(width, height, bytes)?;
    touch(entry);
    Some(image)
}

fn validated_raster_len(width: u32, height: u32, file_len: u64) -> Option<usize> {
    crate::check_size_limits(width, height).ok()?;
    let expected = u64::from(width) * u64::from(height) * 4;
    if file_len != expected + HEADER_LEN as u64 {
        return None;
    }
    usize::try_from(expected).ok()
}

/// Marks `entry` as recently used for LRU eviction. Failure only leaves the old order in place.
fn touch(entry: &Path) {
    if let Ok(file) = fs::OpenOptions::new().write(true).open(entry) {
        let _ = file.set_modified(SystemTime::now());
    }
}

fn write_entry(entry: &Path, image: &RgbaImage) {
    // `prune` never removes the entry just written, so a raster above the whole budget would be
    // written, synced and then kept, leaving the directory over `MAX_CACHE_BYTES` until another
    // entry replaced it. Such an image is decoded again instead of cached.
    if image.pixels.len() as u64 > MAX_CACHE_BYTES {
        return;
    }
    let Some(dir) = entry.parent() else { return };
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    // Write to a unique temp name, then rename, so readers never see a partial entry.
    // Stream the header and then the raster from the decoded image: staging both in one Vec
    // would duplicate the whole frame (tens of MiB for a 4K wallpaper) before it is freed.
    let mut header = [0u8; HEADER_LEN];
    header[..8].copy_from_slice(&MAGIC[..]);
    header[8..12].copy_from_slice(&image.width.to_le_bytes());
    header[12..16].copy_from_slice(&image.height.to_le_bytes());
    let temp = entry.with_extension(format!(
        "rgba.{}.{}.tmp",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let Ok(mut file) = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
    else {
        return;
    };
    let written = file
        .write_all(&header)
        .and_then(|()| file.write_all(&image.pixels))
        // Data durable before the rename publishes it: after a power loss the entry is whole or
        // absent, never a valid-length zero raster served as a cache hit.
        .and_then(|()| file.sync_all());
    drop(file);
    if written.is_err() || fs::rename(&temp, entry).is_err() {
        let _ = fs::remove_file(&temp);
        return;
    }
    prune(dir, entry, MAX_CACHE_BYTES);
}

fn obsolete_source_identity(name: &str, keep: &str) -> bool {
    fn identity(name: &str) -> Option<(&str, &str)> {
        let stem = name.strip_suffix(".rgba")?;
        let (owner, rest) = stem.split_once('-')?;
        let key = rest.split('-').next()?;
        if owner.is_empty() || key.is_empty() {
            return None;
        }
        Some((owner, key))
    }
    matches!((identity(name), identity(keep)), (Some((owner, key)), Some((keep_owner, keep_key))) if owner == keep_owner && key != keep_key)
}

/// Removes obsolete identities for the source, then evicts least recently used files until the
/// directory holds at most `max_bytes`. `keep` is never removed. Unreadable entries are skipped.
fn prune(dir: &Path, keep: &Path, max_bytes: u64) {
    let Some(keep_name) = keep.file_name().map(|name| name.to_string_lossy()) else {
        return;
    };
    let Ok(read) = fs::read_dir(dir) else { return };
    let now = SystemTime::now();
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for item in read.flatten() {
        let Ok(meta) = item.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let path = item.path();
        // Borrow the entry name instead of copying it: `to_string_lossy` allocates only for a
        // non-UTF-8 name. The `OsString` stays alive so the borrowed form can be used below.
        let file_name = item.file_name();
        let name = file_name.to_string_lossy();
        if name.ends_with(".tmp") {
            // A writer that crashed before its rename leaves a temp that nothing else removes
            // and the byte budget never counted. Sweep stale temps on this same scan; a fresh
            // temp belongs to an active writer.
            let stale = meta
                .modified()
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age >= TEMP_MAX_AGE);
            if stale {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        if obsolete_source_identity(&name, &keep_name) && fs::remove_file(&path).is_ok() {
            continue;
        }
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        files.push((modified, meta.len(), path));
    }
    let mut total: u64 = files.iter().map(|(_, len, _)| len).sum();
    let mut remaining = files.len();
    if remaining <= MAX_CACHE_ENTRIES && total <= max_bytes {
        return;
    }
    files.sort_by_key(|(modified, _, _)| *modified);
    for (_, len, path) in files {
        if remaining <= MAX_CACHE_ENTRIES && total <= max_bytes {
            break;
        }
        if path
            .file_name()
            .is_some_and(|name| name == keep_name.as_ref())
        {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            total -= len;
            remaining -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fw-decode-cache-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Writes `name` with `len` bytes and an mtime `age_secs` before now (larger = older).
    fn put(dir: &Path, name: &str, len: usize, age_secs: u64) {
        let path = dir.join(name);
        fs::write(&path, vec![0u8; len]).unwrap();
        let when = SystemTime::now() - std::time::Duration::from_secs(age_secs);
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|item| item.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn entry_round_trips_and_rejects_corrupt_length() {
        let dir = scratch("roundtrip");
        let entry = dir.join("entry.rgba");
        let image = RgbaImage::from_rgba8(2, 1, vec![1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        write_entry(&entry, &image);
        let back = read_entry(&entry).expect("valid entry reads back");
        assert_eq!((back.width, back.height), (2, 1));
        assert_eq!(back.pixels, image.pixels);
        let mut bytes = fs::read(&entry).unwrap();
        bytes.pop();
        fs::write(&entry, &bytes).unwrap();
        assert!(read_entry(&entry).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn composed_entry_is_keyed_by_output_and_fit() {
        let dir = scratch("composed-key");
        let base = dir.join("abcd-1234.rgba");
        let full_hd = composed_entry(&base, 1920, 1080, WallpaperFit::Fill);
        let smaller = composed_entry(&base, 1280, 720, WallpaperFit::Fill);
        let other_fit = composed_entry(&base, 1920, 1080, WallpaperFit::Fit);
        assert_ne!(
            full_hd, smaller,
            "target size must select a different entry"
        );
        assert_ne!(full_hd, other_fit, "fit must select a different entry");
        let image = RgbaImage::from_rgba8(2, 1, vec![9, 8, 7, 6, 5, 4, 3, 2]).unwrap();
        write_entry(&full_hd, &image);
        let back = read_entry(&full_hd).expect("composed entry reads back");
        assert_eq!((back.width, back.height), (2, 1));
        assert_eq!(back.pixels, image.pixels);
        assert!(read_entry(&smaller).is_none(), "other target has no entry");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn composed_entry_preserves_current_variants() {
        let dir = scratch("composed-owner");
        let base = dir.join("abcd-1234.rgba");
        let old = composed_entry(&base, 800, 600, WallpaperFit::Fill);
        let new = composed_entry(&base, 1920, 1080, WallpaperFit::Fill);
        let image = RgbaImage::from_rgba8(1, 1, vec![1, 2, 3, 4]).unwrap();
        write_entry(&old, &image);
        write_entry(&new, &image);
        assert_eq!(names(&dir).len(), 2, "current variants should be retained");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validates_raster_dimensions_and_exact_length() {
        assert_eq!(validated_raster_len(2, 1, 24), Some(8));
        assert_eq!(validated_raster_len(0, 1, 16), None);
        assert_eq!(validated_raster_len(u32::MAX, u32::MAX, 16), None);
        assert_eq!(validated_raster_len(2, 1, 23), None);
        assert_eq!(validated_raster_len(2, 1, 25), None);
    }

    #[test]
    fn obsolete_identity_preserves_variants_and_other_sources() {
        let keep = "aaaa-2222-1920x1080-0.rgba";
        assert!(obsolete_source_identity("aaaa-1111.rgba", keep));
        assert!(obsolete_source_identity("aaaa-1111-800x600-1.rgba", keep));
        assert!(!obsolete_source_identity("aaaa-2222.rgba", keep));
        assert!(!obsolete_source_identity("aaaa-2222-800x600-1.rgba", keep));
        assert!(!obsolete_source_identity("bbbb-1111.rgba", keep));
        assert!(!obsolete_source_identity("aaaa-1111.tmp", keep));
    }

    #[test]
    fn write_removes_older_entries_for_the_same_source_path() {
        let dir = scratch("stale");
        put(&dir, "aaaa-1111.rgba", 10, 30);
        put(&dir, "aaaa-2222.rgba", 10, 20);
        put(&dir, "bbbb-3333.rgba", 10, 10);
        prune(&dir, &dir.join("aaaa-2222.rgba"), MAX_CACHE_BYTES);
        assert_eq!(names(&dir), ["aaaa-2222.rgba", "bbbb-3333.rgba"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn budget_evicts_least_recently_used_first() {
        let dir = scratch("budget");
        put(&dir, "aaaa-1111.rgba", 40, 300);
        put(&dir, "bbbb-2222.rgba", 40, 200);
        put(&dir, "cccc-3333.rgba", 40, 100);
        put(&dir, "dddd-4444.rgba", 40, 0);
        prune(&dir, &dir.join("dddd-4444.rgba"), 100);
        assert_eq!(names(&dir), ["cccc-3333.rgba", "dddd-4444.rgba"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn written_entry_is_never_evicted_even_when_it_alone_exceeds_budget() {
        let dir = scratch("keep");
        put(&dir, "aaaa-1111.rgba", 10, 500);
        put(&dir, "bbbb-2222.rgba", 200, 1000);
        prune(&dir, &dir.join("bbbb-2222.rgba"), 100);
        assert_eq!(names(&dir), ["bbbb-2222.rgba"]);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Repeated wallpaper changes must not grow the directory past the entry cap. Distinct owner
    /// prefixes keep `prune` from removing these as stale siblings; a generous byte budget leaves
    /// the entry count as the only bound that can evict.
    #[test]
    fn entry_count_cap_evicts_least_recently_used() {
        let dir = scratch("entry-cap");
        let total = MAX_CACHE_ENTRIES + 4;
        let name = |index: usize| format!("{index:04x}-{index:04x}.rgba");
        for index in 0..total {
            put(&dir, &name(index), 8, (total - index) as u64);
        }
        let keep = dir.join(name(total - 1));
        let keep_name = name(total - 1);
        prune(&dir, &keep, MAX_CACHE_BYTES);
        let held = names(&dir);
        assert!(
            held.len() <= MAX_CACHE_ENTRIES,
            "cache held {} entries",
            held.len()
        );
        assert!(held.contains(&keep_name), "written entry was evicted");
        for index in 0..4 {
            assert!(!held.contains(&name(index)), "oldest entry survived");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn source_key_separates_distinct_non_utf8_names() {
        use std::os::unix::ffi::OsStrExt;
        let meta = fs::metadata(std::env::temp_dir()).unwrap();
        let a = PathBuf::from(std::ffi::OsStr::from_bytes(b"/x/a\xff.png"));
        let b = PathBuf::from(std::ffi::OsStr::from_bytes(b"/x/a\xfe.png"));
        let key_a = source_key(&a, &meta).unwrap();
        let key_b = source_key(&b, &meta).unwrap();
        assert_ne!(key_a.path_hash, key_b.path_hash);
    }
}
