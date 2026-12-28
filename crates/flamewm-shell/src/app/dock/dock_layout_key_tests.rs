use super::{autohide_key, DockLayoutKey};
use flamewm_shell_core::autohide::AutoHide;
use std::time::{Duration, Instant};

fn key() -> DockLayoutKey {
    DockLayoutKey {
        settings: (7, true),
        catalog: Some(3),
        output: (0, 0, 1920, 1080, 100),
        autohide: (0, false),
        status: 0,
    }
}

#[test]
fn identical_inputs_share_one_key() {
    let first = key();
    let second = key();
    assert_eq!(first, second);
}

#[test]
fn every_input_changes_the_key() {
    let base = key();
    assert_ne!(
        base,
        DockLayoutKey {
            settings: (8, true),
            ..base
        }
    );
    assert_ne!(
        base,
        DockLayoutKey {
            catalog: Some(4),
            ..base
        }
    );
    assert_ne!(
        base,
        DockLayoutKey {
            catalog: None,
            ..base
        }
    );
    assert_ne!(
        base,
        DockLayoutKey {
            output: (0, 0, 1920, 1080, 125),
            ..base
        }
    );
    assert_ne!(
        base,
        DockLayoutKey {
            output: (0, 0, 2560, 1080, 100),
            ..base
        }
    );
    assert_ne!(
        base,
        DockLayoutKey {
            autohide: (1, false),
            ..base
        }
    );
    assert_ne!(
        base,
        DockLayoutKey {
            status: 30.0_f32.to_bits(),
            ..base
        }
    );
}

#[test]
fn autohide_state_changes_once_the_slide_moves() {
    let t0 = Instant::now();
    let shown = AutoHide::new(true, t0);
    let mut hidden = shown;
    hidden.step(t0 + Duration::from_secs(3600));
    assert!(hidden.is_hidden());
    assert_eq!(autohide_key(Some(shown)), (0.0_f32.to_bits(), false));
    assert_ne!(autohide_key(Some(shown)), autohide_key(Some(hidden)));
}
