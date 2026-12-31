//! GL execution of the dual-Kawase blur (slice 2). Compiles the two shader programs, owns the
//! pyramid pool (one downsample and one upsample texture per level), and runs the passes into
//! `GlesTexture`s. The pure parts (pass plan and re-run decision) carry no GL types and are
//! unit-tested here; the GL paths are compiled but not exercised by any test yet.
//!
//! Pass order for `N` passes (level `k` is `chain(base, N)[k]`, half resolution and smaller):
//! - downsample: source -> down[0] -> down[1] -> ... -> down[N-1]
//! - upsample:   down[N-1] -> up[N-2] -> ... -> up[0]
//! - result:     up[0] (level 1, half resolution), or down[0] when `N == 1`
//!   The result is never upscaled back to full size here; the element draws it scaled to its rect.
#![cfg_attr(test, allow(dead_code))] // only the live renderer calls the GL pipeline

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::{
    GlesError, GlesRenderer, GlesTexProgram, GlesTexture, Uniform, UniformName, UniformType,
};
use smithay::backend::renderer::utils::CommitCounter;
use smithay::backend::renderer::{Bind, Frame, Offscreen, Renderer, Texture};
use smithay::utils::{Buffer, Physical, Point, Rectangle, Size, Transform};

use super::params::{BlurSchedule, schedule};
use super::pyramid::{DEFAULT_BUDGET_BYTES, PoolAction, PoolKey, chain, fit_passes, pool_action};
use super::shaders::{DOWNSAMPLE_FRAG, UPSAMPLE_FRAG};

/// Pure pass plan for one blur: how many passes fit the budget, and the sampling offset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlurPlan {
    /// Downsample (and matching upsample) pass count. Zero means no blur.
    pub passes: usize,
    /// Sampling offset for every pass. Zero when `passes == 0`.
    pub offset: f32,
}

/// Plans one blur for a base size and radius under an explicit byte budget. The pass count is the
/// radius schedule clamped to the largest count whose pyramid fits `budget_bytes`.
pub fn plan_with_budget(size: (u32, u32), radius_px: f32, budget_bytes: u64) -> BlurPlan {
    let sched: BlurSchedule = schedule(radius_px);
    let passes = fit_passes(size, sched.passes(), budget_bytes);
    let offset = if passes == 0 { 0.0 } else { sched.offset() };
    BlurPlan { passes, offset }
}

/// Inputs that decide whether a held blur result is still valid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlurInputs {
    /// Commit of the captured lower-z scene the blur reads from.
    pub source_commit: CommitCounter,
    /// Size of the captured region (the blur base size). The capture covers exactly the rect.
    pub size: (u32, u32),
    /// Resolved schedule. Radii that resolve to the same schedule produce identical output.
    pub schedule: BlurSchedule,
}

impl BlurInputs {
    /// Builds the inputs for a capture commit, a region size and a blur radius in physical px.
    pub fn new(source_commit: CommitCounter, size: (u32, u32), radius_px: f32) -> Self {
        Self {
            source_commit,
            size,
            schedule: schedule(radius_px),
        }
    }
}

/// Why the blur must run again. Absent when the held result is still exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RerunReason {
    /// Nothing is held yet.
    Initial,
    /// The captured scene changed.
    SourceCommit,
    /// The region size changed.
    Size,
    /// The resolved radius schedule changed.
    Radius,
}

/// Pure re-run decision: `None` keeps the held result, otherwise the first changed input wins.
/// Capture commit is checked first: it is the common cause (the scene moved under the chrome).
pub fn rerun_reason(held: Option<&BlurInputs>, wanted: &BlurInputs) -> Option<RerunReason> {
    let Some(held) = held else {
        return Some(RerunReason::Initial);
    };
    if held.source_commit != wanted.source_commit {
        Some(RerunReason::SourceCommit)
    } else if held.size != wanted.size {
        Some(RerunReason::Size)
    } else if held.schedule != wanted.schedule {
        Some(RerunReason::Radius)
    } else {
        None
    }
}

/// Compiled dual-Kawase programs. Build once per GL context with [`BlurPipeline::compile`].
pub struct BlurPipeline {
    down: GlesTexProgram,
    up: GlesTexProgram,
}

