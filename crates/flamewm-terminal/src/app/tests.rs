//! Unit tests for the app module and its submodules.

use super::grid::overlay;
use super::layout::{Axis, DIVIDER, Rect, SPLIT_RATIO, move_divider, split_fits, split_rect};
use super::overlay::{BANNER, BANNER_ART_ROWS};
use super::pointer::{mouse_report, mouse_report_raw};
use super::selection::{next_click_count, word_bounds};
use super::tabs::tab_strip_rows;
use super::*;
use crate::pty::Launch;
use crate::pty::PtySize;
use crate::screen::MouseMode;
use crate::session::SessionEvent;
use crate::store::TerminalConfig;
use crate::store::ThemeStore;
use crate::suggest::History;
use crate::view::text_run;
use flamewm_ui_x11::UiActionPhase;
use flamewm_ui_x11::UiKeyEvent;
use flamewm_ui_x11::UiKeyPhase;
use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use crate::pty::PtyProcess;
use crate::themes::builtin_themes;

/// A pane's shell: `cat` keeps the PTY open and quiet until it is killed.
fn cat() -> Launch {
    Launch {
        program: "/bin/cat".into(),
        args: Vec::new(),
        cwd: None,
    }
}

/// A key press event with no modifiers.
fn key(name: &str) -> UiKeyEvent {
    UiKeyEvent {
        phase: UiKeyPhase::Press,
        modifiers: Vec::new(),
        key: name.to_owned(),
        text: None,
    }
}

/// An App without a window: no clipboard, an empty history and a theme directory that does not exist.
fn test_app() -> App {
    let (events, _receiver) = std::sync::mpsc::channel();
    let (_peer, wake) = UnixStream::pair().expect("socket pair");
    let mut app = App {
        tabs: Vec::new(),
        window_title: String::new(),
        window_title_focus: None,
        window_title_due: true,
        window_title_probed: None,
        window_title_osc: None,
        window_title_timer_at: None,
        frame_rows: Vec::new(),
        scroll: crate::scroll::ScrollGlide::default(),
        scroll_timer: None,
        scroll_ticking: false,
        drag_scroll: None,
        active: 0,
        next_id: 1,
        cols: 80,
        grid_rows: 23,
        pool_tier: 0,
        metrics_scale: 1.0,
        cell_w: 8.0,
        cell_h: 16.0,
        config: TerminalConfig::default(),
        scrollback_budget: crate::screen::ScrollbackBudget::new(crate::screen::TOTAL_BYTE_BUDGET),
        config_path: PathBuf::from("/nonexistent/flamewm-terminal/terminal.toml"),
        store: ThemeStore::new("/nonexistent/flamewm-terminal/themes"),
        themes: builtin_themes(),
        snapshot: None,
        palette: builtin_themes()[0].palette.clone(),
        surface_alpha: 255,
        surface_stroke: flamewm_ui_x11::UiColor {
            r: 255,
            g: 255,
            b: 255,
            a: 63,
        },
        view: View::Terminal,
        clipboard: None,
        events,
        wake,
        drop_hover: false,
        ark_drops: Vec::new(),
        ark_dirs: std::collections::VecDeque::new(),
        first_launch: None,
        packaged_root: PathBuf::from("/"),
        ui: crate::ui::UiCache::default(),
        pane_runs: HashMap::new(),
        pane_titles: HashMap::new(),
        bar_cache: super::tabs::TabBarCache::unbuilt(),
        settings_body: None,
        themes_rev: 0,
        grid_composed: Vec::new(),
        grid_inputs: Vec::new(),
        menu: None,
        rename: None,
        history: History::open(None, &[]),
        completion: Default::default(),
        banner: false,
        window: (640, 384),
        pending_window: None,
        last_window_layout: None,
        window_timer_at: None,
        sync_timer_at: None,
        wake_timer: Default::default(),
    };
    app.refresh_metrics();
    app.set_window(640, 384);
    app
}

