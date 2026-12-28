use flamewm_render_core::Color;

use super::tint::original_argb32;

#[test]
fn original_words_scale_premultiplied_channels_by_tint_alpha() {
    let opaque_white = [255u8, 255, 255, 255];
    let half = Color {
        r: 255,
        g: 255,
        b: 255,
        a: 128,
    };
    assert_eq!(
        original_argb32(&opaque_white, 1, 1, 1, 1, None),
        vec![0xffff_ffff]
    );
    assert_eq!(
        original_argb32(&opaque_white, 1, 1, 1, 1, Some(half)),
        vec![0x8080_8080]
    );
    // Fully opaque tint is a no-op.
    let full = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    };
    assert_eq!(
        original_argb32(&opaque_white, 1, 1, 1, 1, Some(full)),
        vec![0xffff_ffff]
    );
}