impl BlurPipeline {
    /// Compiles `DOWNSAMPLE_FRAG` and `UPSAMPLE_FRAG`, declaring `half_pixel` (vec2) and `offset`
    /// (float) as additional uniforms. `tex` is supplied by smithay's texture path.
    pub fn compile(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let uniforms = [
            UniformName::new("half_pixel", UniformType::_2f),
            UniformName::new("offset", UniformType::_1f),
        ];
        Ok(Self {
            down: renderer.compile_custom_texture_shader(DOWNSAMPLE_FRAG, &uniforms)?,
            up: renderer.compile_custom_texture_shader(UPSAMPLE_FRAG, &uniforms)?,
        })
    }
}

/// Ping-pong pyramid for one `PoolKey`. Reused across frames while the key and pass count hold.
#[derive(Default)]
pub struct BlurPool {
    key: Option<PoolKey>,
    down: Vec<GlesTexture>,
    up: Vec<GlesTexture>,
}

impl BlurPool {
    /// Empty pool. The first `run` allocates.
    pub fn new() -> Self {
        Self::default()
    }

    /// Key of the pyramid currently held, if any.
    pub fn key(&self) -> Option<PoolKey> {
        self.key
    }

    /// Makes the pool hold `passes` downsample levels and `passes - 1` upsample levels for `key`.
    /// Reuses held levels for the same key, allocating only missing levels. `passes` must be at
    /// least 1.
    fn ensure(
        &mut self,
        renderer: &mut GlesRenderer,
        key: PoolKey,
        passes: usize,
    ) -> Result<(), GlesError> {
        if pool_action(self.key, key) == PoolAction::Reuse {
            if self.down.len() >= passes {
                return Ok(());
            }
        } else {
            self.down.clear();
            self.up.clear();
        }
        self.key = None;
        for (w, h) in chain(key.size, passes).into_iter().skip(self.down.len()) {
            self.down.push(alloc_level(renderer, w, h)?);
        }
        for (w, h) in chain(key.size, passes - 1).into_iter().skip(self.up.len()) {
            self.up.push(alloc_level(renderer, w, h)?);
        }
        self.key = Some(key);
        Ok(())
    }

    /// Blurs `source` (the captured region, `key.size` pixels) and returns the final
    /// half-resolution texture as a cheap clone. Returns `None` when the radius or the budget
    /// yields no passes; the caller then draws nothing for this element.
    pub fn run(
        &mut self,
        renderer: &mut GlesRenderer,
        pipeline: &BlurPipeline,
        source: &GlesTexture,
        key: PoolKey,
        radius_px: f32,
    ) -> Result<Option<GlesTexture>, GlesError> {
        let plan = plan_with_budget(key.size, radius_px, DEFAULT_BUDGET_BYTES);
        if plan.passes == 0 {
            return Ok(None);
        }
        self.ensure(renderer, key, plan.passes)?;

        let passes = plan.passes;
        let last = passes - 1;
        let BlurPool { down, up, .. } = self;

        for k in 0..passes {
            let (lo, hi) = down.split_at_mut(k);
            let src: &GlesTexture = if k == 0 { source } else { &lo[k - 1] };
            draw_pass(renderer, &pipeline.down, src, &mut hi[0], plan.offset)?;
        }

        for k in (0..last).rev() {
            let (lo, hi) = up.split_at_mut(k + 1);
            let src: &GlesTexture = if k + 1 == last { &down[last] } else { &hi[0] };
            draw_pass(renderer, &pipeline.up, src, &mut lo[k], plan.offset)?;
        }

        let out = if last == 0 { &down[0] } else { &up[0] };
        Ok(Some(out.clone()))
    }
}

/// One offscreen level texture. Abgr8888 keeps the captured alpha through the blur.
fn alloc_level(renderer: &mut GlesRenderer, w: u32, h: u32) -> Result<GlesTexture, GlesError> {
    Offscreen::<GlesTexture>::create_buffer(
        renderer,
        Fourcc::Abgr8888,
        Size::<i32, Buffer>::from((w as i32, h as i32)),
    )
}

