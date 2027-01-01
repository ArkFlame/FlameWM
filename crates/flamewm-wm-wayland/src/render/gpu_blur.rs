//! Backdrop blur entirely on the GPU: one 4x4 box downsample of the captured scene into the stored
//! (1/[`DESKTOP_SCALE`]) size, then a separable Gaussian of the variance the CPU box passes have.
//! Nothing is read back or mapped. The CPU path stays as the fallback when a shader or an offscreen
//! target fails, and `FLAMEWM_CPU_BLUR=1` forces it for side-by-side comparison.
//!
//! Everything goes through Smithay's texture programs and frames, so no GL state is left to restore;
//! the one raw call (edge clamping) unbinds its texture again.

use std::borrow::BorrowMut;
use std::cell::RefCell;
use std::collections::HashMap;
use std::error::Error;
use std::sync::atomic::{AtomicBool, Ordering};

use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture, Uniform, UniformName,
    UniformType, ffi,
};
use smithay::backend::renderer::glow::{GlowFrame, GlowRenderer};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::backend::renderer::{Bind, ErasedContextId, Frame as _, Offscreen, Renderer, Texture};
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform};

use super::backdrop::{DESKTOP_SCALE, desktop_blur_radius, stored_size};
use crate::clip::Geometry;

/// `Fourcc` of every blur target: GL `RGBA`, the order the capture is rendered in.
const FORMAT: smithay::backend::allocator::Fourcc = smithay::backend::allocator::Fourcc::Abgr8888;

/// Averages the 4x4 source block of each output pixel with four bilinear taps, each one 2x2 block.
const DOWNSAMPLE: &str = r"#version 100

//_DEFINES_

#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

uniform sampler2D tex;
uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

uniform vec2 texel;

void main() {
    vec3 sum = texture2D(tex, v_coords + vec2(-texel.x, -texel.y)).rgb
        + texture2D(tex, v_coords + vec2(texel.x, -texel.y)).rgb
        + texture2D(tex, v_coords + vec2(-texel.x, texel.y)).rgb
        + texture2D(tex, v_coords + vec2(texel.x, texel.y)).rgb;
    gl_FragColor = vec4(sum * 0.25, 1.0) * alpha;
}
";

/// One direction of the Gaussian, two texels per bilinear tap.
const GAUSSIAN: &str = r"#version 100

//_DEFINES_

#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

uniform sampler2D tex;
uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

uniform vec2 delta;
uniform float sigma;
uniform float reach;

void main() {
    float k = 0.5 / (sigma * sigma);
    vec3 sum = texture2D(tex, v_coords).rgb;
    float total = 1.0;
    for (int i = 0; i < 32; i++) {
        float a = float(2 * i + 1);
        if (a > reach)
            break;
        float b = a + 1.0;
        float wa = exp(-a * a * k);
        float wb = b <= reach ? exp(-b * b * k) : 0.0;
        float w = wa + wb;
        vec2 offset = delta * ((a * wa + b * wb) / w);
        sum += (texture2D(tex, v_coords + offset).rgb + texture2D(tex, v_coords - offset).rgb) * w;
        total += 2.0 * w;
    }
    gl_FragColor = vec4(sum / total, 1.0) * alpha;
}
";

static FAILED: AtomicBool = AtomicBool::new(false);

/// Whether backdrops are blurred on the GPU.
pub(super) fn enabled() -> bool {
    static FORCED_CPU: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let forced = *FORCED_CPU
        .get_or_init(|| std::env::var_os("FLAMEWM_CPU_BLUR").is_some_and(|value| value == "1"));
    !forced && !FAILED.load(Ordering::Relaxed)
}

/// A blurred capture and the GL context it lives in: a resume builds a new context.
#[derive(Clone)]
pub(super) struct GpuTexture {
    pub(super) texture: GlesTexture,
    context: ErasedContextId,
}

impl GpuTexture {
    pub(super) fn live(&self, renderer: &GlowRenderer) -> bool {
        self.context == Renderer::context_id(renderer).erased()
    }
}

/// Programs and intermediate targets of one GL context, reused by every capture.
struct Resources {
    context: ErasedContextId,
    downsample: GlesTexProgram,
    gaussian: GlesTexProgram,
    /// `(downsampled, horizontally blurred)` per stored size.
    targets: HashMap<(usize, usize), (GlesTexture, GlesTexture)>,
}

/// Distinct stored sizes kept before the intermediates start over.
const MAX_TARGET_SIZES: usize = 8;

thread_local! {
    static RESOURCES: RefCell<Option<Resources>> = const { RefCell::new(None) };
}

