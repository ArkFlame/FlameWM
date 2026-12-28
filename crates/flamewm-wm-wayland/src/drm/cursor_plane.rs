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
//! - [`CursorSnapshot::clipped_to`]: the pointer as one output shows it. An output the pointer never
//!   touches plans `Idle`, so a pointer move repaints only the outputs it left or entered.
//!
//! The caller (`drm/mod.rs`, see `docs/fusion/hunks/cursor-plane-hooks.md`) maps `PlaneMove`,
//! `PlaneReload` and `PlaneHide` to plane programming, and `SoftwareDamage` to a cursor-only paint.

// Module allow kept only for `DamageRects` (the `CursorPlan::SoftwareDamage` payload has no production reader yet).
#![allow(dead_code)]

use smithay::backend::renderer::utils::CommitCounter;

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
    #[cfg(test)]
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

/// Whether two rectangles share at least one pixel.
fn overlaps(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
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
    /// The path this pointer was last shown with on this output, `None` when not yet recorded (a
    /// fresh snapshot compares as if the path were unchanged). Set with [`CursorSnapshot::on_path`]
    /// when the snapshot is stored as displayed; a switch between hardware and software is not Idle.
    pub path: Option<CursorPath>,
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
            path: None,
        }
    }

    /// The same snapshot, recording the path it is shown with.
    pub fn on_path(self, path: CursorPath) -> Self {
        Self {
            path: Some(path),
            ..self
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

    /// The pointer as one output shows it: hidden unless its rectangle overlaps `output`. A pointer
    /// that never touches an output therefore plans `Idle` there, and only the outputs it left or
    /// entered see a change.
    pub fn clipped_to(&self, output: Rect) -> Self {
        let on_output = self.rect().is_some_and(|rect| overlaps(rect, output));
        Self {
            image: self.image,
            origin: self.origin,
            visible: self.visible && on_output,
            path: self.path,
        }
    }
}

/// Up to two damaged rectangles, held inline so a software pointer change allocates nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageRects {
    rects: [Rect; 2],
    len: usize,
}

impl DamageRects {
    /// One rectangle. The unused slot repeats it, so equal damage compares equal.
    pub fn one(rect: Rect) -> Self {
        Self {
            rects: [rect, rect],
            len: 1,
        }
    }

    /// Two rectangles: the old cursor area and the new one.
    pub fn two(first: Rect, second: Rect) -> Self {
        Self {
            rects: [first, second],
            len: 2,
        }
    }

    /// The damaged rectangles, in the order given.
    pub fn as_slice(&self) -> &[Rect] {
        &self.rects[..self.len]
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
    SoftwareDamage { rects: DamageRects },
}

/// Plans one pointer change. `prev` is the snapshot last shown on this output, `next` the new one.
///
/// Every plan here is cursor-only: none asks for a scene rebuild, so pointer motion (including under
/// pointer lock, where `next.visible` is false) never rebuilds the scene.
pub fn plan_update(path: CursorPath, prev: &CursorSnapshot, next: &CursorSnapshot) -> CursorPlan {
    let plan = if prev.path.is_some_and(|shown| shown != path) {
        plan_path_switch(prev, next)
    } else {
        match path {
            CursorPath::Hardware => plan_hardware(prev, next),
            CursorPath::Software => plan_software(prev, next),
        }
    };
    if crate::cursor::debug_cursor_enabled() {
        static PLAN: crate::cursor::DebugSlot = crate::cursor::DebugSlot::new();
        PLAN.emit(format!(
            "plane path={} plan={plan:?} next_origin_physical={:?} next_image_wh_scale_milli={:?} \
             next_visible={} plane_move_enabled={}",
            path.label(),
            next.origin,
            next.image
                .map(|image| (image.width, image.height, image.scale_milli)),
            next.visible,
            plane_move_enabled(),
        ));
    }
    plan
}

/// A pointer that changes between hardware and software on one output. The old representation is
/// not the new one (a plane image versus scene pixels), so an unchanged pose is not Idle here: the
/// old and new rectangles are damaged and the caller repaints through the render path, which also
/// drops the plane image it no longer needs.
fn plan_path_switch(prev: &CursorSnapshot, next: &CursorSnapshot) -> CursorPlan {
    match (prev.rect(), next.rect()) {
        (None, None) => CursorPlan::Idle,
        (Some(old), None) | (None, Some(old)) => CursorPlan::SoftwareDamage {
            rects: DamageRects::one(old),
        },
        (Some(old), Some(new)) if old == new => CursorPlan::SoftwareDamage {
            rects: DamageRects::one(new),
        },
        (Some(old), Some(new)) => CursorPlan::SoftwareDamage {
            rects: DamageRects::two(old, new),
        },
    }
}

/// Render-free hardware cursor moves are opt-in: `FLAMEWM_CURSOR_PLANE_MOVE=1` (or `on`, `true`)
/// enables them. The separate cursor commit is not yet proven on hardware.
pub fn plane_move_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        plane_move_opted_in(std::env::var("FLAMEWM_CURSOR_PLANE_MOVE").ok().as_deref())
    })
}

