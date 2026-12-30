//! Redraw planning for the X11 scene: a pure decision between a full repaint, a
//! region-clipped repaint, and skipping an unchanged scene, plus the counters that measure
//! either path.
//!
//! The live path is `Full`, plus `Skip` when an input-only redraw rebuilds an identical command
//! list. The incremental region path is **opt-in** (`FLAMEWM_RENDER_REGION=1`) and off by default:
//! Xft has no XRender clip, so region text is cropped by hand, and a stale region leaves partial
//! windows and leftover overlays. Turning it on by default regressed terminal updates.

use flamewm_render_core::SurfaceDamage;
use flamewm_render_core::lower::{intersect, node_backdrop_clip, scale_rect, stack_bounds};
use flamewm_render_core::{
    Color, DamageBuffer, DamageCostInput, DamageStrategy, PaintCommand, Rect,
    choose_damage_strategy, coalesce_bands,
};

use crate::native::rounded::clamp_radius;
use crate::xrender_aa::{fill_row_runs_into, stroke_row_runs_into};

mod command_support;
mod coverage_raster;
mod diff_regions;
mod paint_plan;
mod plan_types;
mod region_gate;
mod tile_strips;

#[cfg(test)]
mod bench_damage;
#[cfg(test)]
mod device_bounds_tests;
#[cfg(test)]
mod expose_plan_tests;
#[cfg(test)]
mod node_backdrop_replay_tests;
#[cfg(test)]
mod region_tests;
#[cfg(test)]
mod stroke_coverage_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tile_damage_tests;
#[cfg(test)]
mod tile_strip_wiring_tests;
#[cfg(test)]
mod visible_extent_tests;

// Every child item is visible here, so the children and the test modules reach siblings via `super::*`.
use self::command_support::*;
use self::coverage_raster::*;
use self::diff_regions::*;
use self::paint_plan::*;
use self::plan_types::*;
use self::region_gate::*;
use self::tile_strips::*;

pub(crate) use self::command_support::{
    command_bounds_at, no_pixel_command, node_backdrops_proven, region_scale_exact,
    scaled_paint_path_active,
};
pub(crate) use self::coverage_raster::region_strips_into;
pub(crate) use self::diff_regions::{
    CommandDiff, diff_command_regions_at, diff_commands_at, merge_region,
};
pub(crate) use self::paint_plan::{DamagePaintPlan, damage_buffer_from_base, plan_damage_paint};
pub(crate) use self::plan_types::{
    ExposePlan, PixelRegion, RedrawCounters, RedrawPlan, bounding_region, plan_expose_paint,
};
pub(crate) use self::region_gate::{
    RegionInput, log_redraw_counters, plan_region_paint, planning_base_after_paint,
    pointer_gesture_ended, region_paint_enabled, region_paint_role_default, region_translucent,
};
pub(crate) use self::tile_strips::{
    disjoint_union, plan_exact_strip_paint, tile_damage_enabled, tile_damage_env_override,
    tile_damage_strips_into,
};
