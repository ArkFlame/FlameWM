use super::{DisplayMode, OutputId, OutputSnapshot, Rect, Size, output_for_window_rect};
use flamewm_api::ModeId;

fn output(name: &str, geometry: Rect, primary: bool) -> OutputSnapshot {
    OutputSnapshot {
        id: OutputId::new(name),
        connector: name.to_owned(),
        edid_identity: String::new(),
        connected: true,
        primary,
        geometry,
        current_mode: ModeId(1),
        modes: Vec::new(),
        shell_scale_percent: 100,

        rotation: flamewm_api::display::Rotation::Normal,
    }
}

fn two_outputs() -> Vec<OutputSnapshot> {
    vec![
        output("A", Rect::new(0, 0, 1000, 800), true),
        output("B", Rect::new(1000, 0, 1000, 800), false),
    ]
}

#[test]
fn centre_containment_picks_the_output_under_the_window_centre() {
    let outputs = two_outputs();
    let on_b = Rect::new(1100, 100, 200, 200);
    assert_eq!(
        output_for_window_rect(&outputs, on_b),
        Some(OutputId::new("B"))
    );
    // Straddling the seam: centre at x=1000 belongs to B.
    let seam = Rect::new(900, 100, 200, 200);
    assert_eq!(
        output_for_window_rect(&outputs, seam),
        Some(OutputId::new("B"))
    );
}

#[test]
fn negative_origin_output_is_found_by_centre() {
    let outputs = vec![
        output("LEFT", Rect::new(-1920, 0, 1920, 1080), false),
        output("A", Rect::new(0, 0, 1920, 1080), true),
    ];
    let window = Rect::new(-1800, 100, 400, 300);
    assert_eq!(
        output_for_window_rect(&outputs, window),
        Some(OutputId::new("LEFT"))
    );
    let spanning = Rect::new(-100, 100, 400, 300);
    assert_eq!(
        output_for_window_rect(&outputs, spanning),
        Some(OutputId::new("A"))
    );
}

#[test]
fn off_screen_window_falls_back_to_largest_overlap_then_primary() {
    let outputs = two_outputs();
    // Centre (2100, 800) is off both outputs; overlap with B is 100x100.
    let mostly_b = Rect::new(1900, 700, 400, 200);
    assert_eq!(
        output_for_window_rect(&outputs, mostly_b),
        Some(OutputId::new("B"))
    );
    // No overlap at all: primary output wins.
    let nowhere = Rect::new(5000, 5000, 100, 100);
    assert_eq!(
        output_for_window_rect(&outputs, nowhere),
        Some(OutputId::new("A"))
    );
}

#[test]
fn lone_xephyr_output_without_mode_keeps_its_root_geometry() {
    let size = Size::new(1350, 641);
    assert_eq!(
        super::single_output_root_geometry(true, size, &[]),
        (Rect::new(0, 0, 1350, 641), ModeId(0))
    );
    assert_eq!(
        super::single_output_root_geometry(false, size, &[]),
        (Rect::default(), ModeId(0))
    );
    assert_eq!(
        super::single_output_root_geometry(true, Size::new(0, 0), &[]),
        (Rect::default(), ModeId(0))
    );
}

#[test]
fn lone_xephyr_output_uses_real_mode_when_advertised() {
    let mode = DisplayMode {
        id: ModeId(42),
        resolution: Size::new(1350, 641),
        refresh_millihz: 60_000,
        preferred: true,
    };
    assert_eq!(
        super::single_output_root_geometry(true, Size::new(1350, 641), &[mode]),
        (Rect::new(0, 0, 1350, 641), ModeId(42))
    );
}

#[test]
fn no_outputs_yields_none_so_caller_keeps_its_fallback() {
    assert_eq!(output_for_window_rect(&[], Rect::new(0, 0, 10, 10)), None);
}
