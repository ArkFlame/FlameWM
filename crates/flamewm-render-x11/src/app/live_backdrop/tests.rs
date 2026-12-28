use super::*;

#[test]
fn target_rect_covers_the_overlap_at_the_scale() {
    let window = (100, 50, 400, 200);
    assert_eq!(
        target_rect(window, (0, 0, 1000, 1000), 4, (100, 50)),
        Some((0, 0, 100, 50))
    );
    assert_eq!(
        target_rect(window, (300, 100, 50, 50), 4, (100, 50)),
        Some((50, 12, 13, 13))
    );
    assert_eq!(target_rect(window, (600, 0, 10, 10), 4, (100, 50)), None);
    assert_eq!(
        target_rect(window, (90, 40, 20, 20), 1, (400, 200)),
        Some((0, 0, 10, 10))
    );
}

const ROOT: Window = 0x2cf;
const DAMAGE_BASE: c_int = 91;
const FRAMES_ATOM: Atom = 0x1234;
const DESKTOP_ATOM: Atom = 0x1235;
const LOCK_ATOM: Atom = 0x1236;

fn root_event(kind: c_int, window: Window) -> XEvent {
    // SAFETY: an all-zero XEvent is a valid value of every variant.
    let mut event: XEvent = unsafe { std::mem::zeroed() };
    let configure = XConfigureEvent {
        type_: kind,
        serial: 0,
        send_event: 0,
        display: std::ptr::null_mut(),
        event: ROOT,
        window,
        x: 0,
        y: 0,
        width: 10,
        height: 10,
        border_width: 0,
        above: 0,
        override_redirect: 0,
    };
    event.xconfigure = configure;
    event
}

fn context<'a>(
    cache: &'a LiveCache,
    frames: &'a [Window],
    behind: &'a [Behind],
    rect: FrameRect,
) -> ClassifyContext<'a> {
    ClassifyContext {
        root: ROOT,
        damage_event_base: DAMAGE_BASE,
        own_top: 0x500,
        frames,
        behind,
        rect,
        frames_atom: FRAMES_ATOM,
        desktop_atom: DESKTOP_ATOM,
        lock_atom: LOCK_ATOM,
        cache,
    }
}

fn classify_root(kind: c_int, window: Window) -> (bool, bool) {
    let cache = LiveCache::default();
    classify_event(
        &root_event(kind, window),
        &context(&cache, &[0x400], &[], (0, 0, 100, 100)),
    )
}

/// A root PropertyNotify with a chosen atom, the one event variant `XEvent` does not name.
fn property_event(window: Window, atom: Atom) -> XEvent {
    // SAFETY: an all-zero XEvent is a valid value of every variant.
    let mut event: XEvent = unsafe { std::mem::zeroed() };
    let property = XPropertyEventFields {
        type_: PROPERTY_NOTIFY,
        serial: 0,
        send_event: 0,
        display: std::ptr::null_mut(),
        window,
        atom,
        time: 0,
        state: 0,
    };
    // SAFETY: `XPropertyEventFields` shares XEvent's prefix and fits in its storage.
    unsafe { *(&mut event as *mut XEvent).cast::<XPropertyEventFields>() = property };
    event
}

#[test]
fn every_event_addressed_to_the_root_is_consumed() {
    for kind in 2..=35 {
        assert!(
            classify_root(kind, 0x777).0,
            "root event type {kind} must never reach the window's handlers"
        );
    }
    assert_eq!(classify_root(CLIENT_MESSAGE, 0x777), (true, false));
    assert_eq!(classify_root(PROPERTY_NOTIFY, 0x777), (true, false));
}

#[test]
fn frame_changes_behind_refresh_and_others_do_not() {
    assert_eq!(classify_root(MAP_NOTIFY, 0x400), (true, true));
    assert_eq!(classify_root(MAP_NOTIFY, 0x777), (true, false));
    assert_eq!(classify_root(UNMAP_NOTIFY, 0x400), (true, true));
    assert_eq!(classify_root(UNMAP_NOTIFY, 0x777), (true, false));
    assert_eq!(classify_root(CONFIGURE_NOTIFY, 0x400), (true, true));
    // Our own restack changes which frames sit below us: relevant, and the stack is invalidated.
    assert_eq!(classify_root(CONFIGURE_NOTIFY, 0x500), (true, true));
}

#[test]
fn damage_counts_and_events_of_other_windows_pass_through() {
    let cache = LiveCache::default();
    let damage = root_event(DAMAGE_BASE, 0x400);
    assert_eq!(
        classify_event(&damage, &context(&cache, &[], &[], (0, 0, 1, 1))),
        (true, true)
    );
    let mut own = root_event(CLIENT_MESSAGE, 0);
    own.xany.window = 0x500;
    assert_eq!(
        classify_event(&own, &context(&cache, &[], &[], (0, 0, 1, 1))),
        (false, false)
    );
}

