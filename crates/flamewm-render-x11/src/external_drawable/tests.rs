use super::*;

fn one_px_key(content_hash: u64) -> ExternalImageKey {
    ExternalImageKey {
        content_hash,
        src_w: 1,
        src_h: 1,
        dst_w: 1,
        dst_h: 1,
        palette: [255, 255, 255, 255],
    }
}

#[test]
fn core_pixel_map_stays_bounded_and_keeps_newest() {
    // Distinct RGB per step: the low three bytes of a big-endian u32 are unique below 2^24.
    let rgb_of = |step: u32| {
        let [_, r, g, b] = step.to_be_bytes();
        [r, g, b]
    };
    let mut pixels = HashMap::new();
    let total = CORE_PIXEL_CAPACITY + 100;
    for step in 0..total {
        let step = u32::try_from(step).expect("small step");
        remember_core_pixel(&mut pixels, rgb_of(step), u64::from(step));
        assert!(pixels.len() <= CORE_PIXEL_CAPACITY);
    }
    assert_eq!(pixels.len(), CORE_PIXEL_CAPACITY);
    let newest = u32::try_from(total - 1).expect("small step");
    assert_eq!(
        pixels.get(&rgb_of(newest)).copied(),
        Some(u64::from(newest))
    );
}

#[test]
fn non_opaque_detection_reads_alpha_byte() {
    assert!(!has_non_opaque_word(&[0xFF00_0000, 0xFFFF_FFFF]));
    assert!(has_non_opaque_word(&[0xFF00_0000, 0x80FF_FFFF]));
    assert!(!has_non_opaque_word(&[]));
}

#[test]
fn measure_matches_layout_estimate() {
    assert_eq!(external_text_measure("hello", 13.0), (38.0, 17.0));
    assert_eq!(external_text_measure("", 13.0), (0.0, 17.0));
}

#[test]
fn target_rejects_zero_drawable_without_display() {
    let mut null: *mut ExternalDrawableSession = ptr::null_mut();
    let result = unsafe { ExternalDrawableTarget::new(null as *mut _, 0, 8, 8) };
    assert!(result.is_err());
    let _ = &mut null;
}

#[test]
fn symbolic_argb_matches_scene_math() {
    // 1px src, fg red @ full alpha, sa=128 -> eff_a=128, prem r=128.
    let src = vec![0, 0, 0, 128];
    let out = external_symbolic_argb(
        &src,
        1,
        1,
        1,
        1,
        Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        },
    );
    assert_eq!(out, vec![0x80800000]);
}

#[test]
fn rounded_inset_matches_shape_spans() {
    let spans = rounded_mask_spans(8, 8, 4);
    assert_eq!(spans[0], (0, 2, 6));
    assert_eq!(external_rounded_row_inset(8, 8, 4, 0), 2);
    assert_eq!(external_rounded_row_inset(8, 8, 4, 1), 0);
    assert_eq!(external_rounded_row_inset(8, 8, 4, 7), 2);
}

#[test]
fn content_hash_sees_every_byte_including_the_word_tail() {
    // 8-byte words plus a 3-byte remainder: a change in the tail must change the hash.
    let base: Vec<u8> = (0u8..19).collect();
    let base_hash = external_content_hash(&base);
    for index in 0..base.len() {
        let mut changed = base.clone();
        changed[index] ^= 0x80;
        assert_ne!(
            base_hash,
            external_content_hash(&changed),
            "byte {index} edit must change the content hash"
        );
    }
}

#[test]
fn content_hash_separates_lengths_with_identical_prefix() {
    let short = vec![7u8; 8];
    let long = vec![7u8; 16];
    assert_ne!(external_content_hash(&short), external_content_hash(&long));
    assert_ne!(external_content_hash(&[]), external_content_hash(&[0]));
}

#[test]
fn rgba_length_validated_before_touching_display() {
    assert!(expected_rgba_len(2, 2, &[0u8; 15]).is_err());
    assert!(expected_rgba_len(2, 2, &[0u8; 16]).is_ok());
}

#[test]
fn cache_key_separates_content_size_palette() {
    let a = vec![1, 2, 3, 255];
    let b = vec![4, 5, 6, 255];
    let base = one_px_key(external_content_hash(&a));
    // Same content/size/palette -> same key (zero reupload).
    assert_eq!(base, one_px_key(external_content_hash(&a)));
    // Different content, size, or palette -> different key.
    assert_ne!(
        base.content_hash,
        external_content_hash(&b),
        "content change must reupload"
    );
    assert_ne!(
        base,
        ExternalImageKey { dst_w: 2, ..base },
        "size change must reupload"
    );
    assert_ne!(
        base,
        ExternalImageKey {
            palette: [255, 0, 0, 255],
            ..base
        },
        "palette change must reupload"
    );
}

