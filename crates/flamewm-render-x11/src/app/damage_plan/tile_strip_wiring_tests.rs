use super::*;
use flamewm_render_core::Color;

const VIEW: (u32, u32) = (200, 100);

fn fill(x: f32, y: f32, w: f32, h: f32, a: u8) -> PaintCommand {
    PaintCommand::FillRect {
        rect: Rect {
            x,
            y,
            width: w,
            height: h,
        },
        color: Color {
            r: 1,
            g: 2,
            b: 3,
            a,
        },
        radius: 0.0,
    }
}

#[test]
fn tile_strips_off_by_default_and_never_without_flag() {
    let old = [fill(0.0, 0.0, 20.0, 20.0, 255)];
    let new = vec![
        fill(0.0, 0.0, 20.0, 20.0, 255),
        fill(150.0, 70.0, 20.0, 20.0, 255),
    ];
    assert_eq!(
        tile_damage_strips(false, Some(&old[..]), &new, VIEW, true, &[]),
        None
    );
    assert_eq!(tile_damage_strips(true, None, &new, VIEW, true, &[]), None);
}

#[test]
fn tile_strips_cover_the_changed_tile_not_the_far_corner() {
    // A toggled tile at the far corner; the region must not claim the untouched origin.
    let old = [fill(0.0, 0.0, 20.0, 20.0, 255)];
    let new = vec![
        fill(0.0, 0.0, 20.0, 20.0, 255),
        fill(150.0, 70.0, 20.0, 20.0, 255),
    ];
    let strips =
        tile_damage_strips(true, Some(&old[..]), &new, VIEW, true, &[]).expect("exact tile strips");
    assert!(strips.iter().any(|s| s.x <= 150
        && s.x + s.width as i32 >= 170
        && s.y <= 70
        && s.y + s.height as i32 >= 90));
    assert!(
        !strips
            .iter()
            .any(|s| s.x <= 0 && s.y <= 0 && s.x + s.width as i32 > 0 && s.y + s.height as i32 > 0)
    );
}

#[test]
fn tile_strips_refuse_unsupported_or_translucent_without_stable_backdrop() {
    let old = [fill(0.0, 0.0, 20.0, 20.0, 255)];
    let new = vec![
        fill(0.0, 0.0, 20.0, 20.0, 255),
        fill(150.0, 70.0, 20.0, 20.0, 128),
    ];
    // Translucent fill with no stable backdrop: keep the caller's strips.
    assert_eq!(
        tile_damage_strips(true, Some(&old[..]), &new, VIEW, false, &[]),
        None
    );
    // Clip push in the changed range: not expressible as tiles.
    let clipped = vec![
        fill(0.0, 0.0, 20.0, 20.0, 255),
        PaintCommand::PushClip {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
        },
    ];
    assert_eq!(
        tile_damage_strips(true, Some(&old[..]), &clipped, VIEW, true, &[]),
        None
    );
}

#[test]
fn tile_strips_fall_back_when_union_exceeds_share_cap() {
    let full = fill(0.0, 0.0, 200.0, 100.0, 255);
    let old = [full.clone()];
    let new = vec![full.clone(), full];
    assert_eq!(
        tile_damage_strips(true, Some(&old[..]), &new, VIEW, true, &[]),
        None
    );
}

#[test]
fn tile_strips_keep_stroke_strips_merged_without_overlap() {
    let old = [fill(0.0, 0.0, 20.0, 20.0, 255)];
    let new = vec![
        fill(0.0, 0.0, 20.0, 20.0, 255),
        fill(150.0, 70.0, 20.0, 20.0, 255),
    ];
    let stroke = [PixelRegion {
        x: 2,
        y: 2,
        width: 4,
        height: 4,
    }];
    let strips =
        tile_damage_strips(true, Some(&old[..]), &new, VIEW, true, &stroke).expect("tile strips");
    assert!(
        strips
            .iter()
            .any(|s| s.x <= 2 && s.y <= 2 && s.x + s.width as i32 >= 6)
    );
    for (i, a) in strips.iter().enumerate() {
        for b in &strips[i + 1..] {
            assert!(!a.intersects(*b), "strips must be disjoint");
        }
    }
}

fn covers(strips: &[PixelRegion], x: i32, y: i32) -> bool {
    strips
        .iter()
        .any(|s| x >= s.x && y >= s.y && x < s.x + s.width as i32 && y < s.y + s.height as i32)
}

#[test]
fn marquee_outline_move_damages_its_edges_not_the_interior() {
    // A 100x80 outline moved 10 px right. Only the four edges of each outline change; the
    // interior point (150,140) is painted identically in both frames and must stay undamaged.
    const BIG: (u32, u32) = (400, 300);
    let outline = |dx: f32| {
        vec![
            fill(100.0 + dx, 100.0, 100.0, 1.0, 255),
            fill(100.0 + dx, 179.0, 100.0, 1.0, 255),
            fill(100.0 + dx, 100.0, 1.0, 80.0, 255),
            fill(199.0 + dx, 100.0, 1.0, 80.0, 255),
        ]
    };
    let (old, new) = (outline(0.0), outline(10.0));
    let strips = tile_damage_strips(true, Some(&old[..]), &new, BIG, true, &[])
        .expect("marquee move is expressible as tiles");
    assert!(!covers(&strips, 150, 140), "interior must not be damaged");
    let area: u64 = strips.iter().map(|s| s.area()).sum();
    let box_area = 115u64 * 85;
    assert!(
        area * 2 < box_area,
        "edges only: {area} px against a {box_area} px box"
    );
    for (i, a) in strips.iter().enumerate() {
        for b in &strips[i + 1..] {
            assert!(!a.intersects(*b), "strips must be disjoint");
        }
    }
}

#[test]
fn exact_strips_paint_as_they_are_below_the_gate() {
    let region = PixelRegion {
        x: 0,
        y: 0,
        width: 200,
        height: 100,
    };
    let strips = vec![
        PixelRegion {
            x: 10,
            y: 10,
            width: 8,
            height: 8,
        },
        PixelRegion {
            x: 150,
            y: 70,
            width: 8,
            height: 8,
        },
    ];
    assert_eq!(
        plan_exact_strip_paint(
            region,
            strips.clone(),
            VIEW,
            DamageBuffer::Valid { age_frames: 0 },
            0,
            false,
            false,
        ),
        DamagePaintPlan::Regions(strips)
    );
}

#[test]
fn exact_strips_over_half_the_viewport_go_full_and_stale_bases_defer() {
    let region = PixelRegion {
        x: 0,
        y: 0,
        width: 200,
        height: 100,
    };
    let big = vec![PixelRegion {
        x: 0,
        y: 0,
        width: 200,
        height: 60,
    }];
    assert_eq!(
        plan_exact_strip_paint(
            region,
            big.clone(),
            VIEW,
            DamageBuffer::Valid { age_frames: 0 },
            0,
            false,
            false
        ),
        DamagePaintPlan::Full
    );
    // A final frame or an invalid base is handled by the cost model, which chooses Full.
    let small = vec![PixelRegion {
        x: 10,
        y: 10,
        width: 8,
        height: 8,
    }];
    assert_eq!(
        plan_exact_strip_paint(
            region,
            small.clone(),
            VIEW,
            DamageBuffer::Invalid,
            0,
            false,
            false
        ),
        DamagePaintPlan::Full
    );
    assert_eq!(
        plan_exact_strip_paint(
            region,
            small,
            VIEW,
            DamageBuffer::Valid { age_frames: 0 },
            0,
            false,
            true
        ),
        DamagePaintPlan::Full
    );
}
