//! Byte-bounded LRU of finished text-shadow images.
//!
//! A value is the blurred, premultiplied ARGB32 image of one text run, placed at its origin (the
//! pad is a function of the blur radius, which is part of the key). It holds no position and no
//! clip: placement and clipping are applied after lookup, so a run that moves reuses its image.
//!
//! The key covers every input that changes the stored pixels: font family and text (the glyph
//! coverage), size and weight (the Xft face), blur radius (the kernel and pad) and colour (the
//! RGB and the alpha scale). Two runs that differ in any of these never share an image.
//!
//! Capacity is [`TEXT_SHADOW_CACHE_BYTES`] of image bytes (4 bytes per pixel). When an insert
//! would exceed it, least-recently-used entries are dropped until it fits. An image larger than
//! the whole budget is returned to the caller but not retained.

use std::borrow::Borrow;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::os::raw::c_ulong;
use std::rc::Rc;

/// Upper bound on the summed ARGB32 image bytes one cache holds (16 MiB).
///
/// Sized to the settings window's working set: 552 distinct shadows, 14.3 MiB of images, measured
/// on one startup. A 4 MiB cap evicted in the repeating paint order and missed 1186 of 2936
/// draws. Each cached image also has a server-side pixmap of the same size, so this is up to
/// 16 MiB on the client and 16 MiB on the X server per process.
pub const TEXT_SHADOW_CACHE_BYTES: usize = 16 * 1024 * 1024;
/// Bounds key storage and per-entry map/index overhead, which are not included in image bytes.
const MAX_CACHE_ENTRIES: usize = 4096;
const MAX_KEY_BYTES: usize = 256;

/// Identity of one shadow image. `size` and `radius` are stored as bit patterns, so keys compare
/// exactly as the pixels were computed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowKey {
    family: String,
    text: String,
    size_bits: u32,
    weight: u16,
    radius_bits: u32,
    color: [u8; 4],
}

impl ShadowKey {
    pub fn new(
        family: &str,
        text: &str,
        size: f32,
        weight: u16,
        radius: f32,
        color: [u8; 4],
    ) -> Self {
        Self {
            family: family.to_owned(),
            text: text.to_owned(),
            size_bits: size.to_bits(),
            weight,
            radius_bits: radius.to_bits(),
            color,
        }
    }
}

/// Read-only view of a shadow key. Owned and borrowed keys both implement it, and the map hashes
/// and compares through it, so a lookup never builds the two owned `String`s a `ShadowKey` holds.
pub trait ShadowKeyView {
    fn family(&self) -> &str;
    fn text(&self) -> &str;
    fn size_bits(&self) -> u32;
    fn weight(&self) -> u16;
    fn radius_bits(&self) -> u32;
    fn color(&self) -> [u8; 4];
}

fn hash_view<H: Hasher>(view: &dyn ShadowKeyView, state: &mut H) {
    view.family().hash(state);
    view.text().hash(state);
    view.size_bits().hash(state);
    view.weight().hash(state);
    view.radius_bits().hash(state);
    view.color().hash(state);
}

impl<'a> Hash for dyn ShadowKeyView + 'a {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_view(self, state);
    }
}

impl<'a> PartialEq for dyn ShadowKeyView + 'a {
    fn eq(&self, other: &Self) -> bool {
        self.family() == other.family()
            && self.text() == other.text()
            && self.size_bits() == other.size_bits()
            && self.weight() == other.weight()
            && self.radius_bits() == other.radius_bits()
            && self.color() == other.color()
    }
}

impl<'a> Eq for dyn ShadowKeyView + 'a {}

impl ShadowKeyView for ShadowKey {
    fn family(&self) -> &str {
        &self.family
    }
    fn text(&self) -> &str {
        &self.text
    }
    fn size_bits(&self) -> u32 {
        self.size_bits
    }
    fn weight(&self) -> u16 {
        self.weight
    }
    fn radius_bits(&self) -> u32 {
        self.radius_bits
    }
    fn color(&self) -> [u8; 4] {
        self.color
    }
}

impl Hash for ShadowKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_view(self, state);
    }
}

impl<'a> Borrow<dyn ShadowKeyView + 'a> for ShadowKey {
    fn borrow(&self) -> &(dyn ShadowKeyView + 'a) {
        self
    }
}

/// Borrowed lookup key. Build one per paint and pass it to [`TextShadowCache::get`]; no copy.
#[derive(Clone, Copy, Debug)]
pub struct ShadowRef<'a> {
    family: &'a str,
    text: &'a str,
    size_bits: u32,
    weight: u16,
    radius_bits: u32,
    color: [u8; 4],
}

impl<'a> ShadowRef<'a> {
    pub fn new(
        family: &'a str,
        text: &'a str,
        size: f32,
        weight: u16,
        radius: f32,
        color: [u8; 4],
    ) -> Self {
        Self {
            family,
            text,
            size_bits: size.to_bits(),
            weight,
            radius_bits: radius.to_bits(),
            color,
        }
    }
}