/// Runs one fullscreen pass: samples `src` with `program` into the whole of `dst`. Blending is
/// disabled (the destination rect is declared opaque) so each level replaces its previous content.
fn draw_pass(
    renderer: &mut GlesRenderer,
    program: &GlesTexProgram,
    src: &GlesTexture,
    dst: &mut GlesTexture,
    offset: f32,
) -> Result<(), GlesError> {
    let src_size = src.size();
    let dst_size = dst.size();
    let half_pixel = (
        0.5 / src_size.w.max(1) as f32,
        0.5 / src_size.h.max(1) as f32,
    );
    let src_rect = Rectangle::<f64, Buffer>::new(
        Point::from((0.0, 0.0)),
        Size::from((f64::from(src_size.w), f64::from(src_size.h))),
    );
    let out_size = Size::<i32, Physical>::from((dst_size.w, dst_size.h));
    let out_rect = Rectangle::<i32, Physical>::from_size(out_size);

    let mut target = renderer.bind(dst)?;
    let mut frame = renderer.render(&mut target, out_size, Transform::Normal)?;
    let uniforms = [
        Uniform::new("half_pixel", half_pixel),
        Uniform::new("offset", offset),
    ];
    frame.render_texture_from_to(
        src,
        src_rect,
        out_rect,
        &[out_rect],
        &[out_rect],
        Transform::Normal,
        1.0,
        Some(program),
        &uniforms,
    )?;
    let _unused = frame.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::pyramid::pyramid_bytes;
    use super::*;

    const FHD: (u32, u32) = (1920, 1080);

    fn inputs(commit: usize, size: (u32, u32), radius: f32) -> BlurInputs {
        let mut counter = CommitCounter::default();
        for _ in 0..commit {
            counter.increment();
        }
        BlurInputs::new(counter, size, radius)
    }

    #[test]
    fn rerun_on_first_use_then_keep_when_identical() {
        let a = inputs(3, FHD, 30.0);
        assert_eq!(rerun_reason(None, &a), Some(RerunReason::Initial));
        assert_eq!(rerun_reason(Some(&a), &a), None);
    }

    #[test]
    fn capture_commit_change_reruns_even_with_same_size_and_radius() {
        let held = inputs(3, FHD, 30.0);
        let wanted = inputs(4, FHD, 30.0);
        assert_eq!(
            rerun_reason(Some(&held), &wanted),
            Some(RerunReason::SourceCommit)
        );
    }

    #[test]
    fn size_change_reruns() {
        let held = inputs(3, FHD, 30.0);
        let wanted = inputs(3, (640, 480), 30.0);
        assert_eq!(rerun_reason(Some(&held), &wanted), Some(RerunReason::Size));
    }

    #[test]
    fn radius_change_across_schedule_reruns() {
        // 16 px -> offset 2.0, 3 passes; 24 px -> offset 3.0, 3 passes. Offset differs.
        let held = inputs(3, FHD, 16.0);
        let wanted = inputs(3, FHD, 24.0);
        assert_eq!(
            rerun_reason(Some(&held), &wanted),
            Some(RerunReason::Radius)
        );
    }

    #[test]
    fn radius_change_inside_same_schedule_keeps_result() {
        // 3 px and 4 px both clamp to offset 1.0 with one pass: identical output, no re-blur.
        let held = inputs(3, FHD, 3.0);
        let wanted = inputs(3, FHD, 4.0);
        assert_eq!(rerun_reason(Some(&held), &wanted), None);
    }

    #[test]
    fn zero_radius_plans_no_passes() {
        let plan = plan_with_budget(FHD, 0.0, DEFAULT_BUDGET_BYTES);
        assert_eq!(plan.passes, 0);
        assert_eq!(plan.offset, 0.0);
    }

    #[test]
    fn large_radius_on_fhd_uses_all_passes_within_default_budget() {
        let plan = plan_with_budget(FHD, 30.0, DEFAULT_BUDGET_BYTES);
        assert_eq!(plan.passes, 4);
        assert_eq!(plan.offset, 3.75);
    }

    #[test]
    fn budget_limits_passes_to_the_largest_fitting_count() {
        let budget = pyramid_bytes(FHD, 2);
        assert_eq!(plan_with_budget(FHD, 30.0, budget).passes, 2);
        assert_eq!(plan_with_budget(FHD, 30.0, 0).passes, 0);
    }
}