/// Standard deviation, in stored texels, of the CPU blur at `radius`: the variance of its three box
/// passes (`flamewm_image_core` `box_radii`) up to the radius where it blurs a smaller grid, and its
/// nominal `radius / 2` above that.
fn effective_sigma(radius: f32) -> f32 {
    let sigma = radius / 2.0;
    if radius > 6.0 {
        return sigma;
    }
    let mut low = (4.0 * sigma * sigma + 1.0).sqrt().floor() as i32;
    if low % 2 == 0 {
        low -= 1;
    }
    let l = low as f32;
    let narrow = ((12.0 * sigma * sigma - 3.0 * l * l - 12.0 * l - 9.0) / (-4.0 * l - 4.0))
        .round()
        .clamp(0.0, 3.0) as i32;
    let variance: f32 = (0..3)
        .map(|pass| {
            let width = if pass < narrow { l } else { l + 2.0 };
            (width * width - 1.0) / 12.0
        })
        .sum();
    variance.sqrt()
}

/// Edge texels repeat beyond the image, as the CPU blur clamps; the GL default wraps around.
#[allow(unsafe_code)] // one raw texture parameter call, no safe Smithay wrapper.
fn clamp_edges(renderer: &mut GlowRenderer, texture: &GlesTexture) -> Result<(), GlesError> {
    let id = texture.tex_id();
    let gles: &mut GlesRenderer = renderer.borrow_mut();
    gles.with_context(|gl| {
        // SAFETY: the context is current inside `with_context`, `id` names a live 2D texture of it,
        // and the binding is reset before returning.
        unsafe {
            gl.BindTexture(ffi::TEXTURE_2D, id);
            gl.TexParameteri(
                ffi::TEXTURE_2D,
                ffi::TEXTURE_WRAP_S,
                ffi::CLAMP_TO_EDGE as i32,
            );
            gl.TexParameteri(
                ffi::TEXTURE_2D,
                ffi::TEXTURE_WRAP_T,
                ffi::CLAMP_TO_EDGE as i32,
            );
            gl.BindTexture(ffi::TEXTURE_2D, 0);
        }
    })
}

fn buffer_size((w, h): (usize, usize)) -> Size<i32, Buffer> {
    Size::from((w as i32, h as i32))
}

fn create_target(
    renderer: &mut GlowRenderer,
    size: (usize, usize),
) -> Result<GlesTexture, GlesError> {
    let texture: GlesTexture = renderer.create_buffer(FORMAT, buffer_size(size))?;
    clamp_edges(renderer, &texture)?;
    Ok(texture)
}