impl ShadowKeyView for ShadowRef<'_> {
    fn family(&self) -> &str {
        self.family
    }
    fn text(&self) -> &str {
        self.text
    }
    fn size_bits(&self) -> u32 {
        self.size_bits
    }
    fn weight(&self) -> u16 {
        self.weight
    }
    fn radius_bits(&self) -> u32 {
        self.radius_bits
    }
    fn color(&self) -> [u8; 4] {
        self.color
    }
}

/// Premultiplied ARGB32 pixels of one shadow, row-major, origin at the image's top-left.
#[derive(Debug, PartialEq, Eq)]
pub struct ShadowImage {
    pub width: u32,
    pub height: u32,
    pub argb: Vec<u32>,
    /// Server-side copy of `argb`, set once on first draw: (pixmap, accounted bytes). The owner
    /// frees it when this image leaves the cache, so a repeated run blits without re-uploading.
    pub server: Cell<Option<(c_ulong, usize)>>,
}

impl ShadowImage {
    pub fn new(width: u32, height: u32, argb: Vec<u32>) -> Self {
        Self {
            width,
            height,
            argb,
            server: Cell::new(None),
        }
    }

    fn bytes(&self) -> usize {
        self.argb.len() * std::mem::size_of::<u32>()
    }
}

struct Entry {
    image: Rc<ShadowImage>,
    last_used: u64,
}

pub struct TextShadowCache {
    entries: HashMap<ShadowKey, Entry>,
    /// Recency index: `last_used` tick -> key. Every entry has exactly one slot here, keyed by its
    /// current tick, so the least-recently-used entry is `first_key_value` and eviction is
    /// O(log n) with no scan and no key copy.
    order: BTreeMap<u64, ShadowKey>,
    bytes: usize,
    tick: u64,
    capacity: usize,
}

impl Default for TextShadowCache {
    fn default() -> Self {
        Self::new()
    }
}

