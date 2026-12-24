//! Canonical typed presentation mapping for one (surface, output).
//!
//! Spaces, in forward order:
//! - [`BufferPx`]: raw buffer pixels as committed.
//! - [`SurfaceLogical`]: the `wl_surface` space. Buffer scale and buffer transform are applied, the
//!   same way smithay's `Size<Buffer>::to_logical` and `Point<Buffer>::to_logical` apply them
//!   (integer-divided size, inverse transform for points). The viewport `src` crops in this space.
//! - [`ClientUnits`]: the space clients address (surface-local positions, lock cursor hints, X11
//!   pixels). The viewport `dst` (default: surface size over client scale) and the subsurface offset
//!   land here, matching smithay's `SurfaceView` (`rect_to_global` and `scale`).
//! - [`GlobalLogical`]: the compositor's global logical plane. A [`Placement`] maps client units
//!   here: origin plus a per-axis stretch for a scaled fullscreen client. Normal windows use 1.
//! - [`OutputLocal`]: logical coordinates relative to the output's origin (the origin may be
//!   negative, and outputs may sit at any position).
//! - [`OutputPhysical`]: device pixels of the panel, after the output scale and output transform.
//!
//! [`Presentation::forward`] is the one composed map used for draw, damage and cursor placement.
//! [`Presentation::inverse`] is its exact inverse, composed from the per-step inverses, and
//! [`Presentation::pick`] is the input path (global point to surface point, `None` in letterbox bars).
//! Every value is validated once at build time: finite, nonzero scales, positive sizes.
//! Device-pixel rounding happens in one place, [`to_device_px`] and [`to_device_rect`]:
//! round half away from zero, checked into `i32`.
//!
//! Smithay's renderer already applies the viewport crop and scale inside its surface element, so
//! the render path must pass only [`Presentation::stretch`] times the output scale on top of it.
//! Applying [`Presentation::forward`]'s full linear part again would double scale the viewport.

#![allow(dead_code)] // callers migrate in docs/fusion/hunks/g06-presentation.md

use std::marker::PhantomData;

use smithay::utils::Transform;

/// Raw buffer pixels as committed by the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferPx {}
/// The `wl_surface` coordinate space (buffer scale and transform applied).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceLogical {}
/// Client-addressed units: the viewport destination space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientUnits {}
/// The compositor's global logical plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalLogical {}
/// Logical coordinates relative to one output's origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputLocal {}
/// Device pixels on one output panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputPhysical {}

/// A point in space `S`. The space is a type parameter, so mixing spaces does not compile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point<S> {
    pub x: f64,
    pub y: f64,
    space: PhantomData<S>,
}

impl<S> Point<S> {
    pub const fn new(x: f64, y: f64) -> Self {
        Self {
            x,
            y,
            space: PhantomData,
        }
    }
}

/// A size in space `S`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size<S> {
    pub w: f64,
    pub h: f64,
    space: PhantomData<S>,
}

impl<S> Size<S> {
    pub const fn new(w: f64, h: f64) -> Self {
        Self {
            w,
            h,
            space: PhantomData,
        }
    }
}

/// A rectangle in space `S`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect<S> {
    pub loc: Point<S>,
    pub size: Size<S>,
}

/// An affine map from space `F` to space `T`: `x' = m0 x + m1 y + m2`, `y' = m3 x + m4 y + m5`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine<F, T> {
    m: [f64; 6],
    spaces: PhantomData<(F, T)>,
}

fn finite_nonzero(v: f64) -> bool {
    v.is_finite() && v != 0.0
}

fn positive(v: f64) -> bool {
    v.is_finite() && v > 0.0
}

impl<F, T> Affine<F, T> {
    /// A validated map: all six entries finite and a finite, nonzero determinant.
    pub fn new(m: [f64; 6]) -> Result<Self, &'static str> {
        if m.iter().any(|v| !v.is_finite()) {
            return Err("affine entry is not finite");
        }
        let det = m[0] * m[4] - m[1] * m[3];
        if !finite_nonzero(det) {
            return Err("affine map is singular");
        }
        Ok(Self {
            m,
            spaces: PhantomData,
        })
    }

    pub fn matrix(&self) -> [f64; 6] {
        self.m
    }

    /// True for a pure translation (linear part exactly identity). Then `apply` skips the multiplies.
    pub fn is_translation(&self) -> bool {
        self.m[0] == 1.0 && self.m[1] == 0.0 && self.m[3] == 0.0 && self.m[4] == 1.0
    }

    pub fn apply(&self, p: Point<F>) -> Point<T> {
        let m = &self.m;
        if self.is_translation() {
            return Point::new(p.x + m[2], p.y + m[5]);
        }
        Point::new(
            m[0] * p.x + m[1] * p.y + m[2],
            m[3] * p.x + m[4] * p.y + m[5],
        )
    }

    /// Composition: `self` first, then `next`.
    pub fn then<U>(self, next: Affine<T, U>) -> Affine<F, U> {
        let a = self.m;
        let b = next.m;
        Affine {
            m: [
                b[0] * a[0] + b[1] * a[3],
                b[0] * a[1] + b[1] * a[4],
                b[0] * a[2] + b[1] * a[5] + b[2],
                b[3] * a[0] + b[4] * a[3],
                b[3] * a[1] + b[4] * a[4],
                b[3] * a[2] + b[4] * a[5] + b[5],
            ],
            spaces: PhantomData,
        }
    }

    /// The exact inverse, `None`-free for every validated map (singular maps are rejected here).
    pub fn invert(&self) -> Result<Affine<T, F>, &'static str> {
        let m = self.m;
        let det = m[0] * m[4] - m[1] * m[3];
        if !finite_nonzero(det) {
            return Err("affine map is singular");
        }
        let inv = 1.0 / det;
        let a = m[4] * inv;
        let b = -m[1] * inv;
        let d = -m[3] * inv;
        let e = m[0] * inv;
        let c = -(a * m[2] + b * m[5]);
        let f = -(d * m[2] + e * m[5]);
        Affine::new([a, b, c, d, e, f])
    }
}

