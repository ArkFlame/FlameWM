//! Shared front-to-back scene order for painting and pointer picking.
//!
//! This is deliberately a small traversal over the compositor's existing owners, not a second
//! scene graph. `render` paints these entries in order and `input` stops at the first hit.

use smithay::desktop::{LayerSurface, PopupManager, layer_map_for_output};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};
use smithay::wayland::shell::wlr_layer::Layer;

use smithay::output::Output;

#[cfg(feature = "drm")]
use crate::model::Managed;
use crate::model::{Mode, WindowId};
use crate::state::State;
use crate::xwayland::Kind;

#[derive(Clone)]
pub(crate) enum SceneItem {
    Layer {
        surface: LayerSurface,
        origin: Point<i32, Logical>,
    },
    /// Index into `State::unmanaged`; keeping the owner in State avoids duplicating X11 handles.
    Unmanaged(usize),
    Popup {
        surface: WlSurface,
        origin: Point<i32, Logical>,
    },
    /// Includes the managed client surface and its non-overlapping compositor decoration band.
    Managed(WindowId),
}

/// Compose scene owners in the canonical front-to-back order. Kept separate from Smithay handles
/// so ordering regressions can be tested without a compositor/backend fixture. Test-only: the live
/// traversal appends into one buffer so it allocates nothing per owner, and the order below is the
/// reference this helper must keep matching.
#[cfg(test)]
pub(crate) fn compose_front_to_back<T>(
    overlay_top: impl IntoIterator<Item = T>,
    unmanaged_above: impl IntoIterator<Item = T>,
    managed: impl IntoIterator<Item = T>,
    bottom_background: impl IntoIterator<Item = T>,
    unmanaged_below: impl IntoIterator<Item = T>,
) -> Vec<T> {
    overlay_top
        .into_iter()
        .chain(unmanaged_above)
        .chain(managed)
        .chain(bottom_background)
        .chain(unmanaged_below)
        .collect()
}

/// Visit scene owners in the same front-to-back order used for both drawing and input. `visit`
/// sees each owner in order and the walk ends at the first `Some` it returns, so a pointer hit
/// neither allocates nor visits the owners below it.
///
/// The layer-map guard is held while `visit` runs. `visit` must not call `layer_map_for_output` on
/// the same output, or it would deadlock on the map lock.
pub(crate) fn walk_front_to_back<T>(
    state: &State,
    visit: impl FnMut(SceneItem) -> Option<T>,
) -> Option<T> {
    walk_front_to_back_on(state, &state.output, visit)
}

/// Same traversal, but anchored on a specific output. The DRM presentation gate must use the
/// order that output actually paints: a window fullscreen on another connector cannot make this
/// one eligible for plane scanout.
pub(crate) fn walk_front_to_back_on<T>(
    state: &State,
    output: &Output,
    mut visit: impl FnMut(SceneItem) -> Option<T>,
) -> Option<T> {
    macro_rules! emit {
        ($item:expr) => {
            if let Some(found) = visit($item) {
                return Some(found);
            }
        };
    }
    // A fullscreen window on top covers the whole output, so panels (Top layers) and docks sit
    // beneath it, as in KWin: they do not paint or take pointer input over a game.
    let fullscreen_top = state
        .model
        .visible_top_first_iter()
        .next()
        .and_then(|id| state.model.get(id))
        .is_some_and(|window| window.mode == Mode::Fullscreen);
    // 1. Overlay layer surfaces always lead; Top layer surfaces follow unless fullscreen covers them.
    {
        let map = layer_map_for_output(output);
        let groups: &[Layer] = if fullscreen_top {
            &[Layer::Overlay]
        } else {
            &[Layer::Overlay, Layer::Top]
        };
        for group in groups {
            for surface in map.layers().rev().filter(|layer| layer.layer() == *group) {
                if let Some(geometry) = map.layer_geometry(surface) {
                    emit!(SceneItem::Layer {
                        surface: surface.clone(),
                        origin: geometry.loc,
                    });
                }
            }
        }
    }
    // 2. Override-redirect windows drawn above managed ones (docks, menus, tooltips). Docks yield to
    // a fullscreen top window, so only their non-dock siblings (menus, tooltips) stay above it.
    for item in state
        .unmanaged
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, entry)| !entry.below)
        .filter(|(_, entry)| !fullscreen_top || entry.kind != Kind::Dock)
        .map(|(index, _)| SceneItem::Unmanaged(index))
    {
        emit!(item);
    }
    // 3. Managed windows, each preceded by its popup tree.
    for id in state.model.visible_top_first_iter() {
        let Some(surface) = state.window_wl_surface(id) else {
            continue;
        };
        let Some(managed) = state.model.get(id) else {
            continue;
        };
        for (popup, offset) in PopupManager::popups_for_surface(&surface) {
            emit!(SceneItem::Popup {
                surface: popup.wl_surface().clone(),
                origin: Point::from((managed.rect.x + offset.x, managed.rect.y + offset.y)),
            });
        }
        emit!(SceneItem::Managed(id));
    }
    // 3b. Under a fullscreen top window, the Top layers and docks that were held back.
    if fullscreen_top {
        {
            let map = layer_map_for_output(output);
            for surface in map
                .layers()
                .rev()
                .filter(|layer| layer.layer() == Layer::Top)
            {
                if let Some(geometry) = map.layer_geometry(surface) {
                    emit!(SceneItem::Layer {
                        surface: surface.clone(),
                        origin: geometry.loc,
                    });
                }
            }
        }
        for item in state
            .unmanaged
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, entry)| !entry.below && entry.kind == Kind::Dock)
            .map(|(index, _)| SceneItem::Unmanaged(index))
        {
            emit!(item);
        }
    }
    // 4. Background and Bottom layer surfaces, then 5. the desktop and other below windows.
    {
        let map = layer_map_for_output(output);
        for surface in map
            .layers()
            .rev()
            .filter(|layer| matches!(layer.layer(), Layer::Bottom | Layer::Background))
        {
            if let Some(geometry) = map.layer_geometry(surface) {
                emit!(SceneItem::Layer {
                    surface: surface.clone(),
                    origin: geometry.loc,
                });
            }
        }
    }
    for item in state
        .unmanaged
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, entry)| entry.below)
        .map(|(index, _)| SceneItem::Unmanaged(index))
    {
        emit!(item);
    }
    None
}

