    use std::os::fd::OwnedFd;
    use std::sync::Arc;
    use std::time::Duration;

    use smithay::backend::allocator::Modifier;
    use smithay::backend::allocator::dmabuf::{Dmabuf, DmabufFlags};
    use smithay::utils::Transform;

    use super::{
        BufferKey, DmabufFeedback, FeedbackState, HoldEdge, ImportCache, MAX_HOLD_OUTPUTS,
        MAX_PENDING_SCANOUTS, PendingScanouts, ScanoutHold, ScanoutOutput, clear_feedback_snapshot,
        current_feedback_snapshot, default_feedback, filter_formats, invalidate_cache,
        lock_import_state, scanout_feedback, store_feedback_snapshot,
    };
    use smithay::backend::allocator::{Format, Fourcc};

    use super::{
        default_feedback_with_render_node, intersect_formats, is_cross_device, offload_feedback,
        scanout_tranche_formats,
    };

    fn format(code: Fourcc, modifier: Modifier) -> Format {
        Format { code, modifier }
    }

    fn fd(path: &str) -> OwnedFd {
        std::fs::File::open(path).unwrap().into()
    }

    fn dmabuf(fd: OwnedFd, code: Fourcc, modifier: Modifier) -> Dmabuf {
        let mut builder = Dmabuf::builder((16, 16), code, modifier, DmabufFlags::empty());
        assert!(builder.add_plane(fd, 0, 0, 64));
        builder.build().unwrap()
    }

    fn output(id: u64, transform: Transform, width: u32, height: u32) -> ScanoutOutput {
        ScanoutOutput {
            id,
            transform,
            width,
            height,
        }
    }

    fn preferred_feedback() -> DmabufFeedback {
        scanout_feedback(
            0x0100_0080,
            vec![format(Fourcc::Argb8888, Modifier::Linear)],
            0x0100_0100,
            vec![format(Fourcc::Argb8888, Modifier::Linear)],
        )
        .unwrap()
    }

    // Restores the process-wide snapshot even if a test panics, so handlers cannot observe a
    // stale feedback from this module's tests.
    struct FeedbackSnapshotGuard(Option<Arc<DmabufFeedback>>);

    impl FeedbackSnapshotGuard {
        fn new() -> Self {
            let prior = current_feedback_snapshot();
            clear_feedback_snapshot();
            Self(prior)
        }
    }

    impl Drop for FeedbackSnapshotGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(feedback) => store_feedback_snapshot(feedback.as_ref().clone()),
                None => clear_feedback_snapshot(),
            }
        }
    }

    #[test]
    fn keeps_only_composited_rgb_codes_in_order() {
        let kept = filter_formats([
            format(Fourcc::Xrgb8888, Modifier::Linear),
            format(Fourcc::Nv12, Modifier::Linear),
            format(Fourcc::Argb8888, Modifier::Invalid),
            format(Fourcc::Yuyv, Modifier::Linear),
            format(Fourcc::Xbgr2101010, Modifier::Linear),
        ]);
        assert_eq!(
            kept,
            vec![
                format(Fourcc::Xrgb8888, Modifier::Linear),
                format(Fourcc::Argb8888, Modifier::Invalid),
                format(Fourcc::Xbgr2101010, Modifier::Linear),
            ]
        );
    }

    #[test]
    fn filter_of_only_unsupported_codes_is_empty() {
        assert_eq!(
            filter_formats([format(Fourcc::Nv12, Modifier::Linear)]).len(),
            0
        );
    }

    #[test]
    fn default_feedback_builds_without_a_gpu() {
        let formats = filter_formats([
            format(Fourcc::Argb8888, Modifier::Linear),
            format(Fourcc::Xrgb8888, Modifier::Linear),
        ]);
        assert!(default_feedback(0x0100_0080, formats).is_ok());
    }

    #[test]
    fn scanout_feedback_builds_with_a_preference_tranche() {
        let render = filter_formats([
            format(Fourcc::Argb8888, Modifier::Linear),
            format(Fourcc::Xrgb8888, Modifier::Linear),
        ]);
        let scanout = filter_formats([format(Fourcc::Argb8888, Modifier::Linear)]);
        let default = default_feedback(0x0100_0080, render.clone()).unwrap();
        let preferred = scanout_feedback(0x0100_0080, render, 0x0100_0100, scanout).unwrap();
        assert_ne!(default, preferred);
    }

    #[test]
    fn identical_buffers_share_one_cache_key() {
        let a = dmabuf(fd("/dev/null"), Fourcc::Argb8888, Modifier::Linear);
        let b = dmabuf(fd("/dev/null"), Fourcc::Argb8888, Modifier::Linear);
        assert_eq!(
            BufferKey::new(&a, 0x0100_0080, 0).unwrap(),
            BufferKey::new(&b, 0x0100_0080, 0).unwrap()
        );
    }

    #[test]
    fn cross_gpu_copy_format_separates_cached_textures() {
        let buffer = dmabuf(fd("/dev/null"), Fourcc::Argb8888, Modifier::Linear);
        let base = BufferKey::new(&buffer, 0x0100_0080, 0).unwrap();
        assert_eq!(base.copy, None, "a plain key carries no copy format");
        let mut argb = base.clone();
        argb.copy = Some(Fourcc::Argb8888);
        let mut xrgb = base.clone();
        xrgb.copy = Some(Fourcc::Xrgb8888);
        assert_ne!(base, argb, "a copied texture never answers a plain lookup");
        assert_ne!(argb, xrgb, "one copy format never reuses another's texture");
    }

    #[test]
    fn key_separates_file_layout_format_modifier_device_and_generation() {
        let buffer = dmabuf(fd("/dev/null"), Fourcc::Argb8888, Modifier::Linear);
        let base = BufferKey::new(&buffer, 0x0100_0080, 0).unwrap();
        let other_file = dmabuf(fd("/dev/zero"), Fourcc::Argb8888, Modifier::Linear);
        assert_ne!(base, BufferKey::new(&other_file, 0x0100_0080, 0).unwrap());

        let other_format = dmabuf(fd("/dev/null"), Fourcc::Xrgb8888, Modifier::Linear);
        assert_ne!(base, BufferKey::new(&other_format, 0x0100_0080, 0).unwrap());

        let other_modifier = dmabuf(fd("/dev/null"), Fourcc::Argb8888, Modifier::from(1234));
        assert_ne!(
            base,
            BufferKey::new(&other_modifier, 0x0100_0080, 0).unwrap()
        );

        assert_ne!(base, BufferKey::new(&buffer, 0x0100_0100, 0).unwrap());

        let mut other_layout = base.clone();
        other_layout.planes[0].offset = 4;
        assert_ne!(base, other_layout);

        invalidate_cache();
        let generation = lock_import_state().epoch;
        assert_ne!(
            base.generation,
            BufferKey::new(&buffer, 0x0100_0080, generation)
                .unwrap()
                .generation
        );
    }

    #[test]
    fn cache_reuses_live_buffer_and_evicts_on_destroy() {
        let buffer = dmabuf(fd("/dev/null"), Fourcc::Argb8888, Modifier::Linear);
        let key = BufferKey::new(&buffer, 0x0100_0080, 0).unwrap();
        let mut cache = ImportCache::new(4);
        cache.insert(key.clone(), 11, buffer.weak());
        assert_eq!(cache.get(&key), Some(11));
        drop(buffer);
        assert_eq!(cache.get(&key), None);
        cache.prune();
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn feedback_snapshot_is_absent_then_replaced_on_refresh() {
        let _guard = FeedbackSnapshotGuard::new();
        assert!(current_feedback_snapshot().is_none());

        let render = filter_formats([
            format(Fourcc::Argb8888, Modifier::Linear),
            format(Fourcc::Xrgb8888, Modifier::Linear),
        ]);
        let initial = default_feedback(0x0100_0080, render.clone()).unwrap();
        store_feedback_snapshot(initial.clone());
        assert_eq!(current_feedback_snapshot().as_deref(), Some(&initial));

        let refreshed = scanout_feedback(
            0x0100_0080,
            render,
            0x0100_0100,
            filter_formats([format(Fourcc::Argb8888, Modifier::Linear)]),
        )
        .unwrap();
        assert_ne!(initial, refreshed);
        store_feedback_snapshot(refreshed.clone());
        let snapshot = current_feedback_snapshot().unwrap();
        assert_eq!(&*snapshot, &refreshed);
        assert_ne!(&*snapshot, &initial);
    }

    #[test]
    fn cache_is_bounded_and_evicts_least_recently_used() {
        let buffer = dmabuf(fd("/dev/null"), Fourcc::Argb8888, Modifier::Linear);
        let mut cache = ImportCache::new(2);
        let mut keys = Vec::new();
        for texture in 0..3 {
            let mut key = BufferKey::new(&buffer, 0x0100_0080, 0).unwrap();
            key.planes[0].offset = texture;
            cache.insert(key.clone(), texture, buffer.weak());
            keys.push(key);
        }
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(&keys[0]), None);
        assert_eq!(cache.get(&keys[1]), Some(1));
        assert_eq!(cache.get(&keys[2]), Some(2));
        cache.clear();
        assert_eq!(cache.len(), 0);
    }

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    /// Feeds one sample per 16 ms frame from `from_ms` through `to_ms`, inclusive. The first sample
    /// of a run is the run start, so a run of N ms needs samples spanning more than N ms.
    fn run(
        state: &mut FeedbackState,
        output: ScanoutOutput,
        scanout: bool,
        from_ms: u64,
        to_ms: u64,
    ) {
        for at in (from_ms..=to_ms).step_by(16) {
            if scanout {
                state.note_scanout(output, ms(at));
            } else {
                state.note_composited(output, ms(at));
            }
        }
    }

    #[test]
    fn engage_requires_five_hundred_ms_of_sustained_scanout() {
        let mut hold = ScanoutHold::default();
        assert_eq!(hold.sample(ms(0), true), HoldEdge::Unchanged);
        assert_eq!(hold.sample(ms(499), true), HoldEdge::Unchanged);
        assert!(!hold.active);
        assert_eq!(hold.sample(ms(500), true), HoldEdge::Engaged);
        assert!(hold.active);
    }

    #[test]
    fn drop_requires_one_second_of_sustained_composition() {
        let mut hold = ScanoutHold {
            active: true,
            ..ScanoutHold::default()
        };
        assert_eq!(hold.sample(ms(1000), false), HoldEdge::Unchanged);
        assert_eq!(hold.sample(ms(1999), false), HoldEdge::Unchanged);
        assert!(hold.active);
        assert_eq!(hold.sample(ms(2000), false), HoldEdge::Dropped);
        assert!(!hold.active);
    }

    #[test]
    fn short_composition_burst_never_drops_an_announced_hint() {
        let mut hold = ScanoutHold {
            active: true,
            ..ScanoutHold::default()
        };
        assert_eq!(hold.sample(ms(0), false), HoldEdge::Unchanged);
        assert_eq!(hold.sample(ms(900), false), HoldEdge::Unchanged);
        // Scanout returns and restarts the opposing run from zero.
        assert_eq!(hold.sample(ms(950), true), HoldEdge::Unchanged);
        assert_eq!(hold.sample(ms(1000), false), HoldEdge::Unchanged);
        assert_eq!(hold.sample(ms(1900), false), HoldEdge::Unchanged);
        assert!(hold.active);
    }

    #[test]
    fn interrupted_scanout_does_not_engage_early() {
        let mut hold = ScanoutHold::default();
        assert_eq!(hold.sample(ms(0), true), HoldEdge::Unchanged);
        assert_eq!(hold.sample(ms(400), false), HoldEdge::Unchanged);
        // The composited sample restarted the engage run at 450, so 500 ms is not yet reached.
        assert_eq!(hold.sample(ms(450), true), HoldEdge::Unchanged);
        assert_eq!(hold.sample(ms(900), true), HoldEdge::Unchanged);
        assert!(!hold.active);
        assert_eq!(hold.sample(ms(950), true), HoldEdge::Engaged);
    }

    #[test]
    fn scanout_hint_engages_after_hold_and_drops_after_sustained_composition() {
        let mut state = FeedbackState::new();
        state.set_default(
            default_feedback(
                0x0100_0080,
                vec![format(Fourcc::Argb8888, Modifier::Linear)],
            )
            .unwrap(),
        );
        let out = output(7, Transform::_90, 1920, 1080);
        run(&mut state, out, true, 0, 512);
        let scanout = Arc::new(preferred_feedback());
        assert!(state.install(out, scanout.clone()));
        assert_eq!(state.snapshot.as_ref(), Some(&scanout));
        assert_eq!(state.preferred_transform(), Transform::_90);

        // Composition starts at 528; 992 ms of it is not enough to withdraw the hint.
        run(&mut state, out, false, 528, 1520);
        assert_eq!(state.hint_output, Some(out));
        run(&mut state, out, false, 1536, 1536);
        assert_eq!(state.snapshot, state.default_snapshot);
        assert_eq!(state.preferred_transform(), Transform::Normal);
    }

    #[test]
    fn short_overlay_keeps_the_scanout_hint() {
        let mut state = FeedbackState::new();
        state.set_default(
            default_feedback(
                0x0100_0080,
                vec![format(Fourcc::Argb8888, Modifier::Linear)],
            )
            .unwrap(),
        );
        let out = output(7, Transform::_90, 1920, 1080);
        state.cache_scanout(out, Arc::new(preferred_feedback()));
        run(&mut state, out, true, 0, 512);
        assert_eq!(state.hint_output, Some(out));
        // An overlay composes for 864 ms, then scanout resumes before the drop hold is reached.
        run(&mut state, out, false, 528, 1392);
        run(&mut state, out, true, 1408, 1424);
        assert_eq!(state.hint_output, Some(out));
        assert_eq!(state.preferred_transform(), Transform::_90);
    }

    #[test]
    fn geometry_or_transform_change_invalidates_stale_hint() {
        let mut state = FeedbackState::new();
        state.set_default(
            default_feedback(
                0x0100_0080,
                vec![format(Fourcc::Argb8888, Modifier::Linear)],
            )
            .unwrap(),
        );
        let old = output(7, Transform::_90, 1920, 1080);
        run(&mut state, old, true, 0, 512);
        assert!(state.install(old, Arc::new(preferred_feedback())));
        assert_eq!(state.preferred_transform(), Transform::_90);

        let changed = output(7, Transform::_270, 1920, 1080);
        state.note_scanout(changed, ms(528));
        assert_eq!(state.primary_output, Some(changed));
        assert!(state.hint_output.is_none());
        assert!(!state.hold_active(changed));
        assert_eq!(state.preferred_transform(), Transform::Normal);

        run(&mut state, changed, true, 544, 1056);
        assert!(state.install(changed, Arc::new(preferred_feedback())));
        assert_eq!(state.preferred_transform(), Transform::_270);

        let resized = output(7, Transform::_270, 1280, 720);
        state.note_scanout(resized, ms(1072));
        assert_eq!(state.primary_output, Some(resized));
        assert!(state.hint_output.is_none());
        assert!(!state.hold_active(resized));
        assert_eq!(state.preferred_transform(), Transform::Normal);
    }

    #[test]
    fn composited_frame_on_changed_identity_drops_stale_hint_immediately() {
        let mut state = FeedbackState::new();
        state.set_default(
            default_feedback(
                0x0100_0080,
                vec![format(Fourcc::Argb8888, Modifier::Linear)],
            )
            .unwrap(),
        );
        let old = output(7, Transform::_90, 1920, 1080);
        run(&mut state, old, true, 0, 512);
        assert!(state.install(old, Arc::new(preferred_feedback())));
        assert_eq!(state.preferred_transform(), Transform::_90);

        // The output was reconfigured and only composited frames arrive: no drop hold may apply.
        let changed = output(7, Transform::_270, 1920, 1080);
        state.note_composited(changed, ms(528));
        assert!(state.hint_output.is_none());
        assert_eq!(state.snapshot, state.default_snapshot);
        assert_eq!(state.preferred_transform(), Transform::Normal);
    }

    #[test]
    fn cached_scanout_hint_installs_after_engage_hold() {
        let mut state = FeedbackState::new();
        state.set_default(
            default_feedback(
                0x0100_0080,
                vec![format(Fourcc::Argb8888, Modifier::Linear)],
            )
            .unwrap(),
        );
        let out = output(7, Transform::_90, 1920, 1080);
        // Init/resume have no frames: the hint is cached but not yet installed.
        assert!(!state.cache_scanout(out, Arc::new(preferred_feedback())));
        assert!(state.hint_output.is_none());
        assert_eq!(state.preferred_transform(), Transform::Normal);
        assert!(Arc::ptr_eq(
            state.snapshot.as_ref().unwrap(),
            state.default_snapshot.as_ref().unwrap()
        ));

        run(&mut state, out, true, 0, 512);
        assert_eq!(state.hint_output, Some(out));
        assert_eq!(state.preferred_transform(), Transform::_90);

        run(&mut state, out, false, 528, 1520);
        assert_eq!(state.preferred_transform(), Transform::_90);
        run(&mut state, out, false, 1536, 1536);
        assert!(state.hint_output.is_none());
        assert_eq!(state.preferred_transform(), Transform::Normal);

        run(&mut state, out, true, 1552, 2064);
        assert_eq!(state.preferred_transform(), Transform::_90);
    }

    #[test]
    fn two_outputs_can_both_install_hints() {
        let mut state = FeedbackState::new();
        state.set_default(
            default_feedback(
                0x0100_0080,
                vec![format(Fourcc::Argb8888, Modifier::Linear)],
            )
            .unwrap(),
        );
        let a = output(1, Transform::_90, 1920, 1080);
        let b = output(2, Transform::_270, 1280, 720);
        assert!(!state.cache_scanout(a, Arc::new(preferred_feedback())));
        assert!(!state.cache_scanout(b, Arc::new(preferred_feedback())));

        run(&mut state, a, true, 0, 512);
        assert_eq!(state.hint_output, Some(a));
        assert_eq!(state.preferred_transform(), Transform::_90);

        run(&mut state, b, true, 528, 1040);
        assert_eq!(state.hint_output, Some(b));
        assert_eq!(state.preferred_transform(), Transform::_270);

        run(&mut state, a, true, 1056, 1568);
        assert_eq!(state.hint_output, Some(a));
        assert_eq!(state.preferred_transform(), Transform::_90);
    }

    #[test]
    fn interleaved_compositing_does_not_reset_another_outputs_hold() {
        let mut state = FeedbackState::new();
        state.set_default(
            default_feedback(
                0x0100_0080,
                vec![format(Fourcc::Argb8888, Modifier::Linear)],
            )
            .unwrap(),
        );
        let a = output(1, Transform::_90, 1920, 1080);
        let b = output(2, Transform::Normal, 1280, 720);
        state.cache_scanout(a, Arc::new(preferred_feedback()));
        state.cache_scanout(b, Arc::new(preferred_feedback()));

        for at in (0..=512).step_by(16) {
            state.note_scanout(a, ms(at));
            state.note_composited(b, ms(at));
        }
        assert!(state.hold_active(a));
        assert!(!state.hold_active(b));
        assert_eq!(state.hint_output, Some(a));
        assert_eq!(state.preferred_transform(), Transform::_90);
    }

    #[test]
    fn each_output_keeps_its_own_scanout_slot_and_surfaces_resolve_by_name() {
        let mut state = FeedbackState::new();
        state.set_default(
            default_feedback(
                0x0100_0080,
                vec![format(Fourcc::Argb8888, Modifier::Linear)],
            )
            .unwrap(),
        );
        let a = output(1, Transform::_90, 1920, 1080);
        let b = output(2, Transform::_270, 1280, 720);
        state.bind_output_name("DP-1", a);
        state.bind_output_name("HDMI-A-1", b);
        state.bind_output_name("DP-2", output(3, Transform::Normal, 800, 600));
        state.cache_scanout(a, Arc::new(preferred_feedback()));
        state.cache_scanout(b, Arc::new(preferred_feedback()));
        run(&mut state, a, true, 0, 512);
        run(&mut state, b, true, 528, 1040);

        let slot_a = state.output_slots[&1].1.clone();
        let slot_b = state.output_slots[&2].1.clone();
        assert!(!Arc::ptr_eq(&slot_a, &slot_b));
        // A keeps its hint after B became primary and installed its own.
        assert_eq!(state.hint_output, Some(b));
        assert!(Arc::ptr_eq(
            &state.snapshot_for(Some("DP-1")).unwrap(),
            &slot_a
        ));
        assert!(Arc::ptr_eq(
            &state.snapshot_for(Some("HDMI-A-1")).unwrap(),
            &slot_b
        ));
        // A known output without a hint gets the default, never a sibling's hint.
        assert!(Arc::ptr_eq(
            &state.snapshot_for(Some("DP-2")).unwrap(),
            state.default_snapshot.as_ref().unwrap()
        ));
        // Unknown output (no name) falls back to the global slot, which follows the primary hint.
        assert!(Arc::ptr_eq(&state.snapshot_for(None).unwrap(), &slot_b));
        assert!(Arc::ptr_eq(
            &state.snapshot_for(Some("unbound")).unwrap(),
            &slot_b
        ));

        // A's composition outlasts its drop hold: only A's slot is withdrawn, B's stays.
        run(&mut state, a, false, 1056, 2100);
        assert!(!state.output_slots.contains_key(&1));
        assert!(state.output_slots.contains_key(&2));
        assert!(Arc::ptr_eq(
            &state.snapshot_for(Some("DP-1")).unwrap(),
            state.default_snapshot.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            &state.snapshot_for(Some("HDMI-A-1")).unwrap(),
            &slot_b
        ));
    }

    #[test]
    fn single_output_resolves_to_the_global_slot_at_every_step() {
        let mut state = FeedbackState::new();
        state.set_default(
            default_feedback(
                0x0100_0080,
                vec![format(Fourcc::Argb8888, Modifier::Linear)],
            )
            .unwrap(),
        );
        let out = output(7, Transform::_90, 1920, 1080);
        state.bind_output_name("DP-1", out);
        state.cache_scanout(out, Arc::new(preferred_feedback()));
        // Before the hint: named lookup equals the default, which is the global slot.
        assert!(Arc::ptr_eq(
            &state.snapshot_for(Some("DP-1")).unwrap(),
            state.snapshot.as_ref().unwrap()
        ));
        run(&mut state, out, true, 0, 512);
        assert!(Arc::ptr_eq(
            &state.snapshot_for(Some("DP-1")).unwrap(),
            state.snapshot.as_ref().unwrap()
        ));
        run(&mut state, out, false, 528, 1536);
        assert_eq!(state.output_slots.len(), 0);
        assert!(Arc::ptr_eq(
            &state.snapshot_for(Some("DP-1")).unwrap(),
            state.snapshot.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            state.snapshot.as_ref().unwrap(),
            state.default_snapshot.as_ref().unwrap()
        ));
    }

    #[test]
    fn pending_scanouts_are_bounded_and_drop_stale_geometry() {
        let mut pending = PendingScanouts::new();
        let feedback = Arc::new(preferred_feedback());
        for id in 0..MAX_PENDING_SCANOUTS as u64 {
            pending.insert(output(id, Transform::Normal, 800, 600), feedback.clone());
        }
        assert_eq!(pending.len(), MAX_PENDING_SCANOUTS);
        pending.insert(output(99, Transform::Normal, 800, 600), feedback.clone());
        assert_eq!(pending.len(), MAX_PENDING_SCANOUTS);
        assert!(
            pending
                .get(output(0, Transform::Normal, 800, 600))
                .is_none()
        );

        let rotated = output(1, Transform::_90, 800, 600);
        pending.insert(rotated, feedback.clone());
        assert!(
            pending
                .get(output(1, Transform::Normal, 800, 600))
                .is_none()
        );
        assert!(pending.get(rotated).is_some());
    }

    #[test]
    fn hold_accumulators_stay_bounded_and_keep_active_hint() {
        let mut state = FeedbackState::new();
        state.set_default(
            default_feedback(
                0x0100_0080,
                vec![format(Fourcc::Argb8888, Modifier::Linear)],
            )
            .unwrap(),
        );
        let active = output(99, Transform::_90, 1920, 1080);
        state.cache_scanout(active, Arc::new(preferred_feedback()));
        run(&mut state, active, true, 0, 512);
        assert_eq!(state.hint_output, Some(active));

        for id in 0..(MAX_HOLD_OUTPUTS as u64 + 4) {
            let at = 600 + 2 * id;
            state.note_scanout(output(id, Transform::Normal, 800, 600), ms(at));
            state.note_scanout(output(id, Transform::_180, 800, 600), ms(at + 1));
        }
        assert!(state.holds.len() <= MAX_HOLD_OUTPUTS);
        assert!(!state.hold_active(output(0, Transform::Normal, 800, 600)));

        run(&mut state, active, true, 1000, 1512);
        assert!(state.holds.len() <= MAX_HOLD_OUTPUTS);
        assert_eq!(state.hint_output, Some(active));
        assert_eq!(state.preferred_transform(), Transform::_90);
    }

    #[test]
    fn invalidate_cache_clears_every_device_cache_and_bumps_epoch() {
        let before = lock_import_state().epoch;
        lock_import_state().cache_for(0x0100_0080);
        invalidate_cache();
        let state = lock_import_state();
        assert_eq!(state.caches.len(), 0);
        assert_ne!(state.epoch, before);
    }

    #[test]
    fn intersection_keeps_first_order_and_exact_modifiers() {
        let planes = [
            format(Fourcc::Xrgb8888, Modifier::Linear),
            format(Fourcc::Argb8888, Modifier::Invalid),
            format(Fourcc::Argb8888, Modifier::Linear),
        ];
        let render = [
            format(Fourcc::Argb8888, Modifier::Linear),
            format(Fourcc::Xrgb8888, Modifier::Linear),
        ];
        assert_eq!(
            intersect_formats(&planes, &render),
            vec![
                format(Fourcc::Xrgb8888, Modifier::Linear),
                format(Fourcc::Argb8888, Modifier::Linear),
            ]
        );
        assert_eq!(intersect_formats(&planes, &[]).len(), 0);
    }

    #[test]
    fn scanout_tranche_is_planes_and_renderer_intersection_limited_to_rgb() {
        let planes = [
            format(Fourcc::Argb8888, Modifier::Linear),
            format(Fourcc::Nv12, Modifier::Linear),
        ];
        let render = [
            format(Fourcc::Argb8888, Modifier::Linear),
            format(Fourcc::Nv12, Modifier::Linear),
        ];
        assert_eq!(
            scanout_tranche_formats(&planes, &render),
            vec![format(Fourcc::Argb8888, Modifier::Linear)]
        );
    }

    #[test]
    fn render_node_tranche_absent_matches_single_gpu_feedback() {
        let formats = vec![format(Fourcc::Argb8888, Modifier::Linear)];
        let plain = default_feedback(0x0100_0080, formats.clone()).unwrap();
        let none = default_feedback_with_render_node(0x0100_0080, formats.clone(), None).unwrap();
        assert_eq!(plain, none);
        let same_dev = default_feedback_with_render_node(
            0x0100_0080,
            formats.clone(),
            Some((0x0100_0080, formats.clone())),
        )
        .unwrap();
        assert_eq!(plain, same_dev);
        let empty = default_feedback_with_render_node(
            0x0100_0080,
            formats.clone(),
            Some((0x0100_0100, Vec::new())),
        )
        .unwrap();
        assert_eq!(plain, empty);
    }

    #[test]
    fn render_node_tranche_adds_a_second_device_preference() {
        let formats = vec![format(Fourcc::Argb8888, Modifier::Linear)];
        let plain = default_feedback(0x0100_0080, formats.clone()).unwrap();
        let with_render = default_feedback_with_render_node(
            0x0100_0080,
            formats.clone(),
            Some((0x0100_0100, formats)),
        )
        .unwrap();
        assert_ne!(plain, with_render);
    }

    #[test]
    fn offload_feedback_without_scanout_overlap_is_the_render_device_default() {
        let render_formats = vec![format(Fourcc::Argb8888, Modifier::Linear)];
        let plain = default_feedback(0x0100_0100, filter_formats(render_formats.clone())).unwrap();
        let no_overlap = offload_feedback(
            0x0100_0100,
            render_formats.clone(),
            0x0100_0080,
            &[format(Fourcc::Xrgb8888, Modifier::Linear)],
        )
        .unwrap();
        assert_eq!(plain, no_overlap);
        let same_device = offload_feedback(
            0x0100_0080,
            render_formats.clone(),
            0x0100_0080,
            &[format(Fourcc::Argb8888, Modifier::Linear)],
        )
        .unwrap();
        assert_eq!(
            same_device,
            default_feedback(0x0100_0080, filter_formats(render_formats.clone())).unwrap()
        );
        let with_scanout = offload_feedback(
            0x0100_0100,
            render_formats,
            0x0100_0080,
            &[format(Fourcc::Argb8888, Modifier::Linear)],
        )
        .unwrap();
        assert_ne!(plain, with_scanout);
    }

    #[test]
    fn install_offload_feedback_accepts_plane_overlap_and_reports_no_overlap_as_default() {
        use smithay::utils::Transform;
        let output = super::ScanoutOutput {
            id: 0x7f00_0001,
            transform: Transform::Normal,
            width: 1920,
            height: 1080,
        };
        let render = vec![format(Fourcc::Argb8888, Modifier::Linear)];
        let planes = [format(Fourcc::Argb8888, Modifier::Linear)];
        let overlap = super::install_offload_feedback(
            0x0100_0100,
            render.clone(),
            0x0100_0080,
            &planes,
            output,
        );
        assert!(
            overlap.is_ok(),
            "plane/render overlap builds the offload snapshot"
        );
        let no_overlap = [format(Fourcc::Xrgb8888, Modifier::Linear)];
        let degraded =
            super::install_offload_feedback(0x0100_0100, render, 0x0100_0080, &no_overlap, output);
        assert!(
            degraded.is_ok(),
            "no plane overlap degrades to the render-device default, not an error"
        );
    }

    #[test]
    fn cross_device_needs_a_known_buffer_device_different_from_main() {
        assert!(is_cross_device(Some(0x0100_0100), 0x0100_0080));
        assert!(!is_cross_device(Some(0x0100_0080), 0x0100_0080));
        assert!(!is_cross_device(None, 0x0100_0080));
    }

    #[test]
    fn plane_id_matches_std_metadata_of_the_same_file() {
        use std::os::fd::AsFd;
        use std::os::unix::fs::MetadataExt;

        let file = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
        let meta = file.metadata().unwrap();
        let id = super::plane_id(file.as_fd(), 4, 8).unwrap();
        assert_eq!(id.dev, meta.dev());
        assert_eq!(id.ino, meta.ino());
        assert_eq!(id.ctime, meta.ctime());
        assert_eq!(id.ctime_nsec, meta.ctime_nsec());
        assert_eq!(id.mtime, meta.mtime());
        assert_eq!(id.mtime_nsec, meta.mtime_nsec());
        assert_eq!((id.offset, id.stride), (4, 8));
    }