fn swaps_axes(t: Transform) -> bool {
    matches!(
        t,
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
    )
}

/// The affine form of smithay's `Transform::transform_point_in` for an input area of `w` x `h`.
/// Each arm mirrors the smithay arm of the same name; the tests check every arm against smithay.
fn transform_matrix(t: Transform, w: f64, h: f64) -> [f64; 6] {
    match t {
        Transform::Normal => [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        Transform::_90 => [0.0, -1.0, h, 1.0, 0.0, 0.0],
        Transform::_180 => [-1.0, 0.0, w, 0.0, -1.0, h],
        Transform::_270 => [0.0, 1.0, 0.0, -1.0, 0.0, w],
        Transform::Flipped => [-1.0, 0.0, w, 0.0, 1.0, 0.0],
        Transform::Flipped90 => [0.0, 1.0, 0.0, 1.0, 0.0, 0.0],
        Transform::Flipped180 => [1.0, 0.0, 0.0, 0.0, -1.0, h],
        Transform::Flipped270 => [0.0, -1.0, h, -1.0, 0.0, w],
    }
}

/// `k` applied after the map: every entry scales.
fn scale_after(m: [f64; 6], k: f64) -> [f64; 6] {
    [m[0] * k, m[1] * k, m[2] * k, m[3] * k, m[4] * k, m[5] * k]
}

/// `k` applied before the map: the linear part scales, the translation does not.
fn scale_before(m: [f64; 6], k: f64) -> [f64; 6] {
    [m[0] * k, m[1] * k, m[2], m[3] * k, m[4] * k, m[5]]
}

/// Committed state of one surface, as plain values (filled from smithay's renderer surface state).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceCommit {
    /// Buffer size in pixels.
    pub buffer_px: (i32, i32),
    pub buffer_scale: i32,
    pub buffer_transform: Transform,
    /// `wp_viewport` source in surface logical space; `None` for the whole surface.
    pub viewport_src: Option<Rect<SurfaceLogical>>,
    /// `wp_viewport` destination in client units; `None` for the surface size over client scale.
    pub viewport_dst: Option<Size<ClientUnits>>,
    /// Client scale (1.0 for X11 and normal Wayland clients).
    pub client_scale: f64,
    /// Subsurface offset in client units (zero for a root surface).
    pub subsurface_offset: Point<ClientUnits>,
}

/// Surface size in logical units, integer-divided by buffer scale like smithay's `to_logical`.
pub fn surface_size(commit: &SurfaceCommit) -> Result<Size<SurfaceLogical>, &'static str> {
    let (bw, bh) = commit.buffer_px;
    if bw <= 0 || bh <= 0 {
        return Err("buffer size must be positive");
    }
    if commit.buffer_scale <= 0 {
        return Err("buffer scale must be positive");
    }
    let w = bw / commit.buffer_scale;
    let h = bh / commit.buffer_scale;
    if w <= 0 || h <= 0 {
        return Err("surface size rounds to zero");
    }
    let (w, h) = if swaps_axes(commit.buffer_transform) {
        (h, w)
    } else {
        (w, h)
    };
    Ok(Size::new(f64::from(w), f64::from(h)))
}

/// Buffer pixels to surface logical units: inverse transform in buffer area, then divide by scale.
fn buffer_to_surface(
    commit: &SurfaceCommit,
) -> Result<Affine<BufferPx, SurfaceLogical>, &'static str> {
    let (bw, bh) = commit.buffer_px;
    if bw <= 0 || bh <= 0 || commit.buffer_scale <= 0 {
        return Err("buffer size and scale must be positive");
    }
    let t = transform_matrix(
        commit.buffer_transform.invert(),
        f64::from(bw),
        f64::from(bh),
    );
    Affine::new(scale_after(t, 1.0 / f64::from(commit.buffer_scale)))
}

/// Surface logical to client units: crop by the viewport source, scale to its destination, then the
/// subsurface offset. Same arithmetic as smithay's `SurfaceView::rect_to_global` and `scale`.
fn viewport_to_client(
    commit: &SurfaceCommit,
    surface: Size<SurfaceLogical>,
) -> Result<Affine<SurfaceLogical, ClientUnits>, &'static str> {
    let src = match commit.viewport_src {
        Some(src) => src,
        None => Rect {
            loc: Point::new(0.0, 0.0),
            size: Size::new(surface.w, surface.h),
        },
    };
    if !(positive(src.size.w)
        && positive(src.size.h)
        && src.loc.x.is_finite()
        && src.loc.y.is_finite())
    {
        return Err("viewport source must be finite with a positive size");
    }
    if !positive(commit.client_scale) {
        return Err("client scale must be positive");
    }
    let dst = match commit.viewport_dst {
        Some(dst) => dst,
        None => Size::new(
            checked_round(surface.w / commit.client_scale)?,
            checked_round(surface.h / commit.client_scale)?,
        ),
    };
    if !(positive(dst.w) && positive(dst.h)) {
        return Err("viewport destination must be positive");
    }
    let kx = dst.w / src.size.w;
    let ky = dst.h / src.size.h;
    let ox = commit.subsurface_offset.x;
    let oy = commit.subsurface_offset.y;
    if !(ox.is_finite() && oy.is_finite()) {
        return Err("subsurface offset is not finite");
    }
    Affine::new([kx, 0.0, -src.loc.x * kx + ox, 0.0, ky, -src.loc.y * ky + oy])
}