impl TextShadowCache {
    pub fn new() -> Self {
        Self::with_capacity(TEXT_SHADOW_CACHE_BYTES)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            bytes: 0,
            tick: 0,
            capacity,
        }
    }

    /// Looks up `key` and marks it most recently used. The recency move takes the owned key out of
    /// `order` and re-files it under the new tick, so a hit costs two map operations and no copy.
    pub fn get(&mut self, key: &dyn ShadowKeyView) -> Option<Rc<ShadowImage>> {
        self.tick += 1;
        let tick = self.tick;
        let entry = self.entries.get_mut(key)?;
        let previous = std::mem::replace(&mut entry.last_used, tick);
        let image = Rc::clone(&entry.image);
        if let Some(owned) = self.order.remove(&previous) {
            self.order.insert(tick, owned);
        }
        Some(image)
    }

    pub fn contains(&self, key: &dyn ShadowKeyView) -> bool {
        self.entries.contains_key(key)
    }

    /// Stores `image` under `key` and returns it. Entries it displaces (a replaced key, or
    /// least-recently-used ones dropped for space) are pushed to `displaced` so the owner can
    /// free their server copies. An image larger than the whole capacity is returned without
    /// being retained.
    pub fn insert(
        &mut self,
        key: ShadowKey,
        image: ShadowImage,
        displaced: &mut Vec<Rc<ShadowImage>>,
    ) -> Rc<ShadowImage> {
        let image = Rc::new(image);
        let size = image.bytes();
        if key.family.len().saturating_add(key.text.len()) > MAX_KEY_BYTES {
            return image;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.bytes -= old.image.bytes();
            self.order.remove(&old.last_used);
            displaced.push(old.image);
        }
        if size > self.capacity {
            return image;
        }
        while self.bytes.saturating_add(size) > self.capacity
            || self.entries.len() >= MAX_CACHE_ENTRIES
        {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest) {
                self.bytes -= evicted.image.bytes();
                displaced.push(evicted.image);
            }
        }
        self.tick += 1;
        self.bytes += size;
        self.order.insert(self.tick, key.clone());
        self.entries.insert(
            key,
            Entry {
                image: Rc::clone(&image),
                last_used: self.tick,
            },
        );
        image
    }

    /// Removes every entry and returns the images, for teardown.
    pub fn take_all(&mut self) -> Vec<Rc<ShadowImage>> {
        self.bytes = 0;
        self.order.clear();
        self.entries.drain().map(|(_, entry)| entry.image).collect()
    }

    /// Summed image bytes currently retained.
    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(w: u32, h: u32, fill: u32) -> ShadowImage {
        ShadowImage::new(w, h, vec![fill; w as usize * h as usize])
    }

    fn key(text: &str) -> ShadowKey {
        ShadowKey::new("Sans", text, 13.0, 400, 2.0, [0, 0, 0, 0x80])
    }

    #[test]
    fn hit_returns_the_stored_pixels() {
        let mut cache = TextShadowCache::with_capacity(1 << 20);
        cache.insert(key("On"), image(4, 3, 0x8010_2030), &mut Vec::new());
        let hit = cache.get(&key("On")).expect("stored key hits");
        assert_eq!((hit.width, hit.height), (4, 3));
        assert_eq!(hit.argb, image(4, 3, 0x8010_2030).argb);
        assert!(cache.get(&key("Off")).is_none());
    }

    #[test]
    fn key_distinguishes_text_family_size_weight_radius_and_colour() {
        let base = key("On");
        let variants = [
            ShadowKey::new("Serif", "On", 13.0, 400, 2.0, [0, 0, 0, 0x80]),
            ShadowKey::new("Sans", "Off", 13.0, 400, 2.0, [0, 0, 0, 0x80]),
            ShadowKey::new("Sans", "On", 14.0, 400, 2.0, [0, 0, 0, 0x80]),
            ShadowKey::new("Sans", "On", 13.0, 700, 2.0, [0, 0, 0, 0x80]),
            ShadowKey::new("Sans", "On", 13.0, 400, 3.0, [0, 0, 0, 0x80]),
            ShadowKey::new("Sans", "On", 13.0, 400, 2.0, [255, 0, 0, 0x80]),
            ShadowKey::new("Sans", "On", 13.0, 400, 2.0, [0, 0, 0, 0x40]),
        ];
        for variant in &variants {
            assert_ne!(&base, variant);
        }
        let mut cache = TextShadowCache::with_capacity(1 << 20);
        cache.insert(base.clone(), image(1, 1, 1), &mut Vec::new());
        for variant in &variants {
            assert!(cache.get(variant).is_none(), "{variant:?} must miss");
        }
    }

    #[test]
    fn eviction_keeps_bytes_within_capacity_and_drops_least_recently_used() {
        // Each 4x4 image is 64 bytes; the budget holds exactly three.
        let mut cache = TextShadowCache::with_capacity(3 * 64);
        cache.insert(key("a"), image(4, 4, 1), &mut Vec::new());
        cache.insert(key("b"), image(4, 4, 2), &mut Vec::new());
        cache.insert(key("c"), image(4, 4, 3), &mut Vec::new());
        assert!(cache.get(&key("a")).is_some(), "touch a so b is oldest");
        cache.insert(key("d"), image(4, 4, 4), &mut Vec::new());
        assert!(cache.bytes() <= 3 * 64);
        assert_eq!(cache.len(), 3);
        assert!(cache.get(&key("b")).is_none(), "b was least recently used");
        assert!(cache.get(&key("a")).is_some());
        assert!(cache.get(&key("c")).is_some());
        assert!(cache.get(&key("d")).is_some());
    }

    #[test]
    fn oversized_image_is_returned_but_not_retained() {
        let mut cache = TextShadowCache::with_capacity(64);
        let mut displaced = Vec::new();
        let returned = cache.insert(key("big"), image(8, 8, 9), &mut displaced);
        assert!(displaced.is_empty());
        assert_eq!(returned.argb.len(), 64);
        assert!(cache.is_empty());
        assert_eq!(cache.bytes(), 0);
        // The caller is the only owner, so it must free the server copy it attaches.
        assert_eq!(std::rc::Rc::strong_count(&returned), 1);
    }

    #[test]
    fn replacing_a_key_does_not_double_count_bytes() {
        let mut cache = TextShadowCache::with_capacity(1 << 20);
        cache.insert(key("x"), image(4, 4, 1), &mut Vec::new());
        let mut displaced = Vec::new();
        cache.insert(key("x"), image(4, 4, 2), &mut displaced);
        assert_eq!(displaced.len(), 1, "the replaced image is handed back");
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.bytes(), 64);
    }

    #[test]
    fn eviction_follows_recency_across_many_touches_and_replacements() {
        // Budget holds 8 entries of 64 bytes. Insert 8, touch the even ones, replace one key,
        // then insert 4 more: the 4 untouched odd keys must be the ones evicted, in age order.
        let mut cache = TextShadowCache::with_capacity(8 * 64);
        for n in 0..8 {
            cache.insert(key(&format!("k{n}")), image(4, 4, n), &mut Vec::new());
        }
        for n in (0..8).step_by(2) {
            assert!(cache.get(&key(&format!("k{n}"))).is_some());
        }
        let mut displaced = Vec::new();
        cache.insert(key("k0"), image(4, 4, 99), &mut displaced);
        assert_eq!(displaced.len(), 1, "replaced k0 is handed back");
        for n in 0..4 {
            cache.insert(key(&format!("new{n}")), image(4, 4, 50), &mut Vec::new());
        }
        assert_eq!(cache.len(), 8);
        assert_eq!(
            cache.order.len(),
            cache.entries.len(),
            "recency index stays in step"
        );
        for n in (1..8).step_by(2) {
            let probe = key(&format!("k{n}"));
            assert!(
                cache.get(&probe).is_none(),
                "k{n} is older than the touched set"
            );
        }
        for n in (0..8).step_by(2) {
            assert!(
                cache.get(&key(&format!("k{n}"))).is_some(),
                "touched k{n} survives"
            );
        }
        assert_eq!(cache.bytes(), 8 * 64);
    }

    #[test]
    fn default_capacity_is_sixteen_mebibytes() {
        assert_eq!(TextShadowCache::new().capacity, 16 * 1024 * 1024);
    }
}