#[test]
fn events_invalidate_only_the_cached_state_they_can_change() {
    let cache = LiveCache::default();
    let frames = [0x400];
    let behind: [Behind; 0] = [];
    let ctx = context(&cache, &frames, &behind, (0, 0, 100, 100));
    // An unrelated root property is still consumed, but invalidates nothing.
    assert_eq!(
        classify_event(&property_event(ROOT, 0x999), &ctx),
        (true, false)
    );
    assert!(!cache.invalidated());

    // The WM's redirected-frame list was written: re-read it at the refresh. Whether the pixels
    // are stale is decided there, by comparing the list (`settle_frames`).
    assert_eq!(
        classify_event(&property_event(ROOT, FRAMES_ATOM), &ctx),
        (true, true)
    );
    assert!(cache.frames_dirty.get());
    assert!(!cache.damaged.get());
    cache.clear_invalidation();
    assert!(!cache.invalidated());

    // A new published desktop frame keeps the property list but changes the pixels.
    assert_eq!(
        classify_event(&property_event(ROOT, DESKTOP_ATOM), &ctx),
        (true, true)
    );
    assert!(cache.damaged.get());
    assert!(!cache.frames_dirty.get());
    cache.clear_invalidation();

    // A frame configure invalidates its cached geometry and the root order: a restack is also
    // a ConfigureNotify.
    assert_eq!(
        classify_event(&root_event(CONFIGURE_NOTIFY, 0x400), &ctx),
        (true, true)
    );
    assert!(cache.dirty_windows.borrow().contains(&0x400));
    assert!(cache.stack_dirty.get());
    cache.clear_invalidation();

    // An unmap can also change the stacking order and the geometry of its window.
    assert_eq!(
        classify_event(&root_event(UNMAP_NOTIFY, 0x400), &ctx),
        (true, true)
    );
    assert!(cache.stack_dirty.get());
    assert!(cache.dirty_windows.borrow().contains(&0x400));
    cache.clear_invalidation();
    assert!(!cache.invalidated());
}

#[test]
fn unmapped_and_destroyed_windows_are_evicted_from_the_attribute_cache() {
    let mut cache = LiveCache::default();
    cache.attrs.insert(0x400, Some((0, 0, 10, 10)));
    cache.attrs.insert(0x401, Some((0, 0, 20, 20)));
    cache.dirty_windows.borrow_mut().insert(0x400);
    let frames = [0x400, 0x401];
    let behind: [Behind; 0] = [];
    {
        let ctx = context(&cache, &frames, &behind, (0, 0, 100, 100));
        assert_eq!(
            classify_event(&root_event(UNMAP_NOTIFY, 0x400), &ctx),
            (true, true)
        );
        // Gravity changes do not remove the window: its cached attributes stay.
        assert_eq!(
            classify_event(&root_event(GRAVITY_NOTIFY, 0x401), &ctx),
            (true, true)
        );
        assert_eq!(cache.attrs.len(), 2, "gravity kept both cached entries");
        assert_eq!(
            classify_event(&root_event(DESTROY_NOTIFY, 0x401), &ctx),
            (true, true)
        );
    }
    let mut gone = cache.take_gone();
    gone.sort_unstable();
    assert_eq!(gone, vec![0x400, 0x401]);
    assert!(
        cache.attrs.is_empty(),
        "the attributes of unmapped and destroyed windows must be evicted"
    );
    assert!(!cache.dirty_windows.borrow().contains(&0x400));
}

#[test]
fn only_explicit_cardinal_one_locks() {
    assert!(locked_from_property(XA_CARDINAL, 32, 1, Some(1)));
    assert!(!locked_from_property(XA_CARDINAL, 32, 1, Some(0)));
    assert!(!locked_from_property(XA_CARDINAL, 32, 1, Some(2)));
    assert!(!locked_from_property(XA_CARDINAL, 32, 1, None));
    assert!(!locked_from_property(XA_CARDINAL, 32, 0, Some(1)));
    assert!(!locked_from_property(XA_WINDOW, 32, 1, Some(1)));
    assert!(!locked_from_property(XA_CARDINAL, 8, 1, Some(1)));
}

#[test]
fn covered_pixels_are_composed_only_while_unlocked() {
    assert!(covers_allowed(false));
    assert!(!covers_allowed(true));
}