/// Every line of a pane's screen, for assertions about which pane received output.
fn pane_text(app: &App, id: u64) -> String {
    let pane = app
        .tabs
        .iter()
        .find_map(|tab| tab.root.pane(id))
        .expect("pane");
    let screen = &pane.session.screen;
    let top = screen.total_lines().saturating_sub(screen.rows());
    (0..screen.rows())
        .filter_map(|row| screen.line_abs(top + row))
        .map(|line| line.iter().map(|cell| cell.ch).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn overlap(a: Rect, b: Rect) -> bool {
    a.x0 < b.x0 + b.cols && b.x0 < a.x0 + a.cols && a.y0 < b.y0 + b.rows && b.y0 < a.y0 + a.rows
}

/// Opens one tab and splits it once, returning (first leaf, second leaf).
fn split_tab(app: &mut App, axis: Axis) -> (u64, u64) {
    app.open_tab(cat()).expect("open tab");
    let first = app.tabs[0].focused;
    app.split_focused(axis).expect("split");
    let second = app.tabs[0].focused;
    (first, second)
}

/// Grid size a pane was last resized to.
fn pane_size(app: &App, id: u64) -> (usize, usize) {
    app.pane(id).map(|pane| pane.size).expect("pane")
}

#[test]
fn split_rect_gives_both_axes_a_divider() {
    let grid = Rect {
        x0: 0,
        y0: 0,
        cols: 80,
        rows: 23,
    };
    let (left, right) = split_rect(grid, Axis::Columns, SPLIT_RATIO);
    assert_eq!(
        left,
        Rect {
            x0: 0,
            y0: 0,
            cols: 40,
            rows: 23
        }
    );
    assert_eq!(
        right,
        Rect {
            x0: 41,
            y0: 0,
            cols: 39,
            rows: 23
        },
        "one divider column between them"
    );
    let (top, bottom) = split_rect(grid, Axis::Rows, SPLIT_RATIO);
    assert_eq!(
        top,
        Rect {
            x0: 0,
            y0: 0,
            cols: 80,
            rows: 11
        }
    );
    assert_eq!(
        bottom,
        Rect {
            x0: 0,
            y0: 12,
            cols: 80,
            rows: 11
        },
        "one divider row between them"
    );
    // The divider never falls outside the rectangle.
    for rect in [left, right, top, bottom] {
        assert!(rect.x0 + rect.cols <= grid.cols && rect.y0 + rect.rows <= grid.rows);
    }
}

#[test]
fn nested_split_rects_stay_inside_their_parent() {
    let grid = Rect {
        x0: 0,
        y0: 0,
        cols: 80,
        rows: 23,
    };
    let (left, right) = split_rect(grid, Axis::Columns, SPLIT_RATIO);
    let (top_left, bottom_left) = split_rect(left, Axis::Rows, SPLIT_RATIO);
    assert_eq!(
        top_left,
        Rect {
            x0: 0,
            y0: 0,
            cols: 40,
            rows: 11
        }
    );
    assert_eq!(
        bottom_left,
        Rect {
            x0: 0,
            y0: 12,
            cols: 40,
            rows: 11
        }
    );
    let all = [top_left, bottom_left, right];
    for (index, a) in all.iter().enumerate() {
        for b in all.iter().skip(index + 1) {
            assert!(!overlap(*a, *b), "{a:?} overlaps {b:?}");
        }
        assert!(a.x0 + a.cols <= grid.cols && a.y0 + a.rows <= grid.rows);
    }
}

#[test]
fn a_split_can_be_refused_when_the_halves_would_be_too_small() {
    let narrow = Rect {
        x0: 0,
        y0: 0,
        cols: 4,
        rows: 23,
    };
    assert!(
        !split_fits(narrow, Axis::Columns),
        "2+1+2 leaves two 2-column panes; 3 does not"
    );
    assert!(split_fits(Rect { cols: 5, ..narrow }, Axis::Columns));
    let short = Rect {
        x0: 0,
        y0: 0,
        cols: 80,
        rows: 1,
    };
    assert!(
        !split_fits(short, Axis::Rows),
        "a one-row grid has no room for two panes"
    );
    assert!(split_fits(Rect { rows: 3, ..short }, Axis::Rows));
}

#[test]
fn splitting_the_focused_pane_gives_it_the_focus_and_a_new_session() {
    let mut app = test_app();
    let (first, second) = split_tab(&mut app, Axis::Columns);
    assert_ne!(first, second, "each leaf has its own session id");
    assert_eq!(app.tabs[0].focused, second);
    assert_eq!(app.tabs[0].root.rects(app.grid_rect()).len(), 2);
    assert!(app.pane(first).is_some() && app.pane(second).is_some());
    // The tab keeps the session id of its first leaf.
    assert_eq!(app.tabs[0].id, first);
}

#[test]
fn nested_splits_tile_the_grid_without_overlapping() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    app.split_focused(Axis::Columns).expect("split columns");
    app.split_focused(Axis::Rows).expect("split rows");
    let rects: Vec<Rect> = app.tabs[0]
        .root
        .rects(app.grid_rect())
        .into_iter()
        .map(|(_, rect)| rect)
        .collect();
    assert_eq!(rects.len(), 3);
    for (index, a) in rects.iter().enumerate() {
        for b in rects.iter().skip(index + 1) {
            assert!(!overlap(*a, *b), "{a:?} overlaps {b:?}");
        }
        assert!(
            a.x0 + a.cols <= app.cols && a.y0 + a.rows <= app.grid_rows,
            "{a:?} leaves the grid"
        );
    }
    // Panes plus the one-column and one-row dividers fill the grid exactly.
    let panes: usize = rects.iter().map(|rect| rect.cols * rect.rows).sum();
    assert_eq!(
        panes + app.grid_rows * DIVIDER + rects[1].cols * DIVIDER,
        app.cols * app.grid_rows
    );
}

#[test]
fn an_exit_collapses_the_pane_onto_the_survivor() {
    let mut app = test_app();
    let (first, second) = split_tab(&mut app, Axis::Columns);
    app.session_event(SessionEvent::Output {
        id: second,
        bytes: b"bye".to_vec(),
    });
    assert!(
        !app.session_event(SessionEvent::Exited { id: second }),
        "the tab survives"
    );
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(
        app.tabs[0].root.rects(app.grid_rect()).len(),
        1,
        "the parent split is gone"
    );
    assert_eq!(app.tabs[0].focused, first, "focus moves to the survivor");
    let rect = app.tabs[0].root.rects(app.grid_rect())[0].1;
    assert_eq!(
        rect,
        app.grid_rect(),
        "the survivor takes the whole grid back"
    );
    assert_eq!(
        app.tabs[0].root.leaf().map(|pane| pane.size),
        Some((app.cols, app.grid_rows))
    );
}

#[test]
fn the_last_leaf_takes_the_tab_with_it() {
    let mut app = test_app();
    let (first, second) = split_tab(&mut app, Axis::Rows);
    app.session_event(SessionEvent::Exited { id: second });
    assert_eq!(app.tabs.len(), 1);
    assert!(
        app.session_event(SessionEvent::Exited { id: first }),
        "the last tab closing ends the window"
    );
    assert_eq!(app.tabs.len(), 0);
}

#[test]
fn output_and_exit_route_to_the_leaf_not_the_tab() {
    let mut app = test_app();
    let (first, second) = split_tab(&mut app, Axis::Columns);
    app.session_event(SessionEvent::Output {
        id: first,
        bytes: b"alpha".to_vec(),
    });
    assert!(pane_text(&app, first).contains("alpha"));
    assert!(
        !pane_text(&app, second).contains("alpha"),
        "the other pane must not see it"
    );
    app.session_event(SessionEvent::Output {
        id: second,
        bytes: b"beta".to_vec(),
    });
    assert!(pane_text(&app, second).contains("beta"));
    assert!(!pane_text(&app, first).contains("beta"));
    // An unfocused leaf exiting does not touch the focused one.
    app.session_event(SessionEvent::Exited { id: first });
    assert_eq!(app.tabs[0].focused, second);
    assert!(pane_text(&app, second).contains("beta"));
}

#[test]
fn each_pane_keeps_its_own_grid_and_pty_size() {
    let mut app = test_app();
    let (first, second) = split_tab(&mut app, Axis::Columns);
    let (left, right) = (pane_size(&app, first), pane_size(&app, second));
    assert_ne!(
        left, right,
        "side-by-side panes have different column counts"
    );
    assert_eq!(left.0 + right.0 + DIVIDER, app.cols);
    assert_eq!(left.1, app.grid_rows);
    assert_eq!(right.1, app.grid_rows);
    assert_ne!(
        app.pty_size(left.0, left.1),
        app.pty_size(right.0, right.1),
        "each PTY is told its own size"
    );
    assert_eq!(
        (
            app.pty_size(left.0, left.1).cols as usize,
            app.pty_size(left.0, left.1).rows as usize
        ),
        left
    );
    assert_eq!(
        (
            app.pty_size(right.0, right.1).cols as usize,
            app.pty_size(right.0, right.1).rows as usize
        ),
        right
    );
    // A window resize reaches both panes, still with different sizes.
    app.set_window(1000, 600);
    assert_ne!(pane_size(&app, first), left);
    assert_eq!(
        pane_size(&app, first).0 + pane_size(&app, second).0 + DIVIDER,
        app.cols
    );
    // A horizontal split turns the sizes into rows instead of columns.
    let mut stacked = test_app();
    let (top, bottom) = split_tab(&mut stacked, Axis::Rows);
    let (top, bottom) = (pane_size(&stacked, top), pane_size(&stacked, bottom));
    assert_eq!(top.0, stacked.cols);
    assert_eq!(bottom.0, stacked.cols);
    assert!(
        top.1 < stacked.grid_rows && bottom.1 < stacked.grid_rows,
        "each pane is shorter than the grid"
    );
    assert_eq!(top.1 + bottom.1 + DIVIDER, stacked.grid_rows);
}

#[test]
fn distinct_pane_sizes_reach_two_real_ptys() {
    let grid = Rect {
        x0: 0,
        y0: 0,
        cols: 80,
        rows: 23,
    };
    let (first, second) = split_rect(grid, Axis::Columns, SPLIT_RATIO);
    let size = |rect: Rect| PtySize {
        cols: rect.cols as u16,
        rows: rect.rows as u16,
        pixel_width: 0,
        pixel_height: 0,
    };
    let left = PtyProcess::spawn(&cat(), size(first)).expect("left pty");
    let right = PtyProcess::spawn(&cat(), size(second)).expect("right pty");
    assert_ne!(
        left.winsize().expect("left size"),
        right.winsize().expect("right size")
    );
    assert_eq!(left.winsize().expect("left size").cols as usize, first.cols);
    assert_eq!(
        right.winsize().expect("right size").cols as usize,
        second.cols
    );
    // The same PTY follows a new layout, which is what splitting and collapsing do.
    let (top, _bottom) = split_rect(grid, Axis::Rows, SPLIT_RATIO);
    left.resize(size(top)).expect("resize");
    let now = left.winsize().expect("resized size");
    assert_eq!((now.cols as usize, now.rows as usize), (top.cols, top.rows));
}

#[test]
fn function_keys_change_tabs_and_never_go_to_the_child() {
    let mut app = test_app();
    app.open_tab(cat()).expect("first");
    app.open_tab(cat()).expect("second");
    assert_eq!(app.active, 1);
    app.key(&key("f4"));
    assert_eq!(app.active, 0, "F4 wraps to the next tab");
    app.key(&key("f3"));
    assert_eq!(app.active, 1, "F3 wraps back to the previous tab");
    // F1 is not a shortcut: it is encoded for the child and changes nothing here.
    app.key(&key("f1"));
    assert_eq!(app.tabs.len(), 2);
    assert_eq!(app.active, 1);
    app.key(&key("f2"));
    assert_eq!(app.tabs.len(), 3, "F2 opens a tab with a shell of its own");
    assert_eq!(app.active, 2);
    let ids: Vec<u64> = app.tabs.iter().map(|tab| tab.id).collect();
    assert_eq!(ids.len(), 3);
    assert!(
        ids.iter().all(|id| app.pane(*id).is_some()),
        "every tab has its own session"
    );
    assert_eq!(
        ids.len(),
        ids.iter().collect::<std::collections::HashSet<_>>().len(),
        "session ids are unique"
    );
}

#[test]
fn a_split_frame_keeps_each_pane_in_its_own_columns_with_one_cursor() {
    let mut app = test_app();
    let (first, focused) = split_tab(&mut app, Axis::Columns);
    app.session_event(SessionEvent::Output {
        id: first,
        bytes: b"left".to_vec(),
    });
    app.session_event(SessionEvent::Output {
        id: focused,
        bytes: b"right".to_vec(),
    });
    let rects = app.tabs[0].root.rects(app.grid_rect());
    let left = rects
        .iter()
        .find(|(id, _)| *id == first)
        .expect("left pane")
        .1;
    let right = rects
        .iter()
        .find(|(id, _)| *id == focused)
        .expect("right pane")
        .1;
    let frame = app.frame();
    assert_eq!(
        frame.len(),
        app.grid_rows + app.strip_rows(),
        "tab bar (when shown) plus the whole grid"
    );
    let row = app.strip_rows() + left.y0;
    let (mut saw_left, mut saw_right) = (false, false);
    for run in frame[row].iter() {
        let end = run.col + run.cells;
        if run.col >= left.x0 && end <= left.x0 + left.cols {
            saw_left = true;
        } else if run.col >= right.x0 && end <= right.x0 + right.cols {
            saw_right = true;
        } else {
            panic!("run crosses a pane edge: {run:?}");
        }
    }
    assert!(saw_left && saw_right, "both panes draw on the shared row");
    assert!(frame[row].iter().any(|run| run.text.starts_with("left")));
    assert!(frame[row].iter().any(|run| run.text.starts_with("right")));
    let cursors: Vec<usize> = frame[row]
        .iter()
        .filter(|run| run.bg == Some(app.palette.cursor))
        .map(|run| run.col)
        .collect();
    assert_eq!(cursors.len(), 1, "only the focused pane draws a cursor");
    assert!(cursors[0] >= right.x0, "the cursor is in the focused pane");
    // A stacked split puts the panes on different rows instead of columns.
    let mut stacked = test_app();
    let (top, bottom) = split_tab(&mut stacked, Axis::Rows);
    stacked.session_event(SessionEvent::Output {
        id: top,
        bytes: b"top".to_vec(),
    });
    stacked.session_event(SessionEvent::Output {
        id: bottom,
        bytes: b"bottom".to_vec(),
    });
    let frame = stacked.frame();
    let rows: Vec<Rect> = stacked.tabs[0]
        .root
        .rects(stacked.grid_rect())
        .into_iter()
        .map(|(_, rect)| rect)
        .collect();
    let (top_rect, bottom_rect) = (rows[0], rows[1]);
    assert!(
        frame[stacked.strip_rows() + top_rect.y0]
            .iter()
            .any(|run| run.text.starts_with("top"))
    );
    assert!(
        frame[stacked.strip_rows() + bottom_rect.y0]
            .iter()
            .any(|run| run.text.starts_with("bottom"))
    );
    assert!(
        !frame[stacked.strip_rows() + top_rect.y0]
            .iter()
            .any(|run| run.text.starts_with("bottom"))
    );
}

#[test]
fn a_visible_suggestion_still_accepts_tab_and_stays_inside_its_pane() {
    let store =
        std::env::temp_dir().join(format!("flamewm-terminal-ghost-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&store);
    let mut history = History::open(Some(store.clone()), &[]);
    history.record("ls -la").expect("record a command");
    history.flush().expect("store writes land");
    let mut app = test_app();
    app.history = history;
    let (_first, focused) = split_tab(&mut app, Axis::Columns);
    let _rect = app.pane_rect(focused).expect("focused rect");
    if let Some(pane) = app.focused_pane_mut() {
        pane.input.paste("ls");
        pane.prompt = Some(true);
    }
    assert_eq!(app.ghost().as_deref(), Some(" -la"));
    // The ghost is drawn inside the focused pane, never across the divider.
    let frame = app.frame();
    let rect = app.pane_rect(focused).expect("focused rect after sync");
    let row = app.strip_rows() + rect.y0;
    let ghost = frame[row]
        .iter()
        .find(|run| run.text == " -la")
        .expect("ghost run");
    assert!(ghost.col >= rect.x0 && ghost.col + ghost.cells <= rect.x0 + rect.cols);
    // Tab still accepts the suggestion, exactly as it does with a single pane.
    app.key(&key("tab"));
    assert_eq!(
        app.focused_pane().map(|pane| pane.input.text()),
        Some("ls -la".to_string())
    );
    assert_ne!(
        app.tabs[0].focused, app.tabs[0].id,
        "the suggestion went to the focused pane"
    );
    let _ = std::fs::remove_file(&store);
}

#[test]
fn closing_a_tab_reaps_every_leaf() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    app.split_focused(Axis::Columns).expect("split columns");
    app.split_focused(Axis::Rows).expect("split rows");
    let pids: Vec<u32> = app.tabs[0]
        .root
        .leaves()
        .iter()
        .map(|pane| pane.session.pty.id())
        .collect();
    assert_eq!(pids.len(), 3);
    app.close_tab(0);
    assert_eq!(app.tabs.len(), 0);
    // Teardown runs on a detached hangup thread (`PtyProcess::retire`), so the reap lands
    // asynchronously. Wait for each child to leave /proc within a bounded deadline instead of
    // sampling once, which flaked under a loaded test run.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    for pid in pids {
        let proc_entry = PathBuf::from(format!("/proc/{pid}"));
        while proc_entry.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!proc_entry.exists(), "child {pid} was not reaped");
    }
}