fn checked_round(v: f64) -> Result<f64, &'static str> {
    if v.is_finite() {
        Ok(v.round())
    } else {
        Err("size is not finite")
    }
}

/// The client's placement in global logical space: `origin` is where client (0,0) lands, `stretch`
/// per axis (1 for a normal window), and `bounds` the client area for input (`Some` for fullscreen:
/// points outside it are letterbox bars and not the client's).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    origin: Point<GlobalLogical>,
    stretch: (f64, f64),
    bounds: Option<Size<ClientUnits>>,
}

impl Placement {
    pub fn new(
        origin: Point<GlobalLogical>,
        stretch: (f64, f64),
        bounds: Option<Size<ClientUnits>>,
    ) -> Result<Self, &'static str> {
        if !(origin.x.is_finite() && origin.y.is_finite()) {
            return Err("placement origin is not finite");
        }
        if !(finite_nonzero(stretch.0) && finite_nonzero(stretch.1)) {
            return Err("placement stretch must be finite and nonzero");
        }
        if let Some(b) = bounds
            && !(positive(b.w) && positive(b.h))
        {
            return Err("placement bounds must be positive");
        }
        Ok(Self {
            origin,
            stretch,
            bounds,
        })
    }

    /// Origin of a window whose rect sits at `rect_loc` and whose window-geometry origin is
    /// `geometry_loc` inside the surface (CSD shadows; zero for X11). The geometry offset is in client
    /// units, so it scales with the stretch.
    pub fn origin_for_window(
        rect_loc: Point<GlobalLogical>,
        geometry_loc: Point<ClientUnits>,
        stretch: (f64, f64),
    ) -> Point<GlobalLogical> {
        Point::new(
            rect_loc.x - geometry_loc.x * stretch.0,
            rect_loc.y - geometry_loc.y * stretch.1,
        )
    }

    pub fn stretch(&self) -> (f64, f64) {
        self.stretch
    }

    pub fn bounds(&self) -> Option<Size<ClientUnits>> {
        self.bounds
    }

    /// Where client (0,0) lands in global logical space (the fit rect's origin for a fitted client).
    pub fn origin(&self) -> Point<GlobalLogical> {
        self.origin
    }

    /// Whether a global point is on the client, not in a letterbox bar. Unbounded placements (every
    /// 1:1 window) contain every point, so the normal path is unchanged.
    pub fn contains_global(&self, g: Point<GlobalLogical>) -> bool {
        let Some(b) = self.bounds else {
            return true;
        };
        let c = self.to_client(g);
        c.x >= 0.0 && c.y >= 0.0 && c.x < b.w && c.y < b.h
    }

    pub fn to_global(self, c: Point<ClientUnits>) -> Point<GlobalLogical> {
        Point::new(
            self.origin.x + c.x * self.stretch.0,
            self.origin.y + c.y * self.stretch.1,
        )
    }

    pub fn to_client(self, g: Point<GlobalLogical>) -> Point<ClientUnits> {
        Point::new(
            (g.x - self.origin.x) / self.stretch.0,
            (g.y - self.origin.y) / self.stretch.1,
        )
    }

    fn affine(&self) -> Result<Affine<ClientUnits, GlobalLogical>, &'static str> {
        Affine::new([
            self.stretch.0,
            0.0,
            self.origin.x,
            0.0,
            self.stretch.1,
            self.origin.y,
        ])
    }
}

/// One output: where it sits, its panel size, scale and transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OutputSpec {
    /// Global logical position of the output's top-left; may be negative.
    pub origin: Point<GlobalLogical>,
    /// Native panel size in device pixels, before the output transform.
    pub mode_px: (i32, i32),
    /// Device pixels per logical pixel.
    pub scale: f64,
    /// Output transform, applied with the same convention as buffer transforms.
    pub transform: Transform,
}

impl OutputSpec {
    /// Logical size of the output's desktop (the mode with the transform applied, over scale).
    pub fn logical_size(&self) -> Result<Size<OutputLocal>, &'static str> {
        let (w, h) = self.desktop_px()?;
        Ok(Size::new(w / self.scale, h / self.scale))
    }

    fn desktop_px(&self) -> Result<(f64, f64), &'static str> {
        let (mw, mh) = self.mode_px;
        if mw <= 0 || mh <= 0 {
            return Err("output mode must be positive");
        }
        if !positive(self.scale) {
            return Err("output scale must be finite and positive");
        }
        if !(self.origin.x.is_finite() && self.origin.y.is_finite()) {
            return Err("output origin is not finite");
        }
        let (w, h) = (f64::from(mw), f64::from(mh));
        Ok(if swaps_axes(self.transform) {
            (h, w)
        } else {
            (w, h)
        })
    }

    fn to_physical(self) -> Result<Affine<OutputLocal, OutputPhysical>, &'static str> {
        let (dw, dh) = self.desktop_px()?;
        let t = transform_matrix(self.transform, dw, dh);
        Affine::new(scale_before(t, self.scale))
    }
}

/// Device-pixel rounding: round half away from zero, checked into `i32`.
pub fn checked_i32(v: f64) -> Option<i32> {
    if !v.is_finite() {
        return None;
    }
    let r = v.round();
    if r < f64::from(i32::MIN) || r > f64::from(i32::MAX) {
        None
    } else {
        Some(r as i32)
    }
}

