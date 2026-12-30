//! Micro-benchmarks for the pure parts of the workspace switch: the next-focus MRU walk and the
//! map/unmap visibility pass. Pure in-process.
use super::manage::{FocusCandidate, pick_focus_candidate};
use super::workspace_state::frame_visibility_delta;
use super::*;
use std::collections::HashMap;
use std::hint::black_box;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const WORKSPACES: u32 = 4;

/// Clients `1..=n`, spread over the workspaces.
fn clients(n: u32) -> HashMap<Window, u32> {
    (1..=n)
        .map(|window| (window, window % WORKSPACES))
        .collect()
}

fn candidate(
    clients: &HashMap<Window, u32>,
    window: Window,
    current: u32,
) -> Option<FocusCandidate> {
    clients.get(&window).map(|&workspace| FocusCandidate {
        kind: WindowKind::Normal,
        minimized: false,
        visible: workspace == current,
    })
}

#[test]
#[ignore = "benchmark"]
fn bench_next_focus() {
    for n in [8_u32, 64, 512] {
        let clients = clients(n);
        let order: Vec<Window> = (1..=n).collect();
        harness::bench("next-focus", "current", n as usize, || {
            black_box(pick_focus_candidate(
                black_box(&order).iter().copied(),
                x11rb::NONE,
                |window| candidate(&clients, window, 0),
            ));
        });
        // Alternative: build the eligible list first, then take its head.
        harness::bench("next-focus", "collect-first", n as usize, || {
            let eligible: Vec<Window> = black_box(&order)
                .iter()
                .copied()
                .filter(|&window| candidate(&clients, window, 0).is_some_and(|c| c.visible))
                .collect();
            black_box(eligible.first().copied());
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_switch_visibility() {
    for n in [8_u32, 64, 512] {
        let clients = clients(n);
        // In place, as `apply_workspace_visibility` does (X requests left out).
        harness::bench("switch-visibility", "current", n as usize, || {
            let changed = clients
                .iter()
                .filter_map(|(window, &workspace)| {
                    frame_visibility_delta(workspace == 0, workspace == black_box(1))
                        .map(|map| black_box((*window, map)))
                })
                .count();
            black_box(changed);
        });
        harness::bench(
            "switch-visibility",
            "collect-then-apply",
            n as usize,
            || {
                let changes: Vec<(Window, bool)> = clients
                    .iter()
                    .filter_map(|(window, &workspace)| {
                        frame_visibility_delta(workspace == 0, workspace == black_box(1))
                            .map(|map| (*window, map))
                    })
                    .collect();
                black_box(changes);
            },
        );
    }
}