#[test]
fn closing_another_tab_keeps_the_active_one() {
    let mut app = test_app();
    app.open_tab(cat()).expect("first");
    app.open_tab(cat()).expect("second");
    app.open_tab(cat()).expect("third");
    let active = app.tabs[app.active].id;
    app.close_tab(0);
    assert_eq!(app.tabs.len(), 2);
    assert_eq!(
        app.tabs[app.active].id, active,
        "the active tab does not shift"
    );
}

#[test]
fn closing_a_pane_leaves_the_other_pane_and_its_tab() {
    let mut app = test_app();
    let (first, second) = split_tab(&mut app, Axis::Columns);
    app.close_pane();
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(app.tabs[0].focused, first);
    assert!(app.pane(second).is_none());
    // The last pane closes the tab.
    app.close_pane();
    assert_eq!(app.tabs.len(), 0);
    assert!(app.pane(first).is_none());
}

#[test]
fn one_typed_char_rebuilds_only_its_row_and_idle_frames_rebuild_nothing() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    let id = app.tabs[0].focused;
    app.session_event(SessionEvent::Output {
        id,
        bytes: b"hello".to_vec(),
    });
    let before = app.frame();
    assert_eq!(app.frame(), before, "an idle frame repeats the same rows");
    assert_eq!(
        app.pane_runs[&id].rebuilt, 0,
        "an idle frame rebuilds no rows"
    );
    app.session_event(SessionEvent::Output {
        id,
        bytes: b"!".to_vec(),
    });
    let after = app.frame();
    assert_eq!(
        app.pane_runs[&id].rebuilt, 1,
        "one typed char rebuilds exactly one row"
    );
    let changed: Vec<usize> = (0..before.len())
        .filter(|&row| before[row] != after[row])
        .collect();
    assert_eq!(changed.len(), 1, "only the typed row changed: {changed:?}");
    assert!(
        after[changed[0]]
            .iter()
            .any(|run| run.text.contains("hello!"))
    );
}