#[test]
fn lock_cache_is_bounded_by_its_ttl() {
    let cache = LiveCache::default();
    assert_eq!(cache.cached_lock(LOCK_STATE_TTL), None);
    cache.locked.set(Some((Instant::now(), true)));
    assert_eq!(cache.cached_lock(LOCK_STATE_TTL), Some(true));
    cache.locked.set(Some((
        Instant::now() - LOCK_STATE_TTL - LOCK_STATE_TTL,
        false,
    )));
    assert_eq!(cache.cached_lock(LOCK_STATE_TTL), None);
    cache.locked.set(Some((Instant::now(), true)));
    cache.invalidate_lock();
    assert_eq!(cache.cached_lock(LOCK_STATE_TTL), None);
}

#[test]
fn lock_property_event_forces_a_fresh_read_and_refresh() {
    let cache = LiveCache::default();
    cache.locked.set(Some((Instant::now(), false)));
    let event = property_event(ROOT, LOCK_ATOM);
    assert_eq!(
        classify_event(&event, &context(&cache, &[], &[], (0, 0, 1, 1))),
        (true, true)
    );
    assert_eq!(cache.cached_lock(LOCK_STATE_TTL), None);
    assert!(cache.invalidated());
}

#[test]
fn damage_relevant_skips_only_frames_known_to_miss_the_backdrop() {
    let backdrop = (100, 100, 200, 200);
    assert!(!damage_relevant(Some(Some((0, 0, 50, 50))), backdrop));
    assert!(damage_relevant(Some(Some((250, 150, 50, 50))), backdrop));
    assert!(damage_relevant(Some(Some((50, 50, 60, 60))), backdrop));
    assert!(damage_relevant(Some(None), backdrop));
    assert!(damage_relevant(None, backdrop));
}

#[test]
fn mapping_invalidates_a_previously_clean_stack() {
    let cache = LiveCache::default();
    cache.clear_invalidation();
    assert!(!cache.invalidated());
    cache.invalidate_stack();
    assert!(cache.invalidated());
    let clean = CleanKey {
        rect: (0, 0, 100, 80),
        size: (25, 20),
        blur_percent: 40,
    };
    assert!(!no_op_refresh(
        Some(clean),
        clean.rect,
        clean.size,
        clean.blur_percent,
        cache.invalidated()
    ));
}

#[test]
fn no_op_refresh_needs_same_geometry_and_no_invalidation() {
    let clean = CleanKey {
        rect: (0, 0, 100, 80),
        size: (25, 20),
        blur_percent: 40,
    };
    assert!(no_op_refresh(
        Some(clean),
        clean.rect,
        clean.size,
        clean.blur_percent,
        false
    ));
    assert!(!no_op_refresh(
        None,
        clean.rect,
        clean.size,
        clean.blur_percent,
        false
    ));
    assert!(!no_op_refresh(
        Some(clean),
        (1, 0, 100, 80),
        clean.size,
        clean.blur_percent,
        false
    ));
    assert!(!no_op_refresh(
        Some(clean),
        clean.rect,
        (25, 21),
        clean.blur_percent,
        false
    ));
    assert!(!no_op_refresh(
        Some(clean),
        clean.rect,
        clean.size,
        41,
        false
    ));
    assert!(
        !no_op_refresh(
            Some(clean),
            clean.rect,
            clean.size,
            clean.blur_percent,
            true
        ),
        "damage or a property change forces a real refresh"
    );
}

#[test]
fn forgotten_composition_is_sent_again() {
    // Regression: a surface whose backdrop was cleared on hide got `Unchanged` back for the
    // pixels cached before the clear, so the shown dock never reinstalled its backdrop.
    let pixels = vec![0x20_u8; 256];
    let base = (hash_pixels(&pixels), (8, 8), (0, 0, 100, 80), 40);
    let mut last = None;
    assert!(!is_unchanged(&mut last, base));
    assert!(is_unchanged(&mut last, base), "same pixels are skipped");
    forget_key(&mut last);
    assert!(
        !is_unchanged(&mut last, base),
        "after a forget the same pixels are composed and sent again"
    );
}

#[test]
fn overlap_excludes_touching_edges() {
    assert!(overlaps((0, 0, 10, 10), (9, 9, 5, 5)));
    assert!(!overlaps((0, 0, 10, 10), (10, 0, 5, 5)));
    assert!(!overlaps((0, 0, 10, 10), (0, 10, 5, 5)));
}

