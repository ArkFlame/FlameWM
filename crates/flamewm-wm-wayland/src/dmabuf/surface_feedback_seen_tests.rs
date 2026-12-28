    use super::snapshot_already_applied;
    use std::sync::Arc;

    #[test]
    fn unchanged_snapshot_is_skipped_and_a_new_one_is_applied() {
        let first = Arc::new(1_u32);
        let second = Arc::new(1_u32);
        assert!(
            !snapshot_already_applied(None, &first),
            "first sight applies"
        );
        let seen = Arc::downgrade(&first);
        assert!(
            snapshot_already_applied(Some(&seen), &first),
            "same Arc is skipped"
        );
        assert!(
            !snapshot_already_applied(Some(&seen), &second),
            "equal content in a new Arc is a new snapshot"
        );
    }

    #[test]
    fn a_dropped_snapshot_never_matches_a_reused_allocation() {
        let old = Arc::new(7_u32);
        let seen = Arc::downgrade(&old);
        // The Weak keeps the allocation reserved, so a new Arc cannot alias the old pointer.
        let new = Arc::new(7_u32);
        assert!(!snapshot_already_applied(Some(&seen), &new));
        drop(old);
    }