#[test]
fn unchanged_grid_rows_are_shared_allocations() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    let id = app.tabs[0].focused;
    app.session_event(SessionEvent::Output {
        id,
        bytes: b"hello".to_vec(),
    });
    let before = app.frame();
    let grid = app.strip_rows() + app.banner_rows();
    let idle = app.frame();
    assert!(
        (grid..before.len()).all(|row| Arc::ptr_eq(&before[row], &idle[row])),
        "idle grid rows are the same allocations"
    );
    app.session_event(SessionEvent::Output {
        id,
        bytes: b"!".to_vec(),
    });
    let typed = app.frame();
    let new_rows: Vec<usize> = (grid..typed.len())
        .filter(|&row| !Arc::ptr_eq(&idle[row], &typed[row]))
        .collect();
    assert_eq!(
        new_rows.len(),
        1,
        "only the typed row is a new allocation: {new_rows:?}"
    );
    assert!(
        typed[new_rows[0]]
            .iter()
            .any(|run| run.text.contains("hello!"))
    );
}

#[test]
fn banner_and_menu_geometry_stay_in_window_coordinates() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    // The banner only shows for a single-leaf tab.
    assert_eq!(app.banner_rows(), 0);
    app.menu = Some((1, 2));
    let frame = app.frame();
    let item = frame[1]
        .iter()
        .find(|run| run.text.starts_with(" New Tab"))
        .expect("menu item");
    assert_eq!(item.col, 2, "the menu is drawn where the click was");
    app.split_focused(Axis::Columns).expect("split");
    assert_eq!(
        app.banner_rows(),
        0,
        "a split tab never shows the start banner"
    );
    assert_eq!(app.frame().len(), app.grid_rows + app.strip_rows());
}

