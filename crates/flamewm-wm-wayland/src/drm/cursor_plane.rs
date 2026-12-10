//! Hardware cursor plane fast path: pure decisions, no DRM or GL state.
//!
//! Smithay's `DrmCompositor` already puts `Kind::Cursor` elements on the cursor plane when they fit
//! (`third_party/smithay/src/backend/drm/compositor/mod.rs`, cursor assignment: kind, size against
//! `DrmDevice::cursor_size`, plane size hints, and no re-render while id, commit and size hold). This
//! module answers the compositor-side questions around it:
//!
//! - [`probe_verdict`]: can this output scan the pointer out on a plane at all, and up to what size?
//! - [`plan_update`]: for one pointer change, is it a plane move, an image reload, a hide, or a
//!   software damage pair? A plane move never composes game pixels and never asks for a scene rebuild.
//!
//! The caller (`drm/mod.rs`, see `docs/fusion/hunks/cursor-plane-hooks.md`) maps `PlaneMove`,
//! `PlaneReload` and `PlaneHide` to plane programming, and `SoftwareDamage` to a cursor-only paint.

#![allow(dead_code)] // `image_fits` and `Rect::union` have no caller yet; the rest is wired in drm/mod.rs.

use crate::cursor::CursorPath;

/// `DRM_FORMAT_ARGB8888` (`'AR24'`). Cursor planes take ARGB, so the pointer image must be ARGB too.
pub const DRM_FORMAT_ARGB8888: u32 = u32::from_le_bytes(*b"AR24");

/// Axis-aligned rectangle in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    /// Smallest rectangle holding both. An empty side is ignored.
    pub fn union(self, other: Rect) -> Rect {
        if self.w <= 0 || self.h <= 0 {
            return other;
        }
        if other.w <= 0 || other.h <= 0 {
            return self;
        }
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (self.x + self.w).max(other.x + other.w);
        let y1 = (self.y + self.h).max(other.y + other.h);
        Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }
}

/// What the DRM probe read for one output's CRTC. Filled from `PlaneInfo` (`formats`, `size_hints`)
/// and `DrmDevice::cursor_size()`; see the hook doc.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorPlaneProbe {
    /// `planes().cursor` is non-empty for this CRTC.
    pub plane_present: bool,
    /// Format codes the cursor plane accepts (`PlaneInfo::formats`, as `u32` fourcc).
    pub formats: Vec<u32>,
    /// Device cursor size (`DrmDevice::cursor_size`), the hard cap on any cursor element.
    pub device_cursor_size: (u32, u32),
}

/// Result of the probe for one output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorPlaneVerdict {
    /// The plane takes ARGB images up to `max_size` physical pixels.
    Hardware { max_size: (u32, u32) },
    /// Draw the pointer in the scene. `reason` goes to the startup log.
    Software { reason: &'static str },
}

/// Decides hardware or software for an output from its probe. Software is always the safe answer.
pub fn probe_verdict(probe: &CursorPlaneProbe) -> CursorPlaneVerdict {
    if !probe.plane_present {
        return CursorPlaneVerdict::Software {
            reason: "no-cursor-plane",
        };
    }
    if !probe.formats.contains(&DRM_FORMAT_ARGB8888) {
        return CursorPlaneVerdict::Software {
            reason: "no-argb8888",
        };
    }
    let (w, h) = probe.device_cursor_size;
    if w == 0 || h == 0 {
        return CursorPlaneVerdict::Software {
            reason: "no-cursor-size",
        };
    }
    CursorPlaneVerdict::Hardware { max_size: (w, h) }
}

/// Picks the pointer path for an output. `FLAMEWM_CURSOR=software` always wins. `hardware` and unset
/// both use the plane when the probe allows it, and fall back to software otherwise (a plane-less
/// output cannot honour `hardware`).
pub fn path_for(
    override_value: Option<&str>,
    verdict: CursorPlaneVerdict,
) -> (CursorPath, &'static str) {
    let forced = override_value.map(|value| value.trim().to_ascii_lowercase());
    match (forced.as_deref(), verdict) {
        (Some("software"), _) => (CursorPath::Software, "env-override"),
        (_, CursorPlaneVerdict::Hardware { .. }) => (CursorPath::Hardware, "cursor-plane"),
        (_, CursorPlaneVerdict::Software { reason }) => (CursorPath::Software, reason),
    }
}

