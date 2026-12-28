    use super::LayoutMemoKey;

    fn key(layout_revision: u64, geometry_revision: u64, viewport: (f32, f32)) -> LayoutMemoKey {
        LayoutMemoKey {
            layout_revision,
            geometry_revision,
            viewport,
            measure: crate::text_layout::measure_identity(),
        }
    }

    #[test]
    fn same_pass_matches() {
        assert_eq!(key(3, 2, (640.0, 480.0)), key(3, 2, (640.0, 480.0)));
    }

    #[test]
    fn layout_revision_change_misses() {
        assert_ne!(key(3, 2, (640.0, 480.0)), key(4, 2, (640.0, 480.0)));
    }

    #[test]
    fn geometry_revision_change_misses() {
        assert_ne!(key(3, 2, (640.0, 480.0)), key(3, 3, (640.0, 480.0)));
    }

    #[test]
    fn viewport_change_misses() {
        assert_ne!(key(3, 2, (640.0, 480.0)), key(3, 2, (800.0, 480.0)));
    }

    /// A layout measured by the fallback (no scope) must not be served under a backend's scoped
    /// measure with the same revisions and viewport.
    #[test]
    fn measure_change_misses() {
        let fake = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
            text.chars().count() as f32 * size * 0.5
        };
        let unscoped = key(3, 2, (640.0, 480.0));
        let scoped = crate::text_layout::with_measure_epoch(7, &fake, || key(3, 2, (640.0, 480.0)));
        assert_ne!(unscoped, scoped);
    }