#[test]
fn tab_strip_rows_is_zero_for_one_tab_and_one_otherwise() {
    assert_eq!(tab_strip_rows(0, false), 0);
    assert_eq!(tab_strip_rows(1, false), 0);
    assert_eq!(tab_strip_rows(2, false), 1);
    assert_eq!(tab_strip_rows(7, false), 1);
    assert_eq!(tab_strip_rows(1, true), 1, "a rename forces the strip");
}

#[test]
fn single_tab_grid_starts_at_top_row() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    assert_eq!(app.strip_rows(), 0);
    assert_eq!(app.grid_rect().y0, 0);
    assert_eq!(
        app.grid_rows, 24,
        "384 px / 16 px cells, no strip row taken"
    );
    assert_eq!(app.frame().len(), app.grid_rows, "no bar row in the frame");
}

#[test]
fn second_tab_shrinks_grid_by_exactly_the_strip_and_closing_restores_it() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    let single = app.grid_rows;
    app.open_tab(cat()).expect("tab");
    assert_eq!(app.strip_rows(), 1);
    assert_eq!(app.grid_rows, single - 1);
    assert_eq!(app.frame().len(), app.grid_rows + 1);
    app.close_tab(1);
    assert_eq!(app.strip_rows(), 0);
    assert_eq!(app.grid_rows, single);
    assert_eq!(app.frame().len(), single);
}

#[test]
fn focus_loss_clears_menu_rename_and_find_bars_and_refits_the_strip() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    let single = app.grid_rows;
    // A rename on a single tab forces the strip open; losing focus must give that row back.
    app.rename = Some(Rename {
        tab: 0,
        text: "half".into(),
    });
    app.menu = Some((1, 1));
    app.focused_pane_mut().expect("pane").search = Some(Default::default());
    app.sync_grid();
    assert_eq!(app.strip_rows(), 1);

    app.focus_lost();

    assert!(app.rename.is_none());
    assert!(app.menu.is_none());
    assert!(app.focused_pane().expect("pane").search.is_none());
    assert_eq!(app.strip_rows(), 0, "single tab takes no strip row again");
    assert_eq!(app.grid_rows, single);
}

#[test]
fn legacy_overlay_is_disabled_for_flamefetch_startup() {
    assert_eq!(BANNER.len(), 0);
    assert_eq!(BANNER_ART_ROWS, 0);
}

#[test]
fn overlay_replaces_cells_and_keeps_the_runs_on_either_side() {
    let row = vec![text_run(0, "abcdef", 1, None, false)];
    let menu = text_run(2, "XY", 2, Some(3), false);
    let out = overlay(&row, 2, 2, menu);
    let texts: Vec<(usize, usize, &str)> = out
        .iter()
        .map(|run| (run.col, run.cells, run.text.as_str()))
        .collect();
    assert_eq!(texts, vec![(0, 2, "ab"), (2, 2, "XY"), (4, 2, "ef")]);
}

#[test]
fn repeated_presses_on_one_cell_cycle_single_double_triple() {
    let t0 = Instant::now();
    let first = next_click_count(None, t0, 3, 4);
    assert_eq!(first, 1);
    let second = next_click_count(
        Some((t0, 3, 4, first)),
        t0 + Duration::from_millis(100),
        3,
        4,
    );
    assert_eq!(second, 2);
    let third = next_click_count(
        Some((t0, 3, 4, second)),
        t0 + Duration::from_millis(200),
        3,
        4,
    );
    assert_eq!(third, 3);
    let fourth = next_click_count(
        Some((t0, 3, 4, third)),
        t0 + Duration::from_millis(300),
        3,
        4,
    );
    assert_eq!(fourth, 1);
}

#[test]
fn slow_or_moved_presses_start_over() {
    let t0 = Instant::now();
    assert_eq!(
        next_click_count(Some((t0, 3, 4, 1)), t0 + Duration::from_millis(900), 3, 4),
        1
    );
    assert_eq!(
        next_click_count(Some((t0, 3, 4, 1)), t0 + Duration::from_millis(50), 3, 5),
        1
    );
    assert_eq!(
        next_click_count(Some((t0, 3, 4, 1)), t0 + Duration::from_millis(50), 2, 4),
        1
    );
}

#[test]
fn word_bounds_cover_the_word_under_the_column_only() {
    let chars: Vec<char> = "ls -la foo_bar.rs".chars().collect();
    assert_eq!(word_bounds(&chars, 0), Some((0, 1)));
    assert_eq!(word_bounds(&chars, 4), Some((4, 5)));
    assert_eq!(word_bounds(&chars, 9), Some((7, 13)));
    assert_eq!(word_bounds(&chars, 14), None);
    assert_eq!(word_bounds(&chars, 15), Some((15, 16)));
    assert_eq!(word_bounds(&chars, 2), None);
    assert_eq!(word_bounds(&chars, 99), None);
}

#[test]
fn sgr_mouse_press_and_release_are_one_based() {
    let press = mouse_report(true, 0, UiActionPhase::Press, 4, 2, MouseMode::Press).unwrap();
    assert_eq!(press, b"\x1b[<0;5;3M".to_vec());
    let release = mouse_report(true, 0, UiActionPhase::Release, 4, 2, MouseMode::Press).unwrap();
    assert_eq!(release, b"\x1b[<0;5;3m".to_vec());
}

#[test]
fn motion_is_reported_only_in_drag_or_any_modes() {
    assert!(mouse_report(true, 0, UiActionPhase::Motion, 1, 1, MouseMode::Press).is_none());
    assert_eq!(
        mouse_report(true, 0, UiActionPhase::Motion, 1, 1, MouseMode::Drag).unwrap(),
        b"\x1b[<32;2;2M".to_vec()
    );
}

