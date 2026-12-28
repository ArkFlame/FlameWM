use super::*;

#[test]
fn new_pids_always_read_detail_even_when_cold() {
    assert!(detail_due(false, false, true));
    assert!(detail_due(false, true, true));
}

#[test]
fn cold_known_pids_keep_cached_detail_even_when_stale() {
    assert!(!detail_due(true, false, true));
    assert!(!detail_due(true, false, false));
}

#[test]
fn hot_known_pids_read_detail_only_when_stale() {
    assert!(detail_due(true, true, true));
    assert!(!detail_due(true, true, false));
}

#[test]
fn hot_set_rotation_refreshes_a_cold_pid_that_climbs_in() {
    // A cold pid keeps `stale` true from its missed deadline, so its first hot tick reads.
    let stale_while_cold = true;
    assert!(!detail_due(true, false, stale_while_cold));
    assert!(detail_due(true, true, stale_while_cold));
}