/// The one device-pixel rounding site for points.
pub fn to_device_px(p: Point<OutputPhysical>) -> Option<(i32, i32)> {
    Some((checked_i32(p.x)?, checked_i32(p.y)?))
}

/// Device rect `(x, y, w, h)`. Each edge is rounded once and the size is the difference of the
/// rounded edges, so rects that share an edge tile without gaps or overlaps.
pub fn to_device_rect(r: Rect<OutputPhysical>) -> Option<(i32, i32, i32, i32)> {
    let x0 = checked_i32(r.loc.x)?;
    let y0 = checked_i32(r.loc.y)?;
    let x1 = checked_i32(r.loc.x + r.size.w)?;
    let y1 = checked_i32(r.loc.y + r.size.h)?;
    let w = x1.checked_sub(x0)?;
    let h = y1.checked_sub(y0)?;
    if w < 0 || h < 0 {
        return None;
    }
    Some((x0, y0, w, h))
}

/// The composed presentation of one (surface, placement, output).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Presentation {
    /// Buffer pixels to output device pixels.
    pub buffer_forward: Affine<BufferPx, OutputPhysical>,
    /// Surface logical to output device pixels: the single forward map.
    pub forward: Affine<SurfaceLogical, OutputPhysical>,
    /// Output device pixels to surface logical: the exact inverse of `forward`.
    pub inverse: Affine<OutputPhysical, SurfaceLogical>,
    client_origin_physical: Point<OutputPhysical>,
    stretch: (f64, f64),
    bounds: Option<Size<ClientUnits>>,
    global_to_client: Affine<GlobalLogical, ClientUnits>,
    client_to_surface: Affine<ClientUnits, SurfaceLogical>,
}

impl Presentation {
    /// Build the presentation. Every input is validated; any failure is an `Err` and no partial map
    /// escapes.
    pub fn build(
        commit: &SurfaceCommit,
        placement: &Placement,
        output: &OutputSpec,
    ) -> Result<Self, &'static str> {
        let buffer_to_surface = buffer_to_surface(commit)?;
        let surface = surface_size(commit)?;
        let surface_to_client = viewport_to_client(commit, surface)?;
        let client_to_global = placement.affine()?;
        let global_to_output: Affine<GlobalLogical, OutputLocal> =
            Affine::new([1.0, 0.0, -output.origin.x, 0.0, 1.0, -output.origin.y])?;
        let output_to_physical = output.to_physical()?;

        let forward = surface_to_client
            .then(client_to_global)
            .then(global_to_output)
            .then(output_to_physical);
        let inverse = output_to_physical
            .invert()?
            .then(global_to_output.invert()?)
            .then(client_to_global.invert()?)
            .then(surface_to_client.invert()?);
        let buffer_forward = buffer_to_surface.then(forward);
        let client_origin_physical = output_to_physical
            .apply(global_to_output.apply(placement.to_global(Point::new(0.0, 0.0))));
        Ok(Self {
            buffer_forward,
            forward,
            inverse,
            client_origin_physical,
            stretch: placement.stretch(),
            bounds: placement.bounds(),
            global_to_client: client_to_global.invert()?,
            client_to_surface: surface_to_client.invert()?,
        })
    }

    /// True when the whole chain is a pure translation (no scale, no transform, no crop): the fast
    /// path. Points then pass through with one addition each.
    pub fn is_identity(&self) -> bool {
        self.forward.is_translation()
            && self.forward.matrix()[2] == 0.0
            && self.forward.matrix()[5] == 0.0
    }

    /// Per-axis stretch of the placement alone, without the viewport or the output scale. Render
    /// applies this on top of smithay's own viewport handling.
    pub fn stretch(&self) -> (f64, f64) {
        self.stretch
    }

    /// Device position where the client's (0,0) lands, for the render element's location.
    pub fn client_origin_physical(&self) -> Point<OutputPhysical> {
        self.client_origin_physical
    }

    pub fn to_output(self, p: Point<SurfaceLogical>) -> Point<OutputPhysical> {
        self.forward.apply(p)
    }

    pub fn to_surface(self, p: Point<OutputPhysical>) -> Point<SurfaceLogical> {
        self.inverse.apply(p)
    }

    /// Input path: the surface point under a global logical point. `None` when the point lies
    /// outside a bounded (fullscreen) client area, that is in letterbox bars.
    pub fn pick(&self, global: Point<GlobalLogical>) -> Option<Point<SurfaceLogical>> {
        let c = self.global_to_client.apply(global);
        if let Some(b) = self.bounds
            && !(c.x >= 0.0 && c.y >= 0.0 && c.x < b.w && c.y < b.h)
        {
            return None;
        }
        Some(self.client_to_surface.apply(c))
    }
}

/// Fullscreen aspect policy. `Stretch` fills the output on both axes, `Fit` keeps the aspect with
/// letterbox bars, `Integer` keeps the aspect at a whole-number scale and falls back to `Fit` when
/// the client is larger than the output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AspectPolicy {
    Stretch,
    Fit,
    Integer,
}

/// Result of applying an aspect policy to a client of `client` units on a target rect.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FullscreenFit {
    pub stretch: (f64, f64),
    /// Where the client area (client (0,0) to `client`) lands in global logical space.
    pub rect: Rect<GlobalLogical>,
    pub letterboxed: bool,
}

const FIT_EPSILON: f64 = 1e-9;