#[test]
fn bare_pointer_move_is_never_a_left_drag() {
    // No button held: 1002 (drag) stays silent, 1003 (any) reports "no button" (35), never button 1 motion (32).
    assert!(mouse_report(true, 0, UiActionPhase::Hover, 1, 1, MouseMode::Press).is_none());
    assert!(mouse_report(true, 0, UiActionPhase::Hover, 1, 1, MouseMode::Drag).is_none());
    assert_eq!(
        mouse_report(true, 0, UiActionPhase::Hover, 1, 1, MouseMode::Any).unwrap(),
        b"\x1b[<35;2;2M".to_vec()
    );
    assert_eq!(
        mouse_report(false, 0, UiActionPhase::Hover, 0, 0, MouseMode::Any).unwrap(),
        vec![0x1b, b'[', b'M', 67, 33, 33]
    );
}

#[test]
fn x10_reports_release_as_button_three_and_offsets_coordinates() {
    let release = mouse_report(false, 0, UiActionPhase::Release, 0, 0, MouseMode::Press).unwrap();
    assert_eq!(release, vec![0x1b, b'[', b'M', 35, 33, 33]);
}

#[test]
fn wheel_reports_use_buttons_64_and_65() {
    assert_eq!(
        mouse_report_raw(true, 64, true, 0, 0),
        b"\x1b[<64;1;1M".to_vec()
    );
    assert_eq!(
        mouse_report_raw(true, 65, true, 0, 0),
        b"\x1b[<65;1;1M".to_vec()
    );
}

/// Records only what the regression test reads; every other write is accepted without effect.
#[derive(Default)]
struct NodeBackdropSpy {
    backgrounds: Vec<String>,
    node_backdrops: Vec<(String, Option<u8>)>,
}

impl flamewm_ui_x11::UiDocumentAccess for NodeBackdropSpy {
    fn text(&mut self, _: &str, _: String) -> Result<(), String> {
        Ok(())
    }
    fn image_rgb8(&mut self, _: &str, _: flamewm_ui_x11::RuntimeImage) -> Result<(), String> {
        Ok(())
    }
    fn image_rgba8(&mut self, _: &str, _: flamewm_ui_x11::RuntimeImage) -> Result<(), String> {
        Ok(())
    }
    fn visible(&mut self, _: &str, _: bool) -> Result<(), String> {
        Ok(())
    }
    fn toggle(&mut self, _: &str, _: &str, _: bool) -> Result<(), String> {
        Ok(())
    }
    fn position(&mut self, _: &str, _: f32, _: f32) -> Result<(), String> {
        Ok(())
    }
    fn size(&mut self, _: &str, _: f32, _: f32) -> Result<(), String> {
        Ok(())
    }
    fn background(&mut self, id: &str, _: flamewm_ui_x11::UiColor) -> Result<(), String> {
        self.backgrounds.push(id.to_owned());
        Ok(())
    }
    fn border(&mut self, _: &str, _: flamewm_ui_x11::UiColor) -> Result<(), String> {
        Ok(())
    }
    fn node_backdrop(&mut self, id: &str, blur_percent: Option<u8>) -> Result<(), String> {
        self.node_backdrops.push((id.to_owned(), blur_percent));
        Ok(())
    }
    fn foreground(&mut self, _: &str, _: flamewm_ui_x11::UiColor) -> Result<(), String> {
        Ok(())
    }
    fn background_clear(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn border_clear(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn foreground_clear(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn font_size(&mut self, _: &str, _: f32) -> Result<(), String> {
        Ok(())
    }
    fn font_weight(&mut self, _: &str, _: u16) -> Result<(), String> {
        Ok(())
    }
    fn overflow(
        &mut self,
        _: &str,
        _: flamewm_ui_x11::Overflow,
        _: flamewm_ui_x11::Overflow,
    ) -> Result<(), String> {
        Ok(())
    }
    fn layer(&mut self, _: &str, _: flamewm_ui_core::style::UiLayer) -> Result<(), String> {
        Ok(())
    }
    fn font_family(&mut self, _: String) -> Result<(), String> {
        Ok(())
    }
    fn color_variable(&mut self, _: &str, _: flamewm_ui_x11::UiColor) -> Result<(), String> {
        Ok(())
    }
}

/// Regression: a translucent terminal blurs through the window backdrop only. A root node backdrop read the whole
/// backbuffer back and re-blurred it on every paint.
#[test]
fn a_translucent_terminal_paints_no_root_node_backdrop() {
    let mut app = test_app();
    app.surface_alpha = crate::theme::surface_alpha(80);
    let mut doc = NodeBackdropSpy::default();
    app.project(&mut doc).expect("project");
    assert_eq!(
        doc.backgrounds,
        vec!["terminal".to_owned()],
        "the translucent fill is still projected"
    );
    assert!(
        doc.node_backdrops.is_empty(),
        "no node backdrop writes: {:?}",
        doc.node_backdrops
    );
}

#[test]
fn pool_tier_grows_at_once_and_shrinks_only_with_a_quarter_spare() {
    // 80x23 fills tier 0 exactly, but a shrink needs a quarter spare, so the current tier 2 stays.
    assert_eq!(pool_tier_for(80, 23, 2), 2);
    // One column more than tier 0 holds: grow to tier 1 at once.
    assert_eq!(pool_tier_for(81, 23, 0), 1);
    // 80x23 from tier 1 still has no spare in tier 0, so tier 1 stays.
    assert_eq!(pool_tier_for(80, 23, 1), 1);
    // 60x17 fills tier 0 at exactly 75% (18 of 24 rows, 60 of 80 runs): shrink.
    assert_eq!(pool_tier_for(60, 17, 1), 0);
    // 80x22 needs 23 of 24 rows: no spare, stay in tier 1.
    assert_eq!(pool_tier_for(80, 22, 1), 1);
    // Beyond the largest tier the largest is used, merging extra runs as before.
    assert_eq!(pool_tier_for(400, 200, 0), TIERS.len() - 1);
    // A 400-column grid of 144 rows (a 4K window at a small font) fits the widest tier with no merged runs.
    assert_eq!(pool_tier_for(400, 143, 0), TIERS.len() - 1);
    // A 120-row tall window takes the first tier with 144 rows, not the largest.
    assert_eq!(pool_tier_for(100, 119, 0), 3);
}

/// Ctrl+Shift+F opens the find bar, typing edits the query, Enter and Shift+Enter step, and the bar
/// paints on the tab row with the match count. Escape closes it.
#[test]
fn ctrl_shift_f_finds_text_in_the_focused_pane() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    {
        let pane = app.focused_pane_mut().expect("pane");
        crate::parser::Parser::new()
            .advance(b"alpha needle\r\nbeta NEEDLE\r\n", &mut pane.session.screen);
    }
    let ctrl_shift_f = UiKeyEvent {
        phase: UiKeyPhase::Press,
        modifiers: vec!["ctrl".to_owned(), "shift".to_owned()],
        key: "f".to_owned(),
        text: None,
    };
    app.key(&ctrl_shift_f);
    assert!(
        app.focused_pane().and_then(|p| p.search.as_ref()).is_some(),
        "bar open"
    );
    for ch in "needle".chars() {
        let text = ch.to_string();
        app.key(&UiKeyEvent {
            phase: UiKeyPhase::Press,
            modifiers: Vec::new(),
            key: text.clone(),
            text: Some(text),
        });
    }
    let search = app
        .focused_pane()
        .and_then(|p| p.search.clone())
        .expect("search");
    assert_eq!(search.query, "needle");
    assert_eq!(
        search.matches.len(),
        2,
        "case-insensitive: both lines match"
    );
    assert_eq!(search.current, 0);

    app.key(&key("return"));
    assert_eq!(
        app.focused_pane().unwrap().search.as_ref().unwrap().current,
        1
    );
    let shift_enter = UiKeyEvent {
        phase: UiKeyPhase::Press,
        modifiers: vec!["shift".to_owned()],
        key: "return".to_owned(),
        text: None,
    };
    app.key(&shift_enter);
    assert_eq!(
        app.focused_pane().unwrap().search.as_ref().unwrap().current,
        0
    );

    let rows = app.frame();
    let bar: String = rows[0]
        .to_vec()
        .iter()
        .map(|run| run.text.clone())
        .collect();
    assert!(
        bar.contains("Find: needle") && bar.contains("1/2"),
        "bar: {bar}"
    );

    app.key(&key("escape"));
    assert!(
        app.focused_pane().unwrap().search.is_none(),
        "Escape closes the bar"
    );
}

/// Ctrl+click resolves the link under the pointer from the pane's visible line. The click itself is
/// not sent in tests, because it would start `xdg-open`.
#[test]
fn link_under_the_pointer_resolves_from_the_visible_line() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    let id = {
        let pane = app.focused_pane_mut().expect("pane");
        crate::parser::Parser::new()
            .advance(b"go https://a.b/c. now\r\n", &mut pane.session.screen);
        pane.session.id
    };
    assert_eq!(app.link_at(id, 0, 5).as_deref(), Some("https://a.b/c"));
    assert_eq!(app.link_at(id, 0, 0), None, "plain text is not a link");
    assert_eq!(app.link_at(id, 0, 20), None, "past the link");
}

/// Paste payloads cannot carry escape sequences. A pasted end marker is neutralised in bracketed mode, and
/// the plain path sends no ESC either.
#[test]
fn paste_strips_escape_introducers_and_brackets_only_when_enabled() {
    use super::selection::{paste_bytes, sanitize_paste};
    let hostile = "ls\x1b[201~; rm -rf ~\n\x1b]0;x\x07\u{9b}31m";
    assert_eq!(sanitize_paste(hostile), "ls[201~; rm -rf ~\n]0;x31m");
    let clean = sanitize_paste(hostile);
    let bracketed = paste_bytes(&clean, true);
    assert!(bracketed.starts_with(b"\x1b[200~"));
    assert!(bracketed.ends_with(b"\x1b[201~"));
    assert_eq!(
        bracketed.windows(6).filter(|w| *w == b"\x1b[201~").count(),
        1,
        "one end marker only"
    );
    #[allow(
        clippy::naive_bytecount,
        reason = "two-byte assertion on a short test buffer"
    )]
    let esc_count = bracketed.iter().filter(|&&b| b == 0x1b).count();
    assert_eq!(esc_count, 2, "only our own two ESC bytes");
    let plain = paste_bytes(&clean, false);
    assert!(
        !plain.contains(&0x1b),
        "no ESC reaches a shell that did not ask for bracketed paste"
    );
    assert_eq!(plain, b"ls[201~; rm -rf ~\r]0;x31m".to_vec());
}