fn compile(
    renderer: &mut GlowRenderer,
    shader: &str,
    uniforms: &[(&'static str, UniformType)],
) -> Result<GlesTexProgram, GlesError> {
    let names: Vec<UniformName<'static>> = uniforms
        .iter()
        .map(|(name, type_)| UniformName::new(*name, *type_))
        .collect();
    let gles: &mut GlesRenderer = renderer.borrow_mut();
    gles.compile_custom_texture_shader(shader, &names)
}

/// Draws the `src` texels of `source` over the whole of `target` through `program`.
fn pass(
    renderer: &mut GlowRenderer,
    source: &GlesTexture,
    src: (usize, usize),
    target: &mut GlesTexture,
    size: (usize, usize),
    program: &GlesTexProgram,
    uniforms: &[Uniform<'_>],
) -> Result<(), Box<dyn Error>> {
    let size = Size::<i32, Physical>::from((size.0 as i32, size.1 as i32));
    let dst = Rectangle::<i32, Physical>::from_size(size);
    let src = Rectangle::<f64, Buffer>::from_size(Size::from((src.0 as f64, src.1 as f64)));
    let mut bound = renderer.bind(target)?;
    let mut frame = renderer.render(&mut bound, size, Transform::Normal)?;
    let drawn = {
        let gles: &mut GlesFrame<'_, '_> = frame.borrow_mut();
        gles.render_texture_from_to(
            source,
            src,
            dst,
            &[dst],
            &[],
            Transform::Normal,
            1.0,
            Some(program),
            uniforms,
        )
    };
    // Same GL context as every later sample of the target, so the fence is not waited on.
    let _ = frame.finish()?;
    drawn?;
    Ok(())
}

fn run(
    renderer: &mut GlowRenderer,
    resources: &mut Resources,
    source: &GlesTexture,
    dims: (usize, usize),
    radius: f32,
    output: &mut GlesTexture,
) -> Result<(), Box<dyn Error>> {
    let stored = stored_size(dims);
    clamp_edges(renderer, source)?;
    if !resources.targets.contains_key(&stored) {
        if resources.targets.len() >= MAX_TARGET_SIZES {
            resources.targets.clear();
        }
        let pair = (
            create_target(renderer, stored)?,
            create_target(renderer, stored)?,
        );
        resources.targets.insert(stored, pair);
    }
    let Some((small, across)) = resources.targets.get_mut(&stored) else {
        return Err("blur targets missing".into());
    };
    let sigma = effective_sigma(radius);
    let blurs = radius >= 0.5 && sigma > 0.3;
    // Block `p` is centred on texel `4p + 2`: a source rect of whole blocks puts it there.
    let blocks = (stored.0 * DESKTOP_SCALE, stored.1 * DESKTOP_SCALE);
    let texel = (1.0 / dims.0 as f32, 1.0 / dims.1 as f32);
    pass(
        renderer,
        source,
        blocks,
        if blurs { &mut *small } else { &mut *output },
        stored,
        &resources.downsample,
        &[Uniform::new("texel", texel)],
    )?;
    if !blurs {
        return Ok(());
    }
    let reach = (3.0 * sigma).ceil().min((2.0 * radius).ceil());
    let uniforms = |delta: (f32, f32)| {
        [
            Uniform::new("delta", delta),
            Uniform::new("sigma", sigma),
            Uniform::new("reach", reach),
        ]
    };
    pass(
        renderer,
        small,
        stored,
        across,
        stored,
        &resources.gaussian,
        &uniforms((1.0 / stored.0 as f32, 0.0)),
    )?;
    pass(
        renderer,
        across,
        stored,
        output,
        stored,
        &resources.gaussian,
        &uniforms((0.0, 1.0 / stored.1 as f32)),
    )
}

fn try_blur(
    renderer: &mut GlowRenderer,
    source: &GlesTexture,
    dims: (usize, usize),
    scale: f64,
    blur_percent: u8,
    spare: Option<GpuTexture>,
) -> Result<GpuTexture, Box<dyn Error>> {
    let context = Renderer::context_id(&*renderer).erased();
    let stored = stored_size(dims);
    let mut resources = match RESOURCES.take() {
        Some(resources) if resources.context == context => resources,
        _ => Resources {
            context: context.clone(),
            downsample: compile(renderer, DOWNSAMPLE, &[("texel", UniformType::_2f)])?,
            gaussian: compile(
                renderer,
                GAUSSIAN,
                &[
                    ("delta", UniformType::_2f),
                    ("sigma", UniformType::_1f),
                    ("reach", UniformType::_1f),
                ],
            )?,
            targets: HashMap::new(),
        },
    };
    let mut output = match spare {
        Some(spare) if spare.context == context && spare.texture.size() == buffer_size(stored) => {
            spare.texture
        }
        _ => create_target(renderer, stored)?,
    };
    let radius = desktop_blur_radius(blur_percent, scale).min(64.0);
    let ran = run(renderer, &mut resources, source, dims, radius, &mut output);
    RESOURCES.set(Some(resources));
    ran?;
    Ok(GpuTexture {
        texture: output,
        context,
    })
}

/// Blurs the `dims` capture in `source` into a [`stored_size`] texture, reusing `spare`. `None` after
/// a failure, which also turns the GPU path off for the session so the CPU path takes over.
pub(super) fn blur(
    renderer: &mut GlowRenderer,
    source: &GlesTexture,
    dims: (usize, usize),
    scale: f64,
    blur_percent: u8,
    spare: Option<GpuTexture>,
) -> Option<GpuTexture> {
    try_blur(renderer, source, dims, scale, blur_percent, spare)
        .map_err(|error| {
            FAILED.store(true, Ordering::Relaxed);
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: GPU backdrop blur disabled, using the CPU: {error}"
            );
        })
        .ok()
}

/// A blurred capture drawn at an element's size and clipped to rounded corners.
pub struct GpuBackdropElement {
    id: Id,
    commit: CommitCounter,
    texture: GlesTexture,
    program: GlesTexProgram,
    src: Rectangle<f64, Buffer>,
    location: Point<i32, Physical>,
    size: Size<i32, Logical>,
    /// Corner radii in physical pixels, `corner_radius` uniform order.
    radii: [u8; 4],
}

impl GpuBackdropElement {
    /// `generation` names the pixels: a new one damages the element.
    #[allow(
        clippy::too_many_arguments,
        reason = "plain element fields, built in three places"
    )]
    pub(super) fn new(
        id: Id,
        generation: u64,
        texture: &GpuTexture,
        program: GlesTexProgram,
        src: Rectangle<f64, Logical>,
        location: Point<i32, Physical>,
        size: Size<i32, Logical>,
        radii: [u8; 4],
    ) -> Self {
        Self {
            id,
            commit: CommitCounter::from(generation as usize),
            texture: texture.texture.clone(),
            program,
            // The texture has buffer scale 1, so its logical and buffer texels are the same.
            src: Rectangle::new(
                (src.loc.x, src.loc.y).into(),
                (src.size.w, src.size.h).into(),
            ),
            location,
            size,
            radii,
        }
    }
}

impl Element for GpuBackdropElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        Rectangle::new(
            self.location,
            self.size.to_f64().to_physical(scale).to_i32_round(),
        )
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.src
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        if commit == Some(self.commit) {
            return DamageSet::default();
        }
        DamageSet::from_slice(&[Rectangle::from_size(self.geometry(scale).size)])
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlowRenderer> for GpuBackdropElement {
    fn underlying_storage(&self, _renderer: &mut GlowRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }

    fn draw(
        &self,
        frame: &mut GlowFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let size = self.texture.size();
        let geometry = Geometry::new((size.w as f32, size.h as f32), src, dst, false);
        let gles: &mut GlesFrame<'_, '_> = frame.borrow_mut();
        gles.render_texture_from_to(
            &self.texture,
            src,
            dst,
            damage,
            opaque_regions,
            Transform::Normal,
            1.0,
            Some(&self.program),
            &geometry.uniforms(self.radii),
        )
    }
}