/// Place a client of `client` units into `target` under `policy`.
pub fn fit(
    client: Size<ClientUnits>,
    target: Rect<GlobalLogical>,
    policy: AspectPolicy,
) -> Result<FullscreenFit, &'static str> {
    if !(positive(client.w) && positive(client.h)) {
        return Err("client size must be positive");
    }
    if !(positive(target.size.w) && positive(target.size.h)) {
        return Err("target size must be positive");
    }
    if !(target.loc.x.is_finite() && target.loc.y.is_finite()) {
        return Err("target origin is not finite");
    }
    let sx = target.size.w / client.w;
    let sy = target.size.h / client.h;
    let uniform_min = sx.min(sy);
    Ok(match policy {
        AspectPolicy::Stretch => FullscreenFit {
            stretch: (sx, sy),
            rect: target,
            letterboxed: false,
        },
        AspectPolicy::Integer if uniform_min >= 1.0 => {
            fit_uniform(client, target, uniform_min.floor())
        }
        AspectPolicy::Fit | AspectPolicy::Integer => fit_uniform(client, target, uniform_min),
    })
}

fn fit_uniform(client: Size<ClientUnits>, target: Rect<GlobalLogical>, k: f64) -> FullscreenFit {
    let w = client.w * k;
    let h = client.h * k;
    let loc = Point::new(
        target.loc.x + (target.size.w - w) / 2.0,
        target.loc.y + (target.size.h - h) / 2.0,
    );
    let letterboxed = w < target.size.w - FIT_EPSILON || h < target.size.h - FIT_EPSILON;
    FullscreenFit {
        stretch: (k, k),
        rect: Rect {
            loc,
            size: Size::new(w, h),
        },
        letterboxed,
    }
}

/// `AspectPolicy::Integer` on an output with a fractional scale. The whole-number factor is taken in
/// physical pixels: a client that fits at `k` physical pixels per client pixel is drawn at exactly
/// `k`. A factor taken from logical units (the target is logical) lands between physical pixels
/// at 125% (1280x720 on 1536x864 logical would draw at 1.25x physical), which is blurred. Falls
/// back to the `Fit` factor when the client does not fit at 1x.
pub fn fit_integer_physical(
    client: Size<ClientUnits>,
    target: Rect<GlobalLogical>,
    output_scale: f64,
) -> Result<FullscreenFit, &'static str> {
    // Validates the client and target sizes and origin, the same checks every policy makes.
    fit(client, target, AspectPolicy::Fit)?;
    if !(output_scale.is_finite() && output_scale > 0.0) {
        return Err("output scale must be positive");
    }
    let physical_min =
        (target.size.w * output_scale / client.w).min(target.size.h * output_scale / client.h);
    let physical_factor = if physical_min >= 1.0 {
        physical_min.floor()
    } else {
        physical_min
    };
    Ok(fit_uniform(client, target, physical_factor / output_scale))
}