/// Pure form of [`plane_move_enabled`]: only the explicit on values enable the move.
pub fn plane_move_opted_in(env: Option<&str>) -> bool {
    matches!(
        env.map(|value| value.trim().to_ascii_lowercase())
            .as_deref(),
        Some("1" | "on" | "true")
    )
}

/// Everything besides the plan that must hold before a plane move may skip the scene render.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaneMoveGates {
    /// `plane_move_enabled()`: the env opt-in.
    pub enabled: bool,
    /// The output is not rotated or flipped (`Transform::Normal`).
    pub identity_transform: bool,
    /// A flip is queued on this output. A cursor commit beside it is not proven.
    pub frame_in_flight: bool,
    /// A VRR transition is pending (wanted and accepted state differ).
    pub vrr_changing: bool,
    /// The session is paused (VT away): this process holds no DRM master, so no commit may be made.
    pub paused: bool,
    /// A screencopy waits for a paint. Clearing the dirty flag on a plane move would starve it.
    pub screencopy_pending: bool,
    /// This output's pointer scale is the global scale the image was rendered at. A mixed-scale
    /// layout places the plane per output and the image per global scale, so it renders instead.
    pub scale_matches: bool,
    /// An earlier plane commit failed on this output. The render path owns the pointer from then on.
    pub failed: bool,
    /// A launch badge is drawn on the primary plane and changes every frame. Moving only the cursor plane
    /// would leave it stale, so the render path owns the frame while it shows.
    pub badge_visible: bool,
}

/// Pure decision: may this plan skip the scene render and write only the cursor plane position?
/// `false` always means the normal render path runs (and the dirty flag is left alone).
pub fn plane_move_may_bypass(gates: PlaneMoveGates, path: CursorPath, plan: &CursorPlan) -> bool {
    gates.enabled
        && matches!(path, CursorPath::Hardware)
        && matches!(plan, CursorPlan::PlaneMove { .. })
        && gates.identity_transform
        && !gates.frame_in_flight
        && !gates.vrr_changing
        && !gates.paused
        && !gates.screencopy_pending
        && gates.scale_matches
        && !gates.failed
        && !gates.badge_visible
}

#[cfg(test)]
mod plane_move_bypass_tests {
    use super::*;

    fn mv() -> CursorPlan {
        CursorPlan::PlaneMove { origin: (5, 6) }
    }

    fn open() -> PlaneMoveGates {
        PlaneMoveGates {
            enabled: true,
            identity_transform: true,
            frame_in_flight: false,
            vrr_changing: false,
            paused: false,
            screencopy_pending: false,
            scale_matches: true,
            failed: false,
            badge_visible: false,
        }
    }

    #[test]
    fn bypass_only_when_every_guard_holds() {
        assert!(plane_move_may_bypass(open(), CursorPath::Hardware, &mv()));
    }

    #[test]
    fn a_visible_launch_badge_takes_the_render_path() {
        let badge = PlaneMoveGates {
            badge_visible: true,
            ..open()
        };
        assert!(!plane_move_may_bypass(badge, CursorPath::Hardware, &mv()));
    }

