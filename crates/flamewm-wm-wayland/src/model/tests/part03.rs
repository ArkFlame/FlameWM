use super::*;

#[test]
fn resizing_a_snapped_window_leaves_layout_without_snapping_on_release() {
    let floating = Rect::new(120, 130, 640, 420);
    let resized = Rect::new(118, 158, 644, 390);
    let mut model = WindowModel::new(1);
    model.add(1, floating, 0);
    model.snap_to(1, SnapTarget::LeftHalf, WORK, floating, (0, 0));
    model.set_rect(1, resized);
    assert_eq!(model.get(1).unwrap().mode, Mode::Normal);
    assert_eq!(model.get(1).unwrap().rect, resized);
    assert_eq!(model.get(1).unwrap().restore, resized);
}

#[test]
fn moving_out_of_snapped_or_maximized_restores_floating_size() {
    let floating = Rect::new(120, 130, 640, 420);
    let moved = Rect::new(260, 90, 640, 420);
    for from_maximized in [false, true] {
        let mut model = WindowModel::new(1);
        model.add(1, floating, 0);
        if from_maximized {
            model.maximize_to(1, WORK, floating);
        } else {
            model.snap_to(1, SnapTarget::BottomRightQuarter, WORK, floating, (0, 0));
        }
        model.commit_move(1, moved);
        let window = model.get(1).unwrap();
        assert_eq!(window.mode, Mode::Normal);
        assert_eq!(window.rect, moved);
        assert_eq!(window.restore, moved);
    }
}

#[test]
fn activated_fullscreen_move_commits_free_and_snapped_placements() {
    let floating = Rect::new(120, 130, 640, 420);
    let moved = Rect::new(260, 90, 640, 420);
    let mut model = WindowModel::new(1);
    model.add(1, floating, 0);
    model.set_fullscreen(1, WORK, true);
    model.commit_move(1, moved);
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Normal);
    assert_eq!(window.rect, moved);
    assert_eq!(window.restore, moved);

    // A later fullscreen cycle restores the committed floating geometry, not the old rect.
    model.set_fullscreen(1, WORK, true);
    model.set_fullscreen(1, WORK, false);
    assert_eq!(model.get(1).unwrap().mode, Mode::Normal);
    assert_eq!(model.get(1).unwrap().rect, moved);

    model.set_fullscreen(1, WORK, true);
    model.snap_to(1, SnapTarget::LeftHalf, WORK, moved, (0, 0));
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Snapped(SnapTarget::LeftHalf));
    assert_eq!(window.frame(), Rect::new(0, 0, 500, 700));
    assert_eq!(window.restore, moved);

    model.set_fullscreen(1, WORK, true);
    model.maximize_to(1, WORK, moved);
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Maximized);
    assert_eq!(window.frame(), WORK);
    assert_eq!(window.restore, moved);
}

#[test]
fn snapped_maximized_fullscreen_and_refit_keep_the_floating_restore() {
    let floating = Rect::new(120, 130, 640, 420);
    let mut model = WindowModel::new(1);
    model.configure(true, 2);
    model.add(1, floating, 0);
    model.snap_to(1, SnapTarget::LeftHalf, WORK, floating, (0, 0));
    let snapped = model.get(1).unwrap().frame();
    model.toggle_maximize(1, WORK);
    assert_eq!(model.get(1).unwrap().mode, Mode::Maximized);
    model.set_fullscreen(1, WORK, true);

    let work = Rect::new(0, 0, 1280, 760);
    model.refit_output(1, work);
    // Fullscreen owns the output rect (KWin FullScreenArea); refit leaves it to the caller.
    assert_eq!(model.get(1).unwrap().rect, WORK);
    model.set_fullscreen(1, work, false);
    assert_eq!(model.get(1).unwrap().mode, Mode::Maximized);
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(2, 2, 1276, 756));

    model.toggle_maximize(1, work);
    assert_eq!(
        model.get(1).unwrap().mode,
        Mode::Snapped(SnapTarget::LeftHalf)
    );
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(2, 2, 637, 756));
    assert_ne!(
        model.get(1).unwrap().frame(),
        snapped,
        "snap refits to new work area"
    );
    assert_eq!(model.get(1).unwrap().restore, floating);

    let moved = Rect::new(240, 90, floating.w, floating.h);
    model.commit_move(1, moved);
    assert_eq!(model.get(1).unwrap().mode, Mode::Normal);
    assert_eq!(model.get(1).unwrap().rect, moved);
    assert_eq!(model.get(1).unwrap().restore, moved);
}