/// The placement a fullscreen fit produces: client (0,0) at the fit rect, bounded to the client.
pub fn fullscreen_placement(
    fitted: &FullscreenFit,
    client: Size<ClientUnits>,
) -> Result<Placement, &'static str> {
    Placement::new(fitted.rect.loc, fitted.stretch, Some(client))
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::utils::{Logical, Point as SPoint, Size as SSize};

    const EPS: f64 = 1e-9;

    fn close<S>(p: Point<S>, x: f64, y: f64) -> bool {
        (p.x - x).abs() < EPS && (p.y - y).abs() < EPS
    }

    fn commit(buffer: (i32, i32), scale: i32, transform: Transform) -> SurfaceCommit {
        SurfaceCommit {
            buffer_px: buffer,
            buffer_scale: scale,
            buffer_transform: transform,
            viewport_src: None,
            viewport_dst: None,
            client_scale: 1.0,
            subsurface_offset: Point::new(0.0, 0.0),
        }
    }

    fn output(
        origin: (f64, f64),
        mode: (i32, i32),
        scale: f64,
        transform: Transform,
    ) -> OutputSpec {
        OutputSpec {
            origin: Point::new(origin.0, origin.1),
            mode_px: mode,
            scale,
            transform,
        }
    }

    const ALL: [Transform; 8] = [
        Transform::Normal,
        Transform::_90,
        Transform::_180,
        Transform::_270,
        Transform::Flipped,
        Transform::Flipped90,
        Transform::Flipped180,
        Transform::Flipped270,
    ];

    #[test]
    fn transform_matrices_match_smithay_for_every_transform() {
        let (w, h) = (7.0, 5.0);
        let area: SSize<f64, Logical> = (w, h).into();
        for t in ALL {
            for &(x, y) in &[(0.0, 0.0), (1.5, 0.25), (7.0, 5.0), (3.0, 4.0), (-2.0, 9.0)] {
                let expected: SPoint<f64, Logical> = t.transform_point_in((x, y).into(), &area);
                let got = Affine::<BufferPx, BufferPx>::new(transform_matrix(t, w, h))
                    .unwrap()
                    .apply(Point::new(x, y));
                assert!(
                    close(got, expected.x, expected.y),
                    "{t:?} at ({x},{y}): got {got:?}, smithay ({}, {})",
                    expected.x,
                    expected.y
                );
            }
        }
    }

    #[test]
    fn invert_undoes_every_transform() {
        for t in ALL {
            let f = Affine::<BufferPx, BufferPx>::new(transform_matrix(t, 9.0, 4.0)).unwrap();
            let back = f.invert().unwrap().apply(f.apply(Point::new(2.5, 1.25)));
            assert!(close(back, 2.5, 1.25), "{t:?}: {back:?}");
        }
    }

    #[test]
    fn buffer_scale_and_transform_match_smithay_surface_size_and_points() {
        for t in ALL {
            let c = commit((200, 100), 2, t);
            let size = surface_size(&c).unwrap();
            // smithay: integer-divide by scale, then the inverse transform swaps for 90 degree cases.
            let halved: SSize<i32, Logical> = (100, 50).into();
            let smithay_size: SSize<i32, Logical> = t.invert().transform_size(halved);
            assert_eq!(
                (size.w as i32, size.h as i32),
                (smithay_size.w, smithay_size.h),
                "{t:?}"
            );
            let p = buffer_to_surface(&c).unwrap().apply(Point::new(10.0, 30.0));
            let area: SSize<f64, Logical> = (200.0, 100.0).into();
            let expected = t
                .invert()
                .transform_point_in(SPoint::<f64, Logical>::from((10.0, 30.0)), &area);
            assert!(close(p, expected.x / 2.0, expected.y / 2.0), "{t:?}: {p:?}");
        }
    }

    #[test]
    fn surface_size_floors_odd_buffers_like_smithay() {
        let size = surface_size(&commit((201, 101), 2, Transform::Normal)).unwrap();
        assert_eq!((size.w, size.h), (100.0, 50.0));
        let rotated = surface_size(&commit((201, 101), 2, Transform::_90)).unwrap();
        assert_eq!((rotated.w, rotated.h), (50.0, 100.0));
    }

    #[test]
    fn viewport_crop_and_default_destination() {
        let mut c = commit((200, 100), 1, Transform::Normal);
        c.viewport_src = Some(Rect {
            loc: Point::new(10.0, 0.0),
            size: Size::new(100.0, 50.0),
        });
        let surface = surface_size(&c).unwrap();
        // Default destination is the whole surface (200x100), so the 100x50 crop is scaled by 2.
        let m = viewport_to_client(&c, surface).unwrap();
        assert!(close(m.apply(Point::new(10.0, 0.0)), 0.0, 0.0));
        assert!(close(m.apply(Point::new(60.0, 25.0)), 100.0, 50.0));
    }

    #[test]
    fn viewport_destination_scales_the_crop() {
        let mut c = commit((200, 100), 1, Transform::Normal);
        c.viewport_src = Some(Rect {
            loc: Point::new(10.0, 0.0),
            size: Size::new(100.0, 50.0),
        });
        c.viewport_dst = Some(Size::new(50.0, 25.0));
        let m = viewport_to_client(&c, surface_size(&c).unwrap()).unwrap();
        assert!(close(m.apply(Point::new(60.0, 25.0)), 25.0, 12.5));
    }

    #[test]
    fn viewport_crop_without_scale_is_a_plain_shift() {
        let mut c = commit((200, 100), 1, Transform::Normal);
        c.viewport_src = Some(Rect {
            loc: Point::new(10.0, 5.0),
            size: Size::new(100.0, 50.0),
        });
        c.viewport_dst = Some(Size::new(100.0, 50.0));
        let m = viewport_to_client(&c, surface_size(&c).unwrap()).unwrap();
        assert!(close(m.apply(Point::new(60.0, 25.0)), 50.0, 20.0));
    }

    #[test]
    fn client_scale_halves_the_default_destination() {
        let mut c = commit((200, 100), 1, Transform::Normal);
        c.client_scale = 2.0;
        let m = viewport_to_client(&c, surface_size(&c).unwrap()).unwrap();
        assert!(close(m.apply(Point::new(200.0, 100.0)), 100.0, 50.0));
    }

    #[test]
    fn subsurface_offset_is_added_in_client_units() {
        let mut c = commit((100, 100), 1, Transform::Normal);
        c.subsurface_offset = Point::new(30.0, 40.0);
        let m = viewport_to_client(&c, surface_size(&c).unwrap()).unwrap();
        assert!(close(m.apply(Point::new(1.0, 2.0)), 31.0, 42.0));
    }

    /// The spec example: 800x600 client on a 1366x768 output at the origin, scaled to the full
    /// output. Centre maps to (683, 384), and the centre of the output maps back to (400, 300).
    #[test]
    fn spec_example_centre_maps_both_ways_on_first_output() {
        let c = commit((800, 600), 1, Transform::Normal);
        let target = Rect {
            loc: Point::new(0.0, 0.0),
            size: Size::new(1366.0, 768.0),
        };
        let fitted = fit(Size::new(800.0, 600.0), target, AspectPolicy::Stretch).unwrap();
        let placement = fullscreen_placement(&fitted, Size::new(800.0, 600.0)).unwrap();
        let out = output((0.0, 0.0), (1366, 768), 1.0, Transform::Normal);
        let p = Presentation::build(&c, &placement, &out).unwrap();
        assert!(close(p.to_output(Point::new(400.0, 300.0)), 683.0, 384.0));
        assert!(close(p.to_surface(Point::new(683.0, 384.0)), 400.0, 300.0));
        let picked = p.pick(Point::new(683.0, 384.0)).unwrap();
        assert!(close(picked, 400.0, 300.0));
    }

    /// The same client on a second output whose origin is x=1366.
    #[test]
    fn spec_example_second_output_origin_1366() {
        let c = commit((800, 600), 1, Transform::Normal);
        let target = Rect {
            loc: Point::new(1366.0, 0.0),
            size: Size::new(1366.0, 768.0),
        };
        let fitted = fit(Size::new(800.0, 600.0), target, AspectPolicy::Stretch).unwrap();
        let placement = fullscreen_placement(&fitted, Size::new(800.0, 600.0)).unwrap();
        let out = output((1366.0, 0.0), (1366, 768), 1.0, Transform::Normal);
        let p = Presentation::build(&c, &placement, &out).unwrap();
        assert!(close(p.to_output(Point::new(400.0, 300.0)), 683.0, 384.0));
        let global = Point::new(1366.0 + 683.0, 384.0);
        assert!(close(p.pick(global).unwrap(), 400.0, 300.0));
    }

    #[test]
    fn negative_output_origin_maps_left_of_the_desktop() {
        let c = commit((1366, 768), 1, Transform::Normal);
        let placement = Placement::new(Point::new(-1366.0, 0.0), (1.0, 1.0), None).unwrap();
        let out = output((-1366.0, 0.0), (1366, 768), 1.0, Transform::Normal);
        let p = Presentation::build(&c, &placement, &out).unwrap();
        assert!(close(p.to_output(Point::new(0.0, 0.0)), 0.0, 0.0));
        assert!(close(p.to_output(Point::new(1365.0, 767.0)), 1365.0, 767.0));
        // Global (-1, 5) is one pixel left of the output's left edge's neighbour: client x 1365.
        assert!(close(p.pick(Point::new(-1.0, 5.0)).unwrap(), 1365.0, 5.0));
    }

    #[test]
    fn fit_letterboxes_and_pick_rejects_bars() {
        let target = Rect {
            loc: Point::new(0.0, 0.0),
            size: Size::new(1366.0, 768.0),
        };
        let fitted = fit(Size::new(800.0, 600.0), target, AspectPolicy::Fit).unwrap();
        assert!(fitted.letterboxed);
        assert!((fitted.stretch.0 - 1.28).abs() < EPS);
        assert!(close(fitted.rect.loc, 171.0, 0.0));
        assert!((fitted.rect.size.w - 1024.0).abs() < EPS);
        let c = commit((800, 600), 1, Transform::Normal);
        let placement = fullscreen_placement(&fitted, Size::new(800.0, 600.0)).unwrap();
        let out = output((0.0, 0.0), (1366, 768), 1.0, Transform::Normal);
        let p = Presentation::build(&c, &placement, &out).unwrap();
        assert!(p.pick(Point::new(100.0, 384.0)).is_none(), "left bar");
        assert!(p.pick(Point::new(1300.0, 384.0)).is_none(), "right bar");
        assert!(close(
            p.pick(Point::new(683.0, 384.0)).unwrap(),
            400.0,
            300.0
        ));
    }

    #[test]
    fn integer_policy_uses_whole_scale_and_centres() {
        let target = Rect {
            loc: Point::new(0.0, 0.0),
            size: Size::new(1366.0, 768.0),
        };
        let fitted = fit(Size::new(800.0, 600.0), target, AspectPolicy::Integer).unwrap();
        assert_eq!(fitted.stretch, (1.0, 1.0));
        assert!(close(fitted.rect.loc, 283.0, 84.0));
        assert!(fitted.letterboxed);
        let big = fit(Size::new(1920.0, 1080.0), target, AspectPolicy::Integer).unwrap();
        // 1920x1080 on 1366x768: the height is the limit, 768 / 1080, below 1, so Fit.
        assert!(
            (big.stretch.0 - 768.0 / 1080.0).abs() < 1e-12,
            "falls back to Fit"
        );
        assert!(big.letterboxed);
    }

    #[test]
    fn stretch_policy_fills_the_output_on_both_axes() {
        let target = Rect {
            loc: Point::new(0.0, 0.0),
            size: Size::new(1366.0, 768.0),
        };
        let f = fit(Size::new(800.0, 600.0), target, AspectPolicy::Stretch).unwrap();
        assert!(!f.letterboxed);
        assert!((f.stretch.0 - 1366.0 / 800.0).abs() < EPS);
        assert!((f.stretch.1 - 1.28).abs() < EPS);
    }

    #[test]
    fn fit_rejects_degenerate_sizes() {
        let target = Rect {
            loc: Point::new(0.0, 0.0),
            size: Size::new(1366.0, 768.0),
        };
        assert!(fit(Size::new(0.0, 600.0), target, AspectPolicy::Fit).is_err());
        assert!(fit(Size::new(800.0, f64::NAN), target, AspectPolicy::Fit).is_err());
    }

    #[test]
    fn rotated_output_maps_through_the_panel_transform() {
        // A 1366x768 panel with a 90 degree transform: the desktop is 768x1366.
        let out = output((0.0, 0.0), (1366, 768), 1.0, Transform::_90);
        assert_eq!(out.logical_size().unwrap().w, 768.0);
        let c = commit((100, 100), 1, Transform::Normal);
        let placement = Placement::new(Point::new(0.0, 0.0), (1.0, 1.0), None).unwrap();
        let p = Presentation::build(&c, &placement, &out).unwrap();
        // Desktop (0,0) -> panel (h - y, x) with area 768x1366 = (1366, 0).
        assert!(close(p.to_output(Point::new(0.0, 0.0)), 1366.0, 0.0));
        let back = p.to_surface(p.to_output(Point::new(12.0, 34.0)));
        assert!(close(back, 12.0, 34.0));
    }

    #[test]
    fn fractional_output_scale_and_device_rounding() {
        let out = output((0.0, 0.0), (2049, 1152), 1.5, Transform::Normal);
        assert_eq!(out.logical_size().unwrap().w, 1366.0);
        let c = commit((800, 600), 1, Transform::Normal);
        let placement = Placement::new(Point::new(0.0, 0.0), (1.0, 1.0), None).unwrap();
        let p = Presentation::build(&c, &placement, &out).unwrap();
        let phys = p.to_output(Point::new(400.0, 300.0));
        assert!(close(phys, 600.0, 450.0));
        assert_eq!(to_device_px(Point::new(0.5, 2.5)), Some((1, 3)));
        assert_eq!(to_device_px(Point::new(-0.5, -2.5)), Some((-1, -3)));
    }

    #[test]
    fn adjacent_device_rects_tile_without_gaps() {
        let a = to_device_rect(Rect {
            loc: Point::new(0.0, 0.0),
            size: Size::new(683.5, 768.0),
        })
        .unwrap();
        let b = to_device_rect(Rect {
            loc: Point::new(683.5, 0.0),
            size: Size::new(682.5, 768.0),
        })
        .unwrap();
        assert_eq!(a.0 + a.2, b.0);
        assert_eq!(b.0 + b.2, 1366);
    }

    #[test]
    fn checked_conversion_rejects_overflow_and_non_finite() {
        assert_eq!(checked_i32(f64::NAN), None);
        assert_eq!(checked_i32(f64::INFINITY), None);
        assert_eq!(checked_i32(3.0e9), None);
        assert_eq!(checked_i32(-2_147_483_648.0), Some(i32::MIN));
        assert_eq!(checked_i32(2_147_483_647.4), Some(i32::MAX));
        assert_eq!(checked_i32(2_147_483_647.6), None);
    }

    #[test]
    fn identity_fast_path_is_exact() {
        let c = commit((1366, 768), 1, Transform::Normal);
        let placement = Placement::new(Point::new(0.0, 0.0), (1.0, 1.0), None).unwrap();
        let out = output((0.0, 0.0), (1366, 768), 1.0, Transform::Normal);
        let p = Presentation::build(&c, &placement, &out).unwrap();
        assert!(p.is_identity());
        let q = p.to_output(Point::new(12.5, 7.25));
        assert_eq!((q.x, q.y), (12.5, 7.25));
        let r = p.to_surface(q);
        assert_eq!((r.x, r.y), (12.5, 7.25));
    }

    #[test]
    fn forward_and_inverse_round_trip_for_every_output_transform() {
        for t in ALL {
            let out = output((-1366.0, 40.0), (1366, 768), 1.25, t);
            let c = commit((320, 200), 2, Transform::_270);
            let placement = Placement::new(Point::new(-100.0, 20.0), (2.0, 1.5), None).unwrap();
            let p = Presentation::build(&c, &placement, &out).unwrap();
            let q = p.to_surface(p.to_output(Point::new(33.0, 17.0)));
            assert!(close(q, 33.0, 17.0), "{t:?}: {q:?}");
        }
    }

    #[test]
    fn window_geometry_offset_scales_with_the_stretch() {
        let origin = Placement::origin_for_window(
            Point::new(100.0, 100.0),
            Point::new(10.0, 20.0),
            (2.0, 2.0),
        );
        assert!(close(origin, 80.0, 60.0));
    }

    #[test]
    fn placement_rejects_bad_values() {
        assert!(Placement::new(Point::new(f64::NAN, 0.0), (1.0, 1.0), None).is_err());
        assert!(Placement::new(Point::new(0.0, 0.0), (0.0, 1.0), None).is_err());
        assert!(
            Placement::new(Point::new(0.0, 0.0), (1.0, 1.0), Some(Size::new(0.0, 5.0))).is_err()
        );
    }

    #[test]
    fn build_rejects_bad_surface_and_output_state() {
        let placement = Placement::new(Point::new(0.0, 0.0), (1.0, 1.0), None).unwrap();
        let out = output((0.0, 0.0), (1366, 768), 1.0, Transform::Normal);
        assert!(
            Presentation::build(&commit((0, 10), 1, Transform::Normal), &placement, &out).is_err()
        );
        assert!(
            Presentation::build(&commit((10, 10), 0, Transform::Normal), &placement, &out).is_err()
        );
        let bad_scale = output((0.0, 0.0), (1366, 768), 0.0, Transform::Normal);
        assert!(
            Presentation::build(
                &commit((10, 10), 1, Transform::Normal),
                &placement,
                &bad_scale
            )
            .is_err()
        );
        let bad_mode = output((0.0, 0.0), (-1366, 768), 1.0, Transform::Normal);
        assert!(
            Presentation::build(
                &commit((10, 10), 1, Transform::Normal),
                &placement,
                &bad_mode
            )
            .is_err()
        );
        let mut bad_src = commit((10, 10), 1, Transform::Normal);
        bad_src.viewport_src = Some(Rect {
            loc: Point::new(0.0, 0.0),
            size: Size::new(0.0, 4.0),
        });
        assert!(Presentation::build(&bad_src, &placement, &out).is_err());
    }

    #[test]
    fn stretch_and_bounds_are_reported_for_render_and_input() {
        let c = commit((800, 600), 1, Transform::Normal);
        let fitted = fit(
            Size::new(800.0, 600.0),
            Rect {
                loc: Point::new(0.0, 0.0),
                size: Size::new(1366.0, 768.0),
            },
            AspectPolicy::Stretch,
        )
        .unwrap();
        let placement = fullscreen_placement(&fitted, Size::new(800.0, 600.0)).unwrap();
        let out = output((0.0, 0.0), (1366, 768), 1.0, Transform::Normal);
        let p = Presentation::build(&c, &placement, &out).unwrap();
        assert!((p.stretch().0 - 1366.0 / 800.0).abs() < EPS);
        assert!(close(p.client_origin_physical(), 0.0, 0.0));
        assert!(!p.is_identity());
    }
}