    #[test]
    fn plane_move_is_opt_in() {
        assert!(!plane_move_opted_in(None));
        assert!(plane_move_opted_in(Some("1")));
        assert!(!plane_move_opted_in(Some("anything")));
        for off in ["0", " 0 ", "off", "FALSE"] {
            assert!(!plane_move_opted_in(Some(off)), "{off:?} must disable");
        }
        let gates = PlaneMoveGates {
            enabled: false,
            ..open()
        };
        assert!(!plane_move_may_bypass(gates, CursorPath::Hardware, &mv()));
    }

    #[test]
    fn software_path_never_bypasses() {
        assert!(!plane_move_may_bypass(open(), CursorPath::Software, &mv()));
    }

    #[test]
    fn only_plane_move_bypasses() {
        assert!(!plane_move_may_bypass(
            open(),
            CursorPath::Hardware,
            &CursorPlan::PlaneHide
        ));
        assert!(!plane_move_may_bypass(
            open(),
            CursorPath::Hardware,
            &CursorPlan::Idle
        ));
    }

    #[test]
    fn each_gate_falls_back_to_the_render_path() {
        let blockers: [fn(&mut PlaneMoveGates); 7] = [
            |g| g.identity_transform = false,
            |g| g.frame_in_flight = true,
            |g| g.vrr_changing = true,
            |g| g.paused = true,
            |g| g.screencopy_pending = true,
            |g| g.scale_matches = false,
            |g| g.failed = true,
        ];
        for block in blockers {
            let mut gates = open();
            block(&mut gates);
            assert!(!plane_move_may_bypass(gates, CursorPath::Hardware, &mv()));
        }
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
        (Some(old), None) => CursorPlan::SoftwareDamage {
            rects: DamageRects::one(old),
        },
        (None, Some(new)) => CursorPlan::SoftwareDamage {
            rects: DamageRects::one(new),
        },
        (Some(old), Some(new)) if old == new && prev.image == next.image => CursorPlan::Idle,
        (Some(old), Some(new)) => {
            if old == new {
                // Same area, new shape or scale: one rectangle repaints it.
                CursorPlan::SoftwareDamage {
                    rects: DamageRects::one(new),
                }
            } else {
                CursorPlan::SoftwareDamage {
                    rects: DamageRects::two(old, new),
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

/// The verdict for one pointer image. A hardware output whose cap cannot hold a non-empty image
/// falls back to software with `oversize-cursor`; an empty image is hidden anyway, so it keeps the verdict.
pub fn verdict_for_image(verdict: CursorPlaneVerdict, image: CursorImage) -> CursorPlaneVerdict {
    match verdict {
        CursorPlaneVerdict::Hardware { max_size }
            if image.width > 0 && image.height > 0 && !image_fits(image, max_size) =>
        {
            CursorPlaneVerdict::Software {
                reason: "oversize-cursor",
            }
        }
        other => other,
    }
}

/// A logical layout rectangle in physical pixels at `scale`. Each edge is rounded on its own, so
/// neighbouring outputs stay flush at fractional scales.
pub fn physical_rect(rect: Rect, scale: f64) -> Rect {
    let edge = |logical: i32| (f64::from(logical) * scale).round() as i32;
    let x0 = edge(rect.x);
    let y0 = edge(rect.y);
    Rect {
        x: x0,
        y: y0,
        w: edge(rect.x + rect.w) - x0,
        h: edge(rect.y + rect.h) - y0,
    }
}

/// Output-local physical top-left for a pointer origin given in global physical pixels. The origin is
/// taken back to layout (logical) units at `global_scale`, the scale it was produced at, then placed
/// at `output_scale` relative to the output's logical origin. Equal scales reduce to a plain offset.
/// A non-positive scale returns the origin unchanged.
pub fn output_local_origin(
    origin: (i32, i32),
    global_scale: f64,
    output: Rect,
    output_scale: f64,
) -> (i32, i32) {
    if global_scale <= 0.0 || output_scale <= 0.0 {
        return origin;
    }
    let local = |global: i32, output_origin: i32| {
        ((f64::from(global) / global_scale - f64::from(output_origin)) * output_scale).round()
            as i32
    };
    (local(origin.0, output.x), local(origin.1, output.y))
}

/// Revision of the cursor image for a client cursor surface. Its protocol id and the commit counter of
/// every element it renders (the surface and its subsurfaces) form the identity: a same-size commit
/// with new pixels, or a different surface, gets a new revision. Revisions start at 1 and never set the
/// top bit, which the caller reserves for named shapes. An unchanged identity returns the same value.
pub fn surface_revision(protocol_id: u32, commits: impl Iterator<Item = CommitCounter>) -> u64 {
    static STATE: std::sync::Mutex<SurfaceRevisions> = std::sync::Mutex::new(SurfaceRevisions {
        protocol_id: None,
        commits: Vec::new(),
        scratch: Vec::new(),
        revision: 0,
    });
    let mut guard = STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let state = &mut *guard;
    let mut changed = state.protocol_id != Some(protocol_id);
    state.scratch.clear();
    for commit in commits {
        changed |= state.commits.get(state.scratch.len()) != Some(&commit);
        state.scratch.push(commit);
    }
    changed |= state.scratch.len() != state.commits.len();
    if changed {
        std::mem::swap(&mut state.commits, &mut state.scratch);
        state.protocol_id = Some(protocol_id);
        state.revision = (state.revision + 1) & (u64::MAX >> 1);
    }
    state.revision
}

/// The single-slot memory behind [`surface_revision`]: the surface last seen and the commits it rendered.
struct SurfaceRevisions {
    protocol_id: Option<u32>,
    commits: Vec<CommitCounter>,
    scratch: Vec<CommitCounter>,
    revision: u64,
}

/// (output, reason) pairs already written to the log, so a pair that repeats every frame is printed once.
/// Keyed per output: the same reason on a second output still gets its own line.
static LOGGED_REASONS: std::sync::Mutex<Vec<(String, &'static str)>> =
    std::sync::Mutex::new(Vec::new());

/// Prints `reason` for `output` on first sight and returns `true`; later calls for the same pair are silent.
pub fn log_software_reason_once(output: &str, reason: &'static str) -> bool {
    let Ok(mut seen) = LOGGED_REASONS.lock() else {
        return false;
    };
    if seen.iter().any(|(o, r)| o == output && *r == reason) {
        return false;
    }
    seen.push((output.to_owned(), reason));
    flamewm_api::diag_eprintln!("flamewm-wayland: cursor output={output} software reason={reason}");
    true
}

/// One-shot log for a failed opt-in `move_cursor_plane` call. The pass falls back to the render path.
static PLANE_MOVE_ERROR_LOGGED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Logs the first `move_cursor_plane` error only, process-wide. Returns `true` when it logged.
pub fn log_plane_move_error_once(output: &str, error: &dyn std::fmt::Display) -> bool {
    if PLANE_MOVE_ERROR_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: cursor output={output} plane-move error={error}; using render path"
    );
    true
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
    fn oversize_image_falls_back_to_software() {
        let hw = CursorPlaneVerdict::Hardware {
            max_size: (256, 256),
        };
        let big = CursorImage {
            id: 4,
            width: 512,
            height: 24,
            scale_milli: 1000,
        };
        assert_eq!(
            verdict_for_image(hw, big),
            CursorPlaneVerdict::Software {
                reason: "oversize-cursor"
            }
        );
        assert_eq!(verdict_for_image(hw, image(1)), hw);
        let empty = CursorImage {
            width: 0,
            ..image(5)
        };
        assert_eq!(verdict_for_image(hw, empty), hw);
        let sw = CursorPlaneVerdict::Software {
            reason: "no-cursor-plane",
        };
        assert_eq!(verdict_for_image(sw, big), sw);
    }

    #[test]
    fn software_reason_is_logged_once_per_output_and_reason() {
        assert!(log_software_reason_once(
            "test-once-a",
            "oversize-cursor-test"
        ));
        assert!(!log_software_reason_once(
            "test-once-a",
            "oversize-cursor-test"
        ));
        assert!(log_software_reason_once("test-once-a", "other-reason-test"));
        // Same reason on another output is a distinct pair and must log.
        assert!(log_software_reason_once(
            "test-once-b",
            "oversize-cursor-test"
        ));
        assert!(!log_software_reason_once(
            "test-once-b",
            "oversize-cursor-test"
        ));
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
                rects: DamageRects::two(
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
                ),
            }
        );
        let CursorPlan::SoftwareDamage { rects } = plan else {
            panic!("expected damage")
        };
        let total: i64 = rects
            .as_slice()
            .iter()
            .map(|r| i64::from(r.w) * i64::from(r.h))
            .sum();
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
                rects: DamageRects::one(Rect {
                    x: 10,
                    y: 10,
                    w: 24,
                    h: 24
                })
            }
        );
    }

    #[test]
    fn software_hide_and_show_damage_one_rect() {
        let shown = CursorSnapshot::new(Some(image(1)), (10, 10), true, false);
        let hidden = CursorSnapshot::new(None, (10, 10), true, false);
        let one = DamageRects::one(Rect {
            x: 10,
            y: 10,
            w: 24,
            h: 24,
        });
        assert_eq!(
            plan_update(CursorPath::Software, &shown, &hidden),
            CursorPlan::SoftwareDamage { rects: one }
        );
        assert_eq!(
            plan_update(CursorPath::Software, &hidden, &shown),
            CursorPlan::SoftwareDamage { rects: one }
        );
        assert_eq!(
            plan_update(CursorPath::Software, &hidden, &hidden),
            CursorPlan::Idle
        );
    }

    #[test]
    fn pointer_moving_on_one_output_leaves_the_other_idle() {
        let output_a = Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        };
        let output_b = Rect {
            x: 100,
            y: 0,
            w: 100,
            h: 100,
        };
        let before = CursorSnapshot::new(Some(image(1)), (10, 10), true, false);
        let after = CursorSnapshot::new(Some(image(1)), (20, 10), true, false);
        for path in [CursorPath::Hardware, CursorPath::Software] {
            assert_eq!(
                plan_update(
                    path,
                    &before.clipped_to(output_b),
                    &after.clipped_to(output_b)
                ),
                CursorPlan::Idle,
                "output B never shows the pointer"
            );
            assert_ne!(
                plan_update(
                    path,
                    &before.clipped_to(output_a),
                    &after.clipped_to(output_a)
                ),
                CursorPlan::Idle,
                "output A shows the move"
            );
        }
    }