#[test]
fn resize_is_clamped_to_minimum_client_size() {
    let mut model = model_with(&[1]);
    model.resize_to(1, 1, 1);
    let rect = model.get(1).unwrap().rect;
    assert_eq!((rect.w, rect.h), (MIN_CLIENT_W, MIN_CLIENT_H));
}

#[test]
fn parses_shared_default_bindings_into_chords() {
    assert_eq!(
        parse_chord("Ctrl+Super+Left"),
        Some(Chord {
            mods: Mods {
                ctrl: true,
                logo: true,
                ..Mods::default()
            },
            key: "left".into(),
        })
    );
    assert_eq!(
        parse_chord("Super_L").map(|c| c.key),
        Some("super_l".into())
    );
    assert_eq!(parse_chord("   "), None);
}

#[test]
fn bare_letters_never_trigger_show_desktop_and_both_chords_do() {
    use flamewm_api::shortcuts::{ACTION_SHOW_DESKTOP, ACTION_SHOW_DESKTOP_CTRL_ALT};

    let registry = ShortcutRegistry::default();
    let shortcuts = Shortcuts::from_bindings(registry.bindings());

    // Regression: plain `d` (and every other bare letter) must never toggle show-desktop.
    assert_eq!(shortcuts.action_for(Mods::default(), "d"), None);
    for letter in 'a'..='z' {
        assert_eq!(
            shortcuts.action_for(Mods::default(), &letter.to_string()),
            None,
            "bare {letter} must not match any chord"
        );
    }

    let logo = Mods {
        logo: true,
        ..Mods::default()
    };
    let ctrl_alt = Mods {
        ctrl: true,
        alt: true,
        ..Mods::default()
    };
    assert_eq!(shortcuts.action_for(logo, "d"), Some(ACTION_SHOW_DESKTOP));
    assert_eq!(
        shortcuts.action_for(ctrl_alt, "d"),
        Some(ACTION_SHOW_DESKTOP_CTRL_ALT)
    );
    // Super+d must not be reachable through a stale bare-`d` entry either.
    assert_eq!(shortcuts.action_for(logo, "D"), Some(ACTION_SHOW_DESKTOP));
}

#[test]
fn stray_bare_letter_binding_can_never_fire_while_typing() {
    use flamewm_api::shortcuts::{ACTION_SHOW_DESKTOP, ACTION_WINDOW_CLOSE};

    // A legacy or hand-edited registry entry that lost its modifier.
    let stale = BTreeMap::from([
        (ACTION_SHOW_DESKTOP.to_owned(), KeyBinding::assigned("d")),
        (
            ACTION_WINDOW_CLOSE.to_owned(),
            KeyBinding::assigned("Shift+q"),
        ),
    ]);
    let shortcuts = Shortcuts::from_bindings(&stale);
    assert_eq!(shortcuts.action_for(Mods::default(), "d"), None);
    assert_eq!(
        shortcuts.action_for(
            Mods {
                shift: true,
                ..Mods::default()
            },
            "q"
        ),
        None,
        "Shift alone must not make a typing key a shortcut"
    );
    // Media keys and named keys stay bindable without a modifier.
    let named = BTreeMap::from([(
        "VolumeUp".to_owned(),
        KeyBinding::assigned("XF86AudioRaiseVolume"),
    )]);
    let shortcuts = Shortcuts::from_bindings(&named);
    assert_eq!(
        shortcuts.action_for(Mods::default(), "xf86audioraisevolume"),
        Some("VolumeUp")
    );
    // An empty key never matches, and neither does an empty query.
    assert_eq!(shortcuts.action_for(Mods::default(), ""), None);
}