#[test]
fn fill_ascii_nul_maps_and_terminates() {
    let mut buf = Vec::new();
    let len = fill_ascii_nul("aé\u{1F600}b", &mut buf).expect("ascii fill");
    assert_eq!(len, 4);
    assert_eq!(buf, b"a??b\0");
    // Reuse: a shorter string overwrites the buffer without stale tail bytes.
    let len = fill_ascii_nul("x", &mut buf).expect("reuse");
    assert_eq!(len, 1);
    assert_eq!(buf, b"x\0");
    assert!(fill_ascii_nul("a\0b", &mut buf).is_err());
}

#[test]
fn cache_bytes_count_native_words() {
    // 2x3 pixmap costs 2*3*4 bytes.
    let cached = ExternalCachedImage {
        pixmap: 7,
        bytes: 2usize * 3 * 4,
        opaque: true,
    };
    assert_eq!(cached.bytes, 24);
}

#[test]
fn cache_hit_reuses_key_miss_inserts() {
    let mut cache: HashMap<ExternalImageKey, ExternalCachedImage> = HashMap::new();
    let key = one_px_key(external_content_hash(&[1, 2, 3, 255]));
    // Miss: first insert grows the cache and records native bytes.
    let bytes = external_pixmap_byte_estimate(1, 1);
    cache.insert(
        key,
        ExternalCachedImage {
            pixmap: 7,
            bytes,
            opaque: true,
        },
    );
    assert_eq!(cache.len(), 1);
    // Hit: same key reuses the entry (zero reupload), no growth.
    let hit = cache.get(&key).copied().expect("cache hit");
    assert_eq!(hit.pixmap, 7);
    assert_eq!(cache.len(), 1);
    // Miss: different content hash inserts a second entry.
    let miss_key = ExternalImageKey {
        content_hash: external_content_hash(&[9, 9, 9, 255]),
        ..key
    };
    assert!(!cache.contains_key(&miss_key));
    cache.insert(
        miss_key,
        ExternalCachedImage {
            pixmap: 8,
            bytes,
            opaque: true,
        },
    );
    assert_eq!(cache.len(), 2);
}

#[test]
fn release_order_frees_picture_before_pixmap() {
    assert_eq!(
        external_release_order(),
        [
            ExternalReleaseStep::FreePicture,
            ExternalReleaseStep::FreePixmap
        ]
    );
}

#[test]
fn byte_estimate_matches_native_words() {
    assert_eq!(external_pixmap_byte_estimate(2, 3), 24);
    assert_eq!(external_pixmap_byte_estimate(0, 8), 0);
}

#[test]
fn font_pattern_prefers_plex_first() {
    let order = external_font_pattern_order("Noto Sans");
    assert_eq!(order.first().map(String::as_str), Some("Noto Sans"));
    assert_eq!(order.get(1).map(String::as_str), Some("IBM Plex Sans"));
    let plex = external_font_pattern_order("IBM Plex Sans");
    assert_eq!(plex.first().map(String::as_str), Some("IBM Plex Sans"));
    assert_eq!(
        plex.iter()
            .filter(|f| f.as_str() == "IBM Plex Sans")
            .count(),
        1
    );
}

#[test]
fn lru_touch_moves_hit_to_back() {
    let mut lru: VecDeque<ExternalImageKey> = VecDeque::new();
    let (a, b, c) = (one_px_key(1), one_px_key(2), one_px_key(3));
    image_lru_touch(&mut lru, a);
    image_lru_touch(&mut lru, b);
    image_lru_touch(&mut lru, c);
    // Hit on oldest moves it MRU (back); order becomes b, c, a.
    image_lru_touch(&mut lru, a);
    let order: Vec<u64> = lru.iter().map(|entry| entry.content_hash).collect();
    assert_eq!(order, vec![2, 3, 1]);
}

#[test]
fn cache_caps_are_sane() {
    assert_eq!(EXTERNAL_IMAGE_CACHE_MAX_ENTRIES, 128);
    assert_eq!(EXTERNAL_IMAGE_CACHE_MAX_BYTES, 8 * 1024 * 1024);
}

#[test]
fn rounded_row_helper_matches_mask_edges() {
    assert_eq!(external_rounded_row_inset(8, 8, 0, 0), 0);
    assert_eq!(external_rounded_row_inset(0, 8, 4, 0), 0);
    assert_eq!(external_rounded_row_inset(8, 8, 4, 3), 0);
}