#[test]
fn unchanged_composition_is_skipped_only_when_every_input_matches() {
    let pixels = vec![0x20_u8; 256];
    let key = |bytes: &[u8], size: (u32, u32), rect, blur| (hash_pixels(bytes), size, rect, blur);
    let mut last = None;
    let base = key(&pixels, (8, 8), (0, 0, 100, 80), 40);
    assert!(
        !is_unchanged(&mut last, base),
        "first composition is never skipped"
    );
    assert!(is_unchanged(&mut last, base), "zero damage is a no-op");
    let mut moved = pixels.clone();
    moved[0] ^= 0x01;
    assert!(!is_unchanged(
        &mut last,
        key(&moved, (8, 8), (0, 0, 100, 80), 40)
    ));
    assert!(!is_unchanged(
        &mut last,
        key(&moved, (8, 8), (1, 0, 100, 80), 40)
    ));
    assert!(!is_unchanged(
        &mut last,
        key(&moved, (8, 8), (1, 0, 100, 80), 41)
    ));
    assert!(!is_unchanged(
        &mut last,
        key(&moved, (8, 9), (1, 0, 100, 80), 41)
    ));
}

#[test]
fn hash_changes_with_any_sampled_byte_and_not_otherwise() {
    let base = vec![0x20_u8; 256];
    let mut changed = base.clone();
    changed[255] ^= 1;
    assert_eq!(hash_pixels(&base), hash_pixels(&base.clone()));
    assert_ne!(hash_pixels(&base), hash_pixels(&changed));
}

#[test]
fn hash_covers_every_byte_including_the_word_tail() {
    // 8-byte folding: lengths that are not multiples of 8 must still hash their tail bytes,
    // and a byte inside a full word must change the hash.
    for len in [0_usize, 1, 7, 8, 9, 13, 16, 31] {
        let base = (0..len).map(|i| i as u8).collect::<Vec<u8>>();
        assert_eq!(hash_pixels(&base), hash_pixels(&base.clone()), "len {len}");
        for at in 0..len {
            let mut changed = base.clone();
            changed[at] ^= 0x80;
            assert_ne!(
                hash_pixels(&base),
                hash_pixels(&changed),
                "len {len} byte {at}"
            );
        }
    }
    assert_ne!(hash_pixels(&[0; 8]), hash_pixels(&[0; 9]));
}

/// The frames slice `compose` borrows after a frame change: only the invalidated list is
/// replaced, and the unchanged stacking slice keeps its identity (no per-refresh Vec clone).
#[test]
fn compose_after_frame_change_reuses_the_stacking_slice() {
    let mut cache = LiveCache::default();
    let frames = store_frames(&mut cache, vec![0x10, 0x11]);
    let stack = store_stack(&mut cache, vec![0x10, 0x11, 0x12]);
    assert!(Rc::ptr_eq(&frames, &cached_frames(&cache).unwrap()));
    cache.invalidate_frames();
    assert!(
        cached_frames(&cache).is_none(),
        "frame change forces a property read"
    );
    let next = store_frames(&mut cache, vec![0x10, 0x11, 0x13]);
    assert_eq!(&*next, &[0x10, 0x11, 0x13]);
    assert!(!Rc::ptr_eq(&frames, &next));
    assert!(
        Rc::ptr_eq(&stack, &cached_stack(&cache).unwrap()),
        "the unchanged stack must not be copied"
    );
}

/// The stack slice `frames_behind` borrows after a root restack: the frame list is preserved.
#[test]
fn compose_after_stack_change_reuses_the_frame_slice() {
    let mut cache = LiveCache::default();
    let frames = store_frames(&mut cache, vec![0x20, 0x21]);
    let stack = store_stack(&mut cache, vec![0x20, 0x21, 0x22]);
    cache.invalidate_stack();
    assert!(
        cached_stack(&cache).is_none(),
        "stack change forces QueryTree"
    );
    let next = store_stack(&mut cache, vec![0x22, 0x20, 0x21]);
    assert_eq!(&*next, &[0x22, 0x20, 0x21]);
    assert!(!Rc::ptr_eq(&stack, &next));
    assert!(
        Rc::ptr_eq(&frames, &cached_frames(&cache).unwrap()),
        "the unchanged frame list must not be copied"
    );
}

/// A property refresh stores the new slice once; each refresh then only clones the refcount.
#[test]
fn compose_after_property_refresh_keeps_the_same_frame_slice() {
    let mut cache = LiveCache::default();
    let frames = store_frames(&mut cache, vec![0x30, 0x31]);
    let borrowed = cached_frames(&cache).unwrap();
    assert!(Rc::ptr_eq(&frames, &borrowed));
    assert_eq!(
        Rc::strong_count(&frames),
        3,
        "cache and two borrowers, no Vec copy"
    );
    assert!(!cache.frames_dirty.get());
}

