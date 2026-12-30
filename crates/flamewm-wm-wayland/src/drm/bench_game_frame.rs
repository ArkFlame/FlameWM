//! Per-frame pieces of the fullscreen-game paint path. Pure, in-process: no DRM, no server.
use std::hint::black_box;

use smithay::output::{Output, PhysicalProperties, Subpixel};

use super::{ScanoutEligibility, opaque_candidate, physical_one_to_one, scanout_eligible};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

fn output(name: &str) -> Output {
    Output::new(
        name.to_owned(),
        PhysicalProperties {
            size: (600, 340).into(),
            subpixel: Subpixel::Unknown,
            make: "bench".into(),
            model: "bench".into(),
            serial_number: "0".into(),
        },
    )
}

#[test]
#[ignore = "benchmark"]
fn bench_scanout_decision() {
    let eligible = ScanoutEligibility {
        topmost_is_buffer: true,
        opaque: true,
        fullscreen: true,
        covers_output: true,
        same_transform: true,
        physical_one_to_one: true,
        unoccluded: true,
        not_locked: true,
        no_screencopy: true,
        unfiltered: true,
        blue_light_off: true,
        no_switcher_overlay: true,
        no_software_cursor: true,
        overlay_veto: None,
        overlay_plane_requested: false,
    };
    harness::bench("scanout_decision", "current", 1, || {
        let _ = black_box(scanout_eligible(black_box(eligible)));
        black_box(opaque_candidate(black_box(Some(false)), false, 100, 0));
        black_box(physical_one_to_one(
            black_box((2560.0, 1440.0)),
            black_box((2048.0, 1152.0)),
            1.25,
            (2560, 1440),
        ));
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_output_name_per_paint() {
    for count in [2_usize, 8] {
        let outputs: Vec<Output> = (0..count).map(|i| output(&format!("DP-{i}"))).collect();
        // The LUT settle loop before the change: one owned name per use.
        harness::bench("paint_output_name", "name_per_use", count, || {
            for out in &outputs {
                black_box(out.name().len());
                black_box(out.name().len());
                black_box(out.name().len());
            }
        });
        harness::bench("paint_output_name", "current", count, || {
            for out in &outputs {
                let name = out.name();
                black_box(name.len());
                black_box(name.len());
                black_box(name.len());
            }
        });
    }
}