/// One pointer image as the compositor holds it. A change in any field is a new image: `scale_milli`
/// is part of the identity because the rendered buffer depends on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorImage {
    /// Identity of the shape (client surface or theme shape id, bumped when the content changes).
    pub id: u64,
    pub width: i32,
    pub height: i32,
    /// Output scale times 1000 (1.25 is 1250).
    pub scale_milli: u32,
}

/// The pointer as it should appear on one output after a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorSnapshot {
    /// `None` when the pointer has no image (hidden by the client, or not on this output).
    pub image: Option<CursorImage>,
    /// Physical top-left of the image, from `cursor::cursor_origin`.
    pub origin: (i32, i32),
    /// Whether the compositor should show the image at all. Build it with [`CursorSnapshot::new`].
    pub visible: bool,
}

impl CursorSnapshot {
    /// Builds a snapshot. Under pointer lock the system cursor is hidden: the game draws its own
    /// reticle, and the locked pointer does not move on screen, so motion has nothing to show.
    pub fn new(
        image: Option<CursorImage>,
        origin: (i32, i32),
        visible: bool,
        pointer_locked: bool,
    ) -> Self {
        Self {
            image,
            origin,
            visible: visible && !pointer_locked && image.is_some(),
        }
    }

    /// The rectangle this cursor covers when shown, `None` when hidden.
    pub fn rect(&self) -> Option<Rect> {
        if !self.visible {
            return None;
        }
        self.image.map(|image| Rect {
            x: self.origin.0,
            y: self.origin.1,
            w: image.width,
            h: image.height,
        })
    }
}

/// What the compositor must do for one pointer change on one output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CursorPlan {
    /// Nothing changed on screen. No plane write, no damage.
    Idle,
    /// Hardware: write the plane position. No scene pixels are composed.
    PlaneMove { origin: (i32, i32) },
    /// Hardware: upload a new image (shape, scale or visibility changed) and place it.
    PlaneReload {
        image: CursorImage,
        origin: (i32, i32),
    },
    /// Hardware: turn the plane off.
    PlaneHide,
    /// Software: repaint these physical rectangles (the old and new cursor areas) and nothing else.
    /// At most two rectangles.
    SoftwareDamage { rects: Vec<Rect> },
}

/// Plans one pointer change. `prev` is the snapshot last shown on this output, `next` the new one.
///
/// Every plan here is cursor-only: none asks for a scene rebuild, so pointer motion (including under
/// pointer lock, where `next.visible` is false) never rebuilds the scene.
pub fn plan_update(path: CursorPath, prev: &CursorSnapshot, next: &CursorSnapshot) -> CursorPlan {
    match path {
        CursorPath::Hardware => plan_hardware(prev, next),
        CursorPath::Software => plan_software(prev, next),
    }
}

fn plan_hardware(prev: &CursorSnapshot, next: &CursorSnapshot) -> CursorPlan {
    let next_shown = next.rect().is_some();
    let prev_shown = prev.rect().is_some();
    match (prev_shown, next_shown, next.image) {
        (false, false, _) => CursorPlan::Idle,
        (true, false, _) => CursorPlan::PlaneHide,
        (_, true, Some(image)) => {
            if !prev_shown || prev.image != Some(image) {
                CursorPlan::PlaneReload {
                    image,
                    origin: next.origin,
                }
            } else if prev.origin != next.origin {
                CursorPlan::PlaneMove {
                    origin: next.origin,
                }
            } else {
                CursorPlan::Idle
            }
        }
        (_, true, None) => CursorPlan::Idle, // unreachable: rect() requires an image
    }
}

fn plan_software(prev: &CursorSnapshot, next: &CursorSnapshot) -> CursorPlan {
    match (prev.rect(), next.rect()) {
        (None, None) => CursorPlan::Idle,
        (Some(old), None) => CursorPlan::SoftwareDamage { rects: vec![old] },
        (None, Some(new)) => CursorPlan::SoftwareDamage { rects: vec![new] },
        (Some(old), Some(new)) if old == new && prev.image == next.image => CursorPlan::Idle,
        (Some(old), Some(new)) => {
            if old == new {
                // Same area, new shape or scale: one rectangle repaints it.
                CursorPlan::SoftwareDamage { rects: vec![new] }
            } else {
                CursorPlan::SoftwareDamage {
                    rects: vec![old, new],
                }
            }
        }
    }
}