/// Alt+C inside the find bar flips case sensitivity without editing the query. The bar shows the state.
#[test]
fn alt_c_toggles_match_case_in_the_find_bar() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    {
        let pane = app.focused_pane_mut().expect("pane");
        crate::parser::Parser::new()
            .advance(b"alpha needle\r\nbeta NEEDLE\r\n", &mut pane.session.screen);
    }
    app.key(&UiKeyEvent {
        phase: UiKeyPhase::Press,
        modifiers: vec!["ctrl".to_owned(), "shift".to_owned()],
        key: "f".to_owned(),
        text: None,
    });
    for ch in "needle".chars() {
        let text = ch.to_string();
        app.key(&UiKeyEvent {
            phase: UiKeyPhase::Press,
            modifiers: Vec::new(),
            key: text.clone(),
            text: Some(text),
        });
    }
    let alt_c = UiKeyEvent {
        phase: UiKeyPhase::Press,
        modifiers: vec!["alt".to_owned()],
        key: "c".to_owned(),
        text: Some("c".to_owned()),
    };
    let search = |app: &crate::app::App| app.focused_pane().unwrap().search.clone().unwrap();
    assert!(!search(&app).match_case, "default is case-insensitive");
    assert_eq!(search(&app).matches.len(), 2);

    app.key(&alt_c);
    let on = search(&app);
    assert!(on.match_case);
    assert_eq!(on.query, "needle", "Alt+C is not typed into the query");
    assert_eq!(on.matches.len(), 1, "only the lower-case line matches");
    let bar: String = app.frame()[0]
        .to_vec()
        .iter()
        .map(|r| r.text.clone())
        .collect();
    assert!(bar.contains("[Aa]"), "bar: {bar}");

    app.key(&alt_c);
    assert!(!search(&app).match_case);
    assert_eq!(search(&app).matches.len(), 2);
}