#[test]
fn shared_registry_resolves_actions_for_wayland_keys() {
    let registry = ShortcutRegistry::default();
    let shortcuts = Shortcuts::from_bindings(registry.bindings());
    let logo = Mods {
        logo: true,
        ..Mods::default()
    };
    let alt = Mods {
        alt: true,
        ..Mods::default()
    };
    assert_eq!(shortcuts.action_for(logo, "space"), Some(ACTION_LAUNCHER));
    assert_eq!(shortcuts.action_for(alt, "Tab"), Some(ACTION_WINDOW_SWITCH));
    assert_eq!(shortcuts.action_for(Mods::default(), "Tab"), None);
}

/// Tab must reach focused TUI clients (Claude Code, opencode) unless a Ctrl/Alt/Super chord owns it:
/// bare Tab, Shift+Tab (`iso_left_tab` level) and Ctrl+Tab stay forwarded, while Alt+Shift+Tab
/// resolves to the reverse switcher.
#[test]
fn plain_and_shift_tab_are_forwarded_to_clients() {
    let shortcuts = Shortcuts::from_bindings(ShortcutRegistry::default().bindings());
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    let alt_shift = Mods {
        alt: true,
        shift: true,
        ..Mods::default()
    };
    assert_eq!(shortcuts.action_for(Mods::default(), "Tab"), None);
    assert_eq!(shortcuts.action_for(shift, "Tab"), None);
    assert_eq!(shortcuts.action_for(shift, "iso_left_tab"), None);
    assert_eq!(
        shortcuts.action_for(
            Mods {
                ctrl: true,
                ..Mods::default()
            },
            "Tab"
        ),
        None
    );
    assert_eq!(
        shortcuts.action_for(alt_shift, "Tab"),
        Some(ACTION_WINDOW_SWITCH_PREV)
    );
}
/// A removal must carry windows off the removed workspace. The plan's own mapping is what does
/// it, so a window that sat on the removed index follows the mapping instead of ending up on a
/// workspace that no longer exists.
#[test]
fn a_workspace_removal_carries_windows_through_the_plan_mapping() {
    use flamewm_api::workspace::{WorkspacePlan, WorkspacePlanKind};

    let mut model = WindowModel::new(3);
    model.add(1, Rect::new(0, 0, 100, 100), 0);
    model.add(2, Rect::new(0, 0, 100, 100), 2);
    model.switch_workspace(2);

    // Removing workspace 1 (index 1): old 0 stays, old 2 moves down to 1.
    let plan = WorkspacePlan {
        kind: WorkspacePlanKind::Remove,
        expected_revision: 1,
        new_revision: 2,
        old_count: 3,
        new_count: 2,
        requested_index: 1,
        old_to_new: vec![0, 1, 1],
        new_active: 1,
        new_last: None,
        new_names: vec!["1".to_owned(), "2".to_owned()],
    };
    plan.validate().unwrap();
    let moved = model.apply_workspace_plan(&plan);

    assert_eq!(model.workspace_count(), 2);
    assert!(moved, "the visible workspace changed from 2 to 1");
    assert_eq!(model.current_workspace(), 1);
    assert_eq!(
        model.get(1).unwrap().workspace,
        0,
        "a window on a surviving workspace keeps its place"
    );
    assert_eq!(
        model.get(2).unwrap().workspace,
        1,
        "a window above the removed index follows the mapping down"
    );
    // Nothing may point outside the new topology.
    for window in model.managed() {
        assert!(
            window.workspace < model.workspace_count(),
            "window {} landed outside the topology",
            window.id
        );
    }
}

#[test]
fn workspace_removal_preserves_a_switch_that_happened_after_planning() {
    use flamewm_api::workspace::{WorkspacePlan, WorkspacePlanKind};

    let mut model = WindowModel::new(4);
    let plan = WorkspacePlan {
        kind: WorkspacePlanKind::Remove,
        expected_revision: 7,
        new_revision: 8,
        old_count: 4,
        new_count: 3,
        requested_index: 1,
        old_to_new: vec![0, 1, 1, 2],
        new_active: 0,
        new_last: None,
        new_names: vec!["1".into(), "2".into(), "3".into()],
    };
    model.switch_workspace(3);
    model.apply_workspace_plan(&plan);
    assert_eq!(model.current_workspace(), 2);
    assert_eq!(model.workspace_count(), 3);
}

