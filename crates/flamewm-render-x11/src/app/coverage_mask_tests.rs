use flamewm_render_core::{Color, PaintCommand, Rect};

use super::coverage_mask::CoverageMaskCache;

fn fill(x: f32, alpha: u8) -> PaintCommand {
    PaintCommand::FillRect {
        rect: Rect::new(x, 0.0, 10.0, 4.0),
        color: Color {
            r: 1,
            g: 2,
            b: 3,
            a: alpha,
        },
        radius: 2.0,
    }
}

fn text() -> PaintCommand {
    PaintCommand::Text {
        x: 0.0,
        y: 0.0,
        color: Color::rgb(0, 0, 0),
        size: 12.0,
        weight: 400,
        text: "hi".into(),
        family: None,
    }
}

#[test]
fn coverage_projection_ignores_colour_and_text_but_not_geometry() {
    let mut cache = CoverageMaskCache::default();
    let commands = vec![
        fill(0.0, 255),
        text(),
        PaintCommand::PushClip {
            rect: Rect::new(0.0, 0.0, 8.0, 4.0),
        },
        PaintCommand::PopClip,
    ];
    cache.store(&commands, 20, 10, 1.0, 7);
    assert!(cache.matches(&commands, 20, 10, 1.0, Some(7)));

    // A recoloured fill still covers the same rows.
    let mut recoloured = commands.clone();
    recoloured[0] = fill(0.0, 128);
    assert!(cache.matches(&recoloured, 20, 10, 1.0, Some(7)));

    // A fully transparent fill drops out of coverage, so the projection differs.
    let mut transparent = commands.clone();
    transparent[0] = fill(0.0, 0);
    assert!(!cache.matches(&transparent, 20, 10, 1.0, Some(7)));

    // Geometry, scale and the applied latch are all part of the key.
    let mut moved = commands.clone();
    moved[0] = fill(1.0, 255);
    assert!(!cache.matches(&moved, 20, 10, 1.0, Some(7)));
    assert!(!cache.matches(&commands, 20, 10, 1.5, Some(7)));
    assert!(!cache.matches(&commands, 20, 10, 1.0, Some(8)));
}