/// The X11 layer names Alt "Alt" and Shift "Shift" (`render-x11` `normalized_modifiers`); `mod1` is the raw
/// X name. The find bar must read them all as Alt and Shift, not only the lower-case literals.
#[test]
fn find_bar_reads_x11_modifier_names() {
    for alt_name in ["alt", "Alt", "mod1"] {
        let mut app = test_app();
        app.open_tab(cat()).expect("tab");
        {
            let pane = app.focused_pane_mut().expect("pane");
            crate::parser::Parser::new()
                .advance(b"alpha needle\r\nbeta NEEDLE\r\n", &mut pane.session.screen);
        }
        app.key(&UiKeyEvent {
            phase: UiKeyPhase::Press,
            modifiers: vec!["Ctrl".to_owned(), "Shift".to_owned()],
            key: "f".to_owned(),
            text: None,
        });
        for ch in "needle".chars() {
            let text = ch.to_string();
            app.key(&UiKeyEvent {
                phase: UiKeyPhase::Press,
                modifiers: Vec::new(),
                key: text.clone(),
                text: Some(text),
            });
        }
        app.key(&UiKeyEvent {
            phase: UiKeyPhase::Press,
            modifiers: Vec::new(),
            key: "return".to_owned(),
            text: None,
        });
        app.key(&UiKeyEvent {
            phase: UiKeyPhase::Press,
            modifiers: vec!["Shift".to_owned()],
            key: "return".to_owned(),
            text: None,
        });
        assert_eq!(
            app.focused_pane().unwrap().search.as_ref().unwrap().current,
            0,
            "Enter steps to the second match, Shift+Enter steps back"
        );
        app.key(&UiKeyEvent {
            phase: UiKeyPhase::Press,
            modifiers: vec![alt_name.to_owned()],
            key: "c".to_owned(),
            text: Some("c".to_owned()),
        });
        let search = app.focused_pane().unwrap().search.clone().unwrap();
        assert!(search.match_case, "{alt_name}+C toggles match-case");
        assert_eq!(search.query, "needle", "{alt_name}+C is not typed");
        assert_eq!(
            search.matches.len(),
            1,
            "{alt_name}+C narrows to exact case"
        );
    }
}

#[test]
fn a_divider_moves_one_cell_and_stops_at_both_minimums() {
    // 10 usable cells split 5|5. One step moves the divider one cell; the first pane never drops below 2 cells
    // and the second never drops below 2 cells, however many steps are taken.
    assert_eq!(move_divider(0.5, 10, 1, 2), 0.6);
    assert_eq!(move_divider(0.5, 10, -1, 2), 0.4);
    assert_eq!(
        move_divider(0.5, 10, 100, 2),
        0.8,
        "second pane keeps 2 cells"
    );
    assert_eq!(
        move_divider(0.5, 10, -100, 2),
        0.2,
        "first pane keeps 2 cells"
    );
    assert_eq!(
        move_divider(0.8, 10, 1, 2),
        0.8,
        "already at the far minimum"
    );
    assert_eq!(
        move_divider(0.2, 10, -1, 2),
        0.2,
        "already at the near minimum"
    );
}

#[test]
fn a_divider_is_left_alone_when_the_split_cannot_hold_two_minimum_panes() {
    assert_eq!(move_divider(0.5, 3, 1, 2), 0.5);
    assert_eq!(move_divider(0.5, 3, -1, 2), 0.5);
}

#[test]
fn output_that_writes_and_scrolls_rebuilds_only_the_exposed_and_edited_rows() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    let id = app.tabs[0].focused;
    let rows = app.frame().len();
    // Fill the viewport and then some, so the grid is full and the next line scrolls a captured row.
    let filler: Vec<u8> = (0..rows + 5)
        .flat_map(|index| format!("row {index}\r\n").into_bytes())
        .collect();
    app.session_event(SessionEvent::Output { id, bytes: filler });
    app.frame();
    // One output chunk: write a line at the bottom, then newline (scroll by one).
    app.session_event(SessionEvent::Output {
        id,
        bytes: b"tail\r\n".to_vec(),
    });
    app.frame();
    let rebuilt = app.pane_runs[&id].rebuilt;
    // Exposed bottom row, the edited row and the cursor row: never the whole viewport.
    assert!(
        rebuilt <= 3 && rebuilt < rows,
        "a write+scroll batch rebuilt {rebuilt} of {rows} rows"
    );
}

#[test]
fn child_erasing_scrollback_resets_a_scrolled_view_offset() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    let id = app.tabs[0].focused;
    let rows = app.frame().len();
    let filler: Vec<u8> = (0..rows + 50)
        .flat_map(|index| format!("row {index}\r\n").into_bytes())
        .collect();
    app.session_event(SessionEvent::Output { id, bytes: filler });
    app.frame();
    app.pane_mut(id).expect("pane").view_offset = 20;
    // ED 3: the child erases the saved lines while the user is scrolled into them.
    app.session_event(SessionEvent::Output {
        id,
        bytes: b"\x1b[3J".to_vec(),
    });
    app.frame();
    assert_eq!(app.pane(id).expect("pane").view_offset, 0);
    // Output that refills the scrollback must not bring the stale offset back into view.
    let refill: Vec<u8> = (0..40)
        .flat_map(|index| format!("again {index}\r\n").into_bytes())
        .collect();
    app.session_event(SessionEvent::Output { id, bytes: refill });
    app.frame();
    assert_eq!(app.pane(id).expect("pane").view_offset, 0);
}

#[test]
fn a_program_entering_the_alternate_screen_clears_the_primary_selection() {
    let mut app = test_app();
    app.open_tab(cat()).expect("tab");
    let id = app.tabs[0].focused;
    let rows = app.frame().len();
    let filler: Vec<u8> = (0..rows + 5)
        .flat_map(|index| format!("row {index}\r\n").into_bytes())
        .collect();
    app.session_event(SessionEvent::Output { id, bytes: filler });
    app.frame();
    // A selection on primary lines: its absolute indices name scrollback, which the alternate screen does not have.
    let span = crate::view::Span::normalised((0, 0), (1, 3));
    app.pane_mut(id).expect("pane").selection = Some(span);
    app.session_event(SessionEvent::Output {
        id,
        bytes: b"\x1b[?1049h".to_vec(),
    });
    app.frame();
    assert_eq!(app.pane(id).expect("pane").selection, None);
}