const WATCH_BITS: c_long = (1 << 19) | (1 << 17) | (1 << 22);
const SCENE_BITS: c_long = (1 << 19) | (1 << 22);

#[test]
fn root_mask_is_the_union_of_live_claims() {
    let mut claims = RootClaims::default();
    claims.set(ROOT_WATCH_CLAIM, WATCH_BITS);
    claims.set(1, SCENE_BITS);
    assert_eq!(claims.take_change(), Some(WATCH_BITS | SCENE_BITS));
    assert_eq!(
        claims.take_change(),
        None,
        "an unchanged union selects nothing"
    );
    claims.set(2, SCENE_BITS);
    assert_eq!(
        claims.take_change(),
        None,
        "a second scene adds no new bits"
    );
}

#[test]
fn releasing_one_scene_keeps_the_root_watch_and_other_scenes() {
    // Regression: a scene's release selected root mask 0, silencing the surface controller's
    // root watch and every other scene's events.
    let mut claims = RootClaims::default();
    claims.set(ROOT_WATCH_CLAIM, WATCH_BITS);
    claims.set(1, SCENE_BITS);
    claims.set(2, SCENE_BITS);
    claims.take_change();
    claims.remove(1);
    assert_eq!(
        claims.take_change(),
        None,
        "scene 2 still holds the same bits"
    );
    claims.remove(2);
    // SCENE_BITS is a subset of WATCH_BITS, so the union never left WATCH_BITS: nothing to re-select.
    assert_eq!(
        claims.take_change(),
        None,
        "the watch's bits cover the scenes, so the mask stays"
    );
    assert_eq!(
        claims.applied,
        Some(WATCH_BITS),
        "the watch keeps its bits once the scene bits go"
    );
    assert_eq!(claims.claims, vec![(ROOT_WATCH_CLAIM, WATCH_BITS)]);
    claims.remove(ROOT_WATCH_CLAIM);
    assert_eq!(
        claims.take_change(),
        Some(0),
        "the last release clears the mask"
    );
}

#[test]
fn setting_a_claim_replaces_its_bits() {
    let mut claims = RootClaims::default();
    claims.set(1, WATCH_BITS);
    claims.take_change();
    claims.set(1, SCENE_BITS);
    assert_eq!(claims.take_change(), Some(SCENE_BITS));
    assert_eq!(claims.claims.len(), 1);
}

#[test]
fn unrelated_root_children_do_not_invalidate_the_composition() {
    let cache = LiveCache::default();
    cache.clear_invalidation();
    let frames = [0x400];
    let ctx = context(&cache, &frames, &[], (0, 0, 100, 100));
    assert_eq!(
        classify_event(&root_event(MAP_NOTIFY, 0x777), &ctx),
        (true, false)
    );
    assert!(
        !cache.invalidated(),
        "an unlisted map keeps the root order cached"
    );
    assert_eq!(
        classify_event(&root_event(MAP_NOTIFY, 0x400), &ctx),
        (true, true)
    );
    assert!(cache.stack_dirty.get());
    cache.clear_invalidation();
    assert_eq!(
        classify_event(&root_event(MAP_NOTIFY, 0x500), &ctx),
        (true, true),
        "our own top-level is always ordered against the frames"
    );
    assert!(cache.stack_dirty.get());
}

#[test]
fn identical_frame_list_changes_nothing() {
    let mut cache = LiveCache::default();
    let first = settle_frames(&mut cache, vec![0x10, 0x11]);
    cache.clear_invalidation();
    cache.invalidate_frames();
    let again = settle_frames(&mut cache, vec![0x10, 0x11]);
    assert!(Rc::ptr_eq(&first, &again), "an equal list keeps its slice");
    assert!(
        !cache.invalidated(),
        "a rewritten but equal list stales nothing"
    );
}

#[test]
fn changed_frame_list_stales_pixels_and_root_order_and_requeries_new_windows() {
    let mut cache = LiveCache::default();
    settle_frames(&mut cache, vec![0x10, 0x11]);
    cache.attrs.insert(0x10, Some((0, 0, 10, 10)));
    cache.clear_invalidation();
    cache.invalidate_frames();
    let next = settle_frames(&mut cache, vec![0x10, 0x12]);
    assert_eq!(&*next, &[0x10, 0x12]);
    assert!(cache.damaged.get());
    assert!(cache.stack_dirty.get());
    assert!(
        cache.dirty_windows.borrow().contains(&0x12),
        "a newly listed window is re-queried"
    );
    assert!(
        !cache.dirty_windows.borrow().contains(&0x10),
        "a window that stayed listed keeps its cached attributes"
    );
}