/// Inserting a workspace shifts later windows up and leaves the visible one where the plan says.
#[test]
fn a_workspace_insert_shifts_later_windows() {
    use flamewm_api::workspace::{WorkspacePlan, WorkspacePlanKind};

    let mut model = WindowModel::new(2);
    model.add(1, Rect::new(0, 0, 100, 100), 0);
    model.add(2, Rect::new(0, 0, 100, 100), 1);

    let plan = WorkspacePlan {
        kind: WorkspacePlanKind::Insert,
        expected_revision: 1,
        new_revision: 2,
        old_count: 2,
        new_count: 3,
        requested_index: 1,
        old_to_new: vec![0, 2],
        new_active: 1,
        new_last: None,
        new_names: vec!["1".to_owned(), "2".to_owned(), "3".to_owned()],
    };
    plan.validate().unwrap();
    model.apply_workspace_plan(&plan);

    assert_eq!(model.workspace_count(), 3);
    assert_eq!(model.get(1).unwrap().workspace, 0);
    assert_eq!(
        model.get(2).unwrap().workspace,
        2,
        "a window after the inserted slot shifts up"
    );
}

/// The persisted `workspaces.count` is adopted as-is when it fits the product maximum.
#[test]
fn a_live_count_is_adopted_and_windows_stay_inside_it() {
    let mut model = WindowModel::new(4);
    model.add(1, Rect::new(0, 0, 100, 100), 3);
    model.switch_workspace(3);

    assert!(model.set_count(2), "the visible workspace moved down");
    assert_eq!(model.workspace_count(), 2);
    assert_eq!(model.current_workspace(), 1);
    assert_eq!(
        model.get(1).unwrap().workspace,
        1,
        "a window on a removed workspace lands on the new last one"
    );
    assert!(!model.set_count(2), "the same count is a no-op");
}

/// A persisted count outside the product range is clamped, never trusted verbatim.
#[test]
fn a_live_count_is_clamped_to_the_product_range() {
    let mut model = WindowModel::new(4);
    model.set_count(0);
    assert_eq!(model.workspace_count(), 1);
    model.set_count(usize::MAX);
    assert_eq!(
        model.workspace_count(),
        flamewm_api::workspace::MAX_WORKSPACES
    );
}

/// Unplugging or shrinking an output pulls floating windows that now sit off-screen back inside,
/// and leaves windows that are still visible where the user put them.
#[test]
fn clamp_floating_into_pulls_offscreen_windows_back_after_an_output_shrink() {
    let mut model = model_with(&[1, 2]);
    model.configure(true, 0);
    model.get_mut(1).unwrap().rect = Rect::new(900, 100, 300, 200);
    model.get_mut(2).unwrap().rect = Rect::new(10, 100, 200, 200);

    let output = Rect::new(0, 0, 1000, 700);
    let moved = model.clamp_floating_into(output);
    assert_eq!(moved, vec![1], "only the window past the right edge moves");
    assert_eq!(
        model.get(1).unwrap().rect.x,
        700,
        "right edge sits on the output edge"
    );
    assert_eq!(model.get(2).unwrap().rect, Rect::new(10, 100, 200, 200));
}

/// A floating window larger than a shrunk output is shrunk to fit, with the titlebar band kept.
#[test]
fn clamp_floating_into_shrinks_a_window_larger_than_the_output() {
    let mut model = model_with(&[1]);
    model.configure(true, 0);
    model.get_mut(1).unwrap().rect = Rect::new(0, 0, 800, 600);

    let output = Rect::new(0, 0, 500, 400);
    assert_eq!(model.clamp_floating_into(output), vec![1]);
    let frame = model.get(1).unwrap().frame();
    assert!(
        frame.x >= 0 && frame.y >= 0 && frame.x + frame.w <= 500 && frame.y + frame.h <= 400,
        "frame {frame:?} must fit the output"
    );
    assert_eq!(frame.w, 500);
}

/// Maximized and fullscreen windows are owned by the refit path, not this clamp.
#[test]
#[allow(clippy::assert_is_empty)]
fn clamp_floating_into_leaves_maximized_windows_alone() {
    let mut model = model_with(&[1]);
    model.configure(true, 0);
    model.toggle_maximize(1, WORK);
    let before = model.get(1).unwrap().rect;
    assert!(
        model
            .clamp_floating_into(Rect::new(0, 0, 100, 100))
            .is_empty()
    );
    assert_eq!(model.get(1).unwrap().rect, before);
}