    #[test]
    fn crossing_an_output_edge_hides_on_the_left_and_moves_on_the_entered() {
        let output_a = Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        };
        let output_b = Rect {
            x: 100,
            y: 0,
            w: 100,
            h: 100,
        };
        // Before: x=80 covers 80..104, on A and on B. After: x=110 covers 110..134, on B only.
        let before = CursorSnapshot::new(Some(image(1)), (80, 10), true, false);
        let after = CursorSnapshot::new(Some(image(1)), (110, 10), true, false);
        assert_eq!(
            plan_update(
                CursorPath::Hardware,
                &before.clipped_to(output_a),
                &after.clipped_to(output_a)
            ),
            CursorPlan::PlaneHide
        );
        assert_eq!(
            plan_update(
                CursorPath::Hardware,
                &before.clipped_to(output_b),
                &after.clipped_to(output_b)
            ),
            CursorPlan::PlaneMove { origin: (110, 10) }
        );
        assert_eq!(
            plan_update(
                CursorPath::Software,
                &before.clipped_to(output_a),
                &after.clipped_to(output_a)
            ),
            CursorPlan::SoftwareDamage {
                rects: DamageRects::one(Rect {
                    x: 80,
                    y: 10,
                    w: 24,
                    h: 24
                })
            }
        );
    }

    #[test]
    fn clipped_snapshot_is_hidden_off_the_output_and_keeps_its_image() {
        let output = Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        };
        let far = CursorSnapshot::new(Some(image(1)), (500, 500), true, false);
        let clipped = far.clipped_to(output);
        assert!(!clipped.visible);
        assert_eq!(clipped.rect(), None);
        assert_eq!(clipped.image, far.image);
        let near = CursorSnapshot::new(Some(image(1)), (90, 90), true, false);
        assert!(
            near.clipped_to(output).visible,
            "24px cursor overlaps the corner"
        );
    }

    #[test]
    fn damage_rects_hold_one_or_two_inline() {
        let r = Rect {
            x: 1,
            y: 2,
            w: 3,
            h: 4,
        };
        assert_eq!(DamageRects::one(r).as_slice(), &[r]);
        assert_eq!(DamageRects::two(r, r).as_slice().len(), 2);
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

    #[test]
    fn path_switch_is_never_idle_even_at_the_same_pose() {
        let shown = CursorSnapshot::new(Some(image(1)), (10, 10), true, false)
            .on_path(CursorPath::Hardware);
        let same_pose_software = CursorSnapshot::new(Some(image(1)), (10, 10), true, false);
        let plan = plan_update(CursorPath::Software, &shown, &same_pose_software);
        assert_eq!(
            plan,
            CursorPlan::SoftwareDamage {
                rects: DamageRects::one(Rect {
                    x: 10,
                    y: 10,
                    w: 24,
                    h: 24
                })
            }
        );
        let back = CursorSnapshot::new(Some(image(1)), (10, 10), true, false)
            .on_path(CursorPath::Software);
        assert_ne!(
            plan_update(
                CursorPath::Hardware,
                &back,
                &CursorSnapshot::new(Some(image(1)), (10, 10), true, false)
            ),
            CursorPlan::Idle
        );
    }

    #[test]
    fn path_switch_with_nothing_shown_stays_idle_and_unrecorded_path_is_unchanged() {
        let hidden = CursorSnapshot::new(None, (10, 10), true, false).on_path(CursorPath::Hardware);
        let hidden_next = CursorSnapshot::new(None, (10, 10), true, false);
        assert_eq!(
            plan_update(CursorPath::Software, &hidden, &hidden_next),
            CursorPlan::Idle
        );
        let fresh = CursorSnapshot::new(Some(image(1)), (10, 10), true, false);
        assert_eq!(
            plan_update(CursorPath::Hardware, &fresh, &fresh),
            CursorPlan::Idle
        );
    }

    #[test]
    fn physical_rect_scales_edges_and_stays_flush() {
        let secondary = Rect {
            x: 1920,
            y: 0,
            w: 1280,
            h: 1024,
        };
        assert_eq!(
            physical_rect(secondary, 1.25),
            Rect {
                x: 2400,
                y: 0,
                w: 1600,
                h: 1280
            }
        );
        let left = Rect {
            x: 0,
            y: 0,
            w: 1001,
            h: 10,
        };
        let right_start = physical_rect(left, 1.5).x + physical_rect(left, 1.5).w;
        assert_eq!(right_start, physical_rect(Rect { x: 1001, ..left }, 1.5).x);
    }

    #[test]
    fn output_local_origin_subtracts_the_output_and_rescales() {
        let secondary = Rect {
            x: 1920,
            y: 0,
            w: 1280,
            h: 1024,
        };
        // Global physical (2500, 100) at scale 1.25 is logical (2000, 80): 80 logical past the
        // secondary origin on x, 80 on y (the secondary sits at y=0).
        assert_eq!(
            output_local_origin((2500, 100), 1.25, secondary, 1.0),
            (80, 80)
        );
        assert_eq!(
            output_local_origin((2500, 100), 1.25, secondary, 1.25),
            (100, 100)
        );
        // Equal scales reduce to a plain offset, and a degenerate scale is passed through.
        let origin_out = Rect {
            x: 10,
            y: 5,
            w: 1,
            h: 1,
        };
        assert_eq!(
            output_local_origin((30, 40), 1.0, origin_out, 1.0),
            (20, 35)
        );
        assert_eq!(output_local_origin((30, 40), 0.0, secondary, 1.0), (30, 40));
    }

    #[test]
    fn surface_revision_changes_only_with_identity_or_commit() {
        let a = surface_revision(9001, [CommitCounter::from(1usize)].into_iter());
        let same = surface_revision(9001, [CommitCounter::from(1usize)].into_iter());
        assert_eq!(a, same);
        let recommitted = surface_revision(9001, [CommitCounter::from(2usize)].into_iter());
        assert_ne!(a, recommitted, "same surface, new commit is a new image");
        let subsurface = surface_revision(
            9001,
            [CommitCounter::from(2usize), CommitCounter::from(0usize)].into_iter(),
        );
        assert_ne!(
            recommitted, subsurface,
            "an added subsurface element changes the image"
        );
        let other = surface_revision(9002, [CommitCounter::from(2usize)].into_iter());
        assert_ne!(subsurface, other, "another surface is a new image");
        assert_eq!(a & (1 << 63), 0, "top bit is reserved for named shapes");
    }
}