/// Every scene owner in front-to-back order, for painting. Pointer hit-testing uses
/// `walk_front_to_back` instead, so it never builds this list.
pub(crate) fn front_to_back(state: &State) -> Vec<SceneItem> {
    let mut out = Vec::new();
    walk_front_to_back::<()>(state, |item| {
        out.push(item);
        None
    });
    out
}

/// Front-to-back order for one output, used by the DRM presentation gate.
#[cfg(feature = "drm")]
pub(crate) fn front_to_back_on(state: &State, output: &Output) -> Vec<SceneItem> {
    let mut out = Vec::new();
    walk_front_to_back_on::<()>(state, output, |item| {
        out.push(item);
        None
    });
    out
}

/// The first managed owner on `output` when it is fullscreen, plus whether anything at all is
/// painted above it. Overlay layers, unmanaged menus and tooltips, and popup trees all count: a
/// fullscreen window on another connector is invisible here, so it cannot make this output
/// eligible. Owned here because stack order is this module's contract.
#[cfg(feature = "drm")]
pub(crate) struct FullscreenTop<'a> {
    pub id: WindowId,
    pub window: &'a Managed,
    pub occluded: bool,
}

#[cfg(feature = "drm")]
pub(crate) fn fullscreen_top_on<'a>(
    state: &'a State,
    output: &Output,
) -> Option<FullscreenTop<'a>> {
    let mut above = false;
    for item in front_to_back_on(state, output) {
        match item {
            SceneItem::Managed(id) => {
                let window = state.model.get(id)?;
                return (window.mode == Mode::Fullscreen).then_some(FullscreenTop {
                    id,
                    window,
                    occluded: above,
                });
            }
            _ => above = true,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::compose_front_to_back;

    #[test]
    fn scene_stack_places_docks_popups_and_layers_above_the_surfaces_they_cover() {
        let order = compose_front_to_back(
            ["overlay", "top"],
            ["dock", "menu"],
            ["popup", "managed"],
            ["bottom", "background"],
            ["desktop"],
        );
        assert_eq!(
            order,
            [
                "overlay",
                "top",
                "dock",
                "menu",
                "popup",
                "managed",
                "bottom",
                "background",
                "desktop",
            ]
        );
        let dock = order.iter().position(|owner| *owner == "dock").unwrap();
        let desktop = order.iter().position(|owner| *owner == "desktop").unwrap();
        assert!(dock < desktop, "foreground dock must receive the first hit");
        let popup = order.iter().position(|owner| *owner == "popup").unwrap();
        let managed = order.iter().position(|owner| *owner == "managed").unwrap();
        assert!(
            popup < managed,
            "popup tree must win over its managed parent"
        );
        let top = order.iter().position(|owner| *owner == "top").unwrap();
        let bottom = order.iter().position(|owner| *owner == "bottom").unwrap();
        assert!(top < bottom, "Top layer must win over Bottom layer");
    }
}
