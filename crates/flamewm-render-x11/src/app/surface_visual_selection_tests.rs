use crate::config::X11WindowRole;

use super::xlib_util::composited_argb_for_surface;

#[test]
fn overlay_uses_argb_only_with_compositor_supported_visual_and_non_core_provider() {
    let supported_visual = Some(());
    assert_eq!(
        composited_argb_for_surface(X11WindowRole::Overlay, true, false, false, supported_visual),
        supported_visual
    );
    assert_eq!(
        composited_argb_for_surface(
            X11WindowRole::Overlay,
            false,
            false,
            false,
            supported_visual
        ),
        None,
        "without a compositor, keep the existing fallback"
    );
    assert_eq!(
        composited_argb_for_surface(X11WindowRole::Overlay, true, false, true, supported_visual),
        None,
        "the core-provider request must keep the existing fallback"
    );
    assert_eq!(
        composited_argb_for_surface(X11WindowRole::Overlay, true, false, false, None::<()>),
        None,
        "without a validated ARGB visual, keep the existing fallback"
    );
    assert_eq!(
        composited_argb_for_surface(X11WindowRole::Dock, true, false, false, supported_visual),
        supported_visual,
        "preserve Dock ARGB selection"
    );
    assert_eq!(
        composited_argb_for_surface(X11WindowRole::Normal, true, false, false, supported_visual),
        None,
        "other roles keep the existing default visual"
    );
}

#[test]
fn compositor_backdrop_grants_argb_to_every_role() {
    assert_eq!(
        composited_argb_for_surface(X11WindowRole::Normal, false, true, false, Some(())),
        Some(())
    );
}
