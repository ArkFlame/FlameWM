//! Background blur for translucent chrome (titlebars, docks, the switcher), dual-Kawase style.
//!
//! Status: slice 2 of 3. `params`, `pyramid`, `shaders` are pure. `pass` (GL pass execution, pool,
//! re-run decision) and `element` (`BlurElement`) are compiled but not exercised by any GL test.
//! Nothing in the renderer calls into this yet.
//!
//! Plan:
//! - `params`: radius (physical px) to pass count (0..=4) and sampling offset (1..=8), plus the
//!   past-edge sampling reach. Radius 0 means no blur.
//! - `pyramid`: half-resolution working levels (1/2^N, clamped to at least 8 px), the
//!   `(output, size, scale)` pool key, the reuse/reallocate decision and the byte budget.
//! - `shaders`: GLSL ES 1.00 downsample and upsample fragment sources (uniforms `tex`,
//!   `half_pixel`, `offset`; varying `v_coords`).
//!
//! Integration seam for later slices (not wired here):
//! - Compile `shaders::DOWNSAMPLE_FRAG` and `UPSAMPLE_FRAG` once via
//!   `GlowRenderer::compile_custom_texture_shader`, keeping the programs with their uniform
//!   names from `shaders::REQUIRED_UNIFORMS`.
//! - Apply them per element with `override_default_tex_program` while drawing the pyramid.
//! - Gate re-blur on the CommitCounter damage cache, so an unchanged backdrop is not
//!   re-blurred every frame.
//! - Rounded-corner masking is a separate later slice. It is not part of this module yet.
//!
//! Slice 2 owns the `GlesTexture` ping-pong pair per `pyramid::PoolKey` and a `BlurElement`
//! that consumes `params::schedule` and `pyramid::pool_action`.

#![allow(dead_code)]

pub mod element;
pub mod params;
pub mod pass;
pub mod pyramid;
pub mod shaders;

pub use element::BlurElement;
pub use params::{BlurSchedule, MAX_PASSES, schedule};
pub use pass::{
    BlurInputs, BlurPipeline, BlurPlan, BlurPool, RerunReason, plan_with_budget, rerun_reason,
};
pub use pyramid::{PoolAction, PoolKey, pool_action};
pub use shaders::{DOWNSAMPLE_FRAG, UPSAMPLE_FRAG};
