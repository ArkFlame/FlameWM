use super::{wifi_tray_asset, wifi_tray_target_px};
use flamewm_ui_core::IconRole;

fn alpha_at(icon: IconRole, x: usize, y: usize) -> u8 {
    let (_, bytes) = wifi_tray_asset(icon);
    let image = flamewm_image_core::svg::render_icon(bytes, 220, 220).expect("render Wi-Fi icon");
    image.pixels[(y * image.width as usize + x) * 4 + 3]
}

#[test]
fn inactive_arcs_remain_visible_and_active_arcs_gain_full_opacity() {
    // Sample the middle of the four Breeze arcs at 10x scale, away from their edges.
    let arcs = [(110, 35), (110, 75), (110, 115), (110, 155)];
    for (icon, active_count) in [
        (IconRole::Wifi0, 0),
        (IconRole::Wifi25, 1),
        (IconRole::Wifi50, 2),
        (IconRole::Wifi75, 3),
        (IconRole::Wifi100, 4),
    ] {
        for (index, (x, y)) in arcs.into_iter().rev().enumerate() {
            let alpha = alpha_at(icon, x, y);
            if index < active_count {
                assert_eq!(alpha, 255, "{icon:?}, arc {index} should be active");
            } else {
                assert!((74..=78).contains(&alpha), "{icon:?}, arc {index}: {alpha}");
            }
        }
    }
}

#[test]
fn wifi_target_scales_the_laid_out_css_edge_once() {
    assert_eq!(wifi_tray_target_px(1.0, 1.0_f32.to_bits()), 17);
    assert_eq!(wifi_tray_target_px(1.0, 1.5_f32.to_bits()), 26);
    // The laid-out edge is 17 * 1.65 CSS px, scaled by 1.05 -> 29.45 device px.
    // The old scale-first rounding produced 30 here and resampled the icon.
    assert_eq!(wifi_tray_target_px(1.65, 1.05_f32.to_bits()), 29);
    // Degenerate scales clamp to the producer range instead of saturating.
    assert_eq!(wifi_tray_target_px(f32::NAN, 1.0_f32.to_bits()), 17);
    assert_eq!(wifi_tray_target_px(1.0, 0.0_f32.to_bits()), 17);
}

#[test]
fn non_wifi_roles_keep_their_own_glyphs() {
    for icon in [
        IconRole::NetworkOffline,
        IconRole::WifiDisabled,
        IconRole::NetworkWired,
    ] {
        assert!(wifi_tray_asset(icon).0.starts_with("assets/breeze/"));
    }
}