/// Whether a pointer image fits the probed plane. `false` means the caller must use software for
/// this image even on a hardware output (for example a 512-pixel client cursor on a 256-pixel plane).
pub fn image_fits(image: CursorImage, max_size: (u32, u32)) -> bool {
    image.width > 0
        && image.height > 0
        && i64::from(image.width) <= i64::from(max_size.0)
        && i64::from(image.height) <= i64::from(max_size.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(id: u64) -> CursorImage {
        CursorImage {
            id,
            width: 24,
            height: 24,
            scale_milli: 1000,
        }
    }

    fn probe(plane_present: bool, formats: Vec<u32>, size: (u32, u32)) -> CursorPlaneProbe {
        CursorPlaneProbe {
            plane_present,
            formats,
            device_cursor_size: size,
        }
    }

    #[test]
    fn no_plane_or_no_argb_means_software() {
        assert_eq!(
            probe_verdict(&probe(false, vec![DRM_FORMAT_ARGB8888], (64, 64))),
            CursorPlaneVerdict::Software {
                reason: "no-cursor-plane"
            }
        );
        assert_eq!(
            probe_verdict(&probe(true, vec![u32::from_le_bytes(*b"XR24")], (64, 64))),
            CursorPlaneVerdict::Software {
                reason: "no-argb8888"
            }
        );
        assert_eq!(
            probe_verdict(&probe(true, vec![DRM_FORMAT_ARGB8888], (0, 64))),
            CursorPlaneVerdict::Software {
                reason: "no-cursor-size"
            }
        );
    }

    #[test]
    fn argb_plane_reports_its_size_cap() {
        assert_eq!(
            probe_verdict(&probe(true, vec![DRM_FORMAT_ARGB8888], (256, 256))),
            CursorPlaneVerdict::Hardware {
                max_size: (256, 256)
            }
        );
    }

    #[test]
    fn argb_fourcc_is_ar24() {
        assert_eq!(DRM_FORMAT_ARGB8888, 0x3432_5241);
    }

    #[test]
    fn env_override_and_plane_pick_the_path() {
        let hw = CursorPlaneVerdict::Hardware { max_size: (64, 64) };
        let sw = CursorPlaneVerdict::Software {
            reason: "no-cursor-plane",
        };
        assert_eq!(path_for(None, hw), (CursorPath::Hardware, "cursor-plane"));
        assert_eq!(
            path_for(Some("hardware"), sw),
            (CursorPath::Software, "no-cursor-plane")
        );
        assert_eq!(
            path_for(Some(" SOFTWARE "), hw),
            (CursorPath::Software, "env-override")
        );
    }

    #[test]
    fn image_size_is_checked_against_the_plane_cap() {
        assert!(image_fits(image(1), (64, 64)));
        let big = CursorImage {
            id: 2,
            width: 512,
            height: 24,
            scale_milli: 1000,
        };
        assert!(!image_fits(big, (256, 256)));
        let empty = CursorImage {
            id: 3,
            width: 0,
            height: 24,
            scale_milli: 1000,
        };
        assert!(!image_fits(empty, (256, 256)));
    }

    #[test]
    fn hardware_motion_is_a_plane_move_with_no_scene_work() {
        let a = CursorSnapshot::new(Some(image(1)), (10, 10), true, false);
        let b = CursorSnapshot::new(Some(image(1)), (14, 12), true, false);
        assert_eq!(
            plan_update(CursorPath::Hardware, &a, &b),
            CursorPlan::PlaneMove { origin: (14, 12) }
        );
    }

    #[test]
    fn hardware_same_pose_is_idle() {
        let a = CursorSnapshot::new(Some(image(1)), (10, 10), true, false);
        assert_eq!(plan_update(CursorPath::Hardware, &a, &a), CursorPlan::Idle);
    }

    #[test]
    fn shape_or_scale_change_reloads_the_plane_image() {
        let a = CursorSnapshot::new(Some(image(1)), (10, 10), true, false);
        let shape = CursorSnapshot::new(Some(image(2)), (10, 10), true, false);
        let scale = CursorSnapshot::new(
            Some(CursorImage {
                scale_milli: 1250,
                ..image(1)
            }),
            (10, 10),
            true,
            false,
        );
        assert_eq!(
            plan_update(CursorPath::Hardware, &a, &shape),
            CursorPlan::PlaneReload {
                image: image(2),
                origin: (10, 10)
            }
        );
        assert_eq!(
            plan_update(CursorPath::Hardware, &a, &scale),
            CursorPlan::PlaneReload {
                image: CursorImage {
                    scale_milli: 1250,
                    ..image(1)
                },
                origin: (10, 10)
            }
        );
    }

    #[test]
    fn hide_and_show_toggle_the_plane() {
        let shown = CursorSnapshot::new(Some(image(1)), (10, 10), true, false);
        let hidden = CursorSnapshot::new(Some(image(1)), (10, 10), false, false);
        assert_eq!(
            plan_update(CursorPath::Hardware, &shown, &hidden),
            CursorPlan::PlaneHide
        );
        assert_eq!(
            plan_update(CursorPath::Hardware, &hidden, &shown),
            CursorPlan::PlaneReload {
                image: image(1),
                origin: (10, 10)
            }
        );
        assert_eq!(
            plan_update(CursorPath::Hardware, &hidden, &hidden),
            CursorPlan::Idle
        );
    }

    #[test]
    fn pointer_lock_motion_never_moves_or_damages_the_cursor() {
        let locked_a = CursorSnapshot::new(Some(image(1)), (100, 100), true, true);
        let locked_b = CursorSnapshot::new(Some(image(1)), (180, 40), true, true);
        assert!(!locked_b.visible);
        assert_eq!(
            plan_update(CursorPath::Hardware, &locked_a, &locked_b),
            CursorPlan::Idle
        );
        assert_eq!(
            plan_update(CursorPath::Software, &locked_a, &locked_b),
            CursorPlan::Idle
        );
    }

    #[test]
    fn leaving_pointer_lock_shows_the_cursor_once() {
        let locked = CursorSnapshot::new(Some(image(1)), (100, 100), true, true);
        let free = CursorSnapshot::new(Some(image(1)), (100, 100), true, false);
        assert_eq!(
            plan_update(CursorPath::Hardware, &locked, &free),
            CursorPlan::PlaneReload {
                image: image(1),
                origin: (100, 100)
            }
        );
    }

    #[test]
    fn software_motion_damages_only_old_and_new_cursor_rects() {
        let a = CursorSnapshot::new(Some(image(1)), (10, 10), true, false);
        let b = CursorSnapshot::new(Some(image(1)), (20, 10), true, false);
        let plan = plan_update(CursorPath::Software, &a, &b);
        assert_eq!(
            plan,
            CursorPlan::SoftwareDamage {
                rects: vec![
                    Rect {
                        x: 10,
                        y: 10,
                        w: 24,
                        h: 24
                    },
                    Rect {
                        x: 20,
                        y: 10,
                        w: 24,
                        h: 24
                    },
                ],
            }
        );
        let CursorPlan::SoftwareDamage { rects } = plan else {
            panic!("expected damage")
        };
        let total: i64 = rects.iter().map(|r| i64::from(r.w) * i64::from(r.h)).sum();
        assert_eq!(
            total,
            2 * 24 * 24,
            "damage is two cursor areas, never the output"
        );
    }

    #[test]
    fn software_same_area_shape_change_is_one_rect() {
        let a = CursorSnapshot::new(Some(image(1)), (10, 10), true, false);
        let b = CursorSnapshot::new(Some(image(2)), (10, 10), true, false);
        assert_eq!(
            plan_update(CursorPath::Software, &a, &b),
            CursorPlan::SoftwareDamage {
                rects: vec![Rect {
                    x: 10,
                    y: 10,
                    w: 24,
                    h: 24
                }]
            }
        );
    }

    #[test]
    fn software_hide_and_show_damage_one_rect() {
        let shown = CursorSnapshot::new(Some(image(1)), (10, 10), true, false);
        let hidden = CursorSnapshot::new(None, (10, 10), true, false);
        assert_eq!(
            plan_update(CursorPath::Software, &shown, &hidden),
            CursorPlan::SoftwareDamage {
                rects: vec![Rect {
                    x: 10,
                    y: 10,
                    w: 24,
                    h: 24
                }]
            }
        );
        assert_eq!(
            plan_update(CursorPath::Software, &hidden, &shown),
            CursorPlan::SoftwareDamage {
                rects: vec![Rect {
                    x: 10,
                    y: 10,
                    w: 24,
                    h: 24
                }]
            }
        );
        assert_eq!(
            plan_update(CursorPath::Software, &hidden, &hidden),
            CursorPlan::Idle
        );
    }

    #[test]
    fn rect_union_covers_both_and_ignores_empty() {
        let a = Rect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
        };
        let b = Rect {
            x: 5,
            y: 5,
            w: 10,
            h: 10,
        };
        assert_eq!(
            a.union(b),
            Rect {
                x: 0,
                y: 0,
                w: 15,
                h: 15
            }
        );
        let empty = Rect {
            x: 99,
            y: 99,
            w: 0,
            h: 0,
        };
        assert_eq!(a.union(empty), a);
        assert_eq!(empty.union(b), b);
    }
}
