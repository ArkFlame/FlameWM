//! Debug-only virtual outputs for the nested backend.
//!
//! The nested backend drives one winit window, so no runtime path reaches the multi-output code
//! (per-output work area, window migration on output removal). This seam adds extra logical
//! outputs on top of the primary one, the way smithay's anvil example fakes outputs for testing:
//! `FLAMEWM_DEBUG_VIRTUAL_OUTPUTS="WxH@X,Y[%PCT];..."` is read once at startup (`%PCT` is the output
//! scale in percent, default 100), and writing the flag file
//! named by `FLAMEWM_DEBUG_REMOVE_OUTPUT_FLAG` removes the most recently added virtual output on the
//! next loop turn. Nothing here runs unless one of those variables is set.
//!
//! Precedent: smithay `anvil` (`Output::new` + `change_current_state` + `create_global` per output)
//! and `drm/outputs.rs` `sync_pointer_layout` for the retire-then-relayout order.

use std::error::Error;
use std::io::Write;
use std::path::{Path, PathBuf};

use smithay::backend::renderer::glow::GlowRenderer;
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::wayland_server::backend::GlobalId;
use smithay::utils::{Physical, Size, Transform};

use crate::model::Rect;
use crate::presentation_scale;
use crate::render;
use crate::state::State;

pub(crate) const VIRTUAL_OUTPUTS_ENV: &str = "FLAMEWM_DEBUG_VIRTUAL_OUTPUTS";
pub(crate) const REMOVE_FLAG_ENV: &str = "FLAMEWM_DEBUG_REMOVE_OUTPUT_FLAG";
/// Directory for `<output>.png` per virtual output, written by the one-shot readback
/// (`FLAMEWM_WAYLAND_DUMP`) on the same frame as the primary.
pub(crate) const DUMP_DIR_ENV: &str = "FLAMEWM_DEBUG_OUTPUT_DUMP";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Spec {
    pub w: i32,
    pub h: i32,
    pub x: i32,
    pub y: i32,
    /// Output scale in percent, 100..=200 like the settings clamp.
    pub percent: u16,
}

/// Parses `WxH@X,Y[%PCT];...`. Empty input means no virtual outputs; any malformed entry is an error.
pub(crate) fn parse(text: &str) -> Result<Vec<Spec>, String> {
    text.split(';')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let (size, origin) = entry
                .split_once('@')
                .ok_or_else(|| format!("missing '@' in {entry:?}"))?;
            let (w, h) = size
                .split_once('x')
                .ok_or_else(|| format!("missing 'x' in {entry:?}"))?;
            let (origin, percent) = match origin.split_once('%') {
                Some((origin, percent)) => (origin, Some(percent)),
                None => (origin, None),
            };
            let (x, y) = origin
                .split_once(',')
                .ok_or_else(|| format!("missing ',' in {entry:?}"))?;
            let num = |v: &str| {
                v.trim()
                    .parse::<i32>()
                    .map_err(|_| format!("bad number {v:?} in {entry:?}"))
            };
            let percent = match percent {
                None => 100,
                Some(text) => text
                    .trim()
                    .parse::<u16>()
                    .ok()
                    .filter(|p| (100..=200).contains(p))
                    .ok_or_else(|| format!("scale {text:?} is not 100..=200 in {entry:?}"))?,
            };
            let spec = Spec {
                w: num(w)?,
                h: num(h)?,
                x: num(x)?,
                y: num(y)?,
                percent,
            };
            if spec.w <= 0 || spec.h <= 0 {
                return Err(format!("non-positive size in {entry:?}"));
            }
            Ok(spec)
        })
        .collect()
}

/// Virtual outputs in creation order, with the global each one advertises.
#[derive(Default)]
pub(crate) struct VirtualOutputs {
    entries: Vec<(Output, GlobalId)>,
    flag: Option<PathBuf>,
}

impl VirtualOutputs {
    /// Origin and name of the newest virtual output, where new toplevels are placed under the seam.
    pub(crate) fn newest(&self) -> Option<(String, Rect)> {
        self.entries
            .last()
            .map(|(out, _)| (out.name(), logical_rect(out)))
    }
}

/// The output's rect in layout (logical) pixels: its physical mode divided by its scale, at its origin.
fn logical_rect(out: &Output) -> Rect {
    let loc = out.current_location();
    let mode = out.current_mode().map_or((0, 0), |m| (m.size.w, m.size.h));
    let percent = (out.current_scale().fractional_scale() * 100.0).round() as u16;
    let (w, h) = presentation_scale::logical_output_size(mode, percent);
    Rect::new(loc.x, loc.y, w, h)
}

/// Reads both env variables and installs the outputs. Called once the backend has its primary size.
pub(crate) fn install_from_env(state: &mut State) {
    state.debug_outputs.flag = std::env::var_os(REMOVE_FLAG_ENV).map(PathBuf::from);
    let Ok(text) = std::env::var(VIRTUAL_OUTPUTS_ENV) else {
        return;
    };
    match parse(&text) {
        Ok(specs) => {
            for (index, spec) in specs.into_iter().enumerate() {
                add(state, index + 1, spec);
            }
            sync_layout(state);
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: debug virtual outputs {}",
                state
                    .layout_outputs
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            );
        }
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: {VIRTUAL_OUTPUTS_ENV} ignored: {error}");
        }
    }
}

fn add(state: &mut State, ordinal: usize, spec: Spec) {
    let output = Output::new(
        format!("virtual-{ordinal}"),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "FlameWM".to_owned(),
            model: "Virtual".to_owned(),
        },
    );
    let mode = Mode {
        size: (spec.w, spec.h).into(),
        refresh: 60_000,
    };
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        Some(presentation_scale::output_scale(spec.percent)),
        Some((spec.x, spec.y).into()),
    );
    output.set_preferred(mode);
    let global = output.create_global::<State>(&state.display);
    state.debug_outputs.entries.push((output, global));
}

/// Removes the newest virtual output when the flag file exists; the file is consumed. Runs every
/// loop turn, but costs nothing unless `FLAMEWM_DEBUG_REMOVE_OUTPUT_FLAG` was set at startup.
pub(crate) fn poll_removal(state: &mut State) {
    // Borrow the flag for the existence check: this runs on every loop turn, and cloning the
    // `PathBuf` there allocated once per dispatch. Only an actual removal needs an owned path.
    let Some(flag) = state.debug_outputs.flag.as_ref() else {
        return;
    };
    if !flag.exists() {
        return;
    }
    let flag = flag.clone();
    let _ = std::fs::remove_file(&flag);
    let Some((out, global)) = state.debug_outputs.entries.pop() else {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: debug remove requested with no virtual output"
        );
        return;
    };
    let name = out.name();
    state.display.remove_global::<State>(global);
    state.forget_lock_output(&name);
    // `output_handles` still holds the removed handle, so `sync_layout` retires it.
    sync_layout(state);
    flamewm_api::diag_eprintln!("flamewm-wayland: debug virtual output {name} removed");
}

/// Makes the layout state match the live virtual outputs. Removed outputs are retired first, while
/// `layout_outputs`/`pointer_layout` still describe where their windows sit, then the layout is rebuilt
/// with the primary output as row zero, as `drm::outputs::sync_pointer_layout` does for connectors.
fn sync_layout(state: &mut State) {
    let primary = state.output.name();
    let live: Vec<Output> = state
        .debug_outputs
        .entries
        .iter()
        .map(|(out, _)| out.clone())
        .collect();
    let gone: Vec<Output> = state
        .output_handles
        .iter()
        .filter(|old| {
            let name = old.name();
            name != primary && !live.iter().any(|new| new.name() == name)
        })
        .cloned()
        .collect();
    state.output_handles.clone_from(&live);
    for out in &gone {
        state.retire_output(out);
    }
    let mut names = vec![primary.clone()];
    let mut rects = vec![state.output_rect()];
    let mut scales = vec![(primary.clone(), state.output_scale())];
    for out in &live {
        names.push(out.name());
        rects.push(logical_rect(out));
        scales.push((out.name(), out.current_scale().fractional_scale()));
    }
    state.layout_outputs = names;
    state.pointer_layout = rects;
    state.output_scales = scales;
    state.bump_stamp_generation();
    // Invariant for `State::output_handle_ref`: row zero is the primary, which has no handle, and
    // rows 1.. are the live handles in the same order. The lookup detects that one-row offset by
    // name, so a secondary resolves to its own Output instead of the next one or the primary.
    debug_assert_eq!(state.layout_outputs.len(), state.output_handles.len() + 1);
    for (name, out) in state.layout_outputs[1..].iter().zip(&state.output_handles) {
        debug_assert_eq!(name, &out.name());
    }
    let mut live_names = state.layout_outputs.clone();
    live_names.push(primary);
    state.surface_outputs.retain_outputs(&live_names);
    state.refresh_window_outputs();
    // A layout change moves windows between outputs; nothing else damages the nested frame for it.
    state.request_full_redraw();
}

/// Writes `<dir>/<output>.png` for each virtual output when `FLAMEWM_DEBUG_OUTPUT_DUMP` is set. The
/// frame is built by `render::build_elements_on_output`, the per-output path the DRM backend uses, and
/// read back at the output's own mode, so the PNG shows that output at its scale. A failed output is
/// reported and skipped; the compositor keeps running.
pub(crate) fn dump_pngs(state: &State, renderer: &mut GlowRenderer) {
    let Some(dir) = std::env::var_os(DUMP_DIR_ENV).map(PathBuf::from) else {
        return;
    };
    for (output, _) in &state.debug_outputs.entries {
        let mut elements = Vec::new();
        render::build_elements_on_output(state, renderer, output, &mut elements);
        let (w, h) = output
            .current_mode()
            .map_or((0, 0), |m| (m.size.w, m.size.h));
        let size: Size<i32, Physical> = (w, h).into();
        let flipped = render::readback_is_flipped(output);
        let path = dir.join(format!("{}.png", output.name()));
        let outcome = render::with_offscreen_pixels(renderer, output, &elements, size, |pixels| {
            write_png(&path, size, pixels, flipped)
        });
        match outcome.and_then(|written| written) {
            Ok(()) => flamewm_api::diag_eprintln!(
                "flamewm-wayland: wrote output {} ({}x{}) to {}",
                output.name(),
                w,
                h,
                path.display()
            ),
            Err(error) => flamewm_api::diag_eprintln!(
                "flamewm-wayland: output dump {} failed: {error}",
                output.name()
            ),
        }
    }
}

/// Encodes a readback as an 8-bit RGB PNG. `flip_rows` reverses rows for flipped outputs, as
/// `write_ppm` does. Alpha is dropped: an output is opaque.
fn write_png(
    path: &Path,
    size: Size<i32, Physical>,
    pixels: &[u8],
    flip_rows: bool,
) -> Result<(), Box<dyn Error>> {
    let (w, h) = (size.w.max(0) as u32, size.h.max(0) as u32);
    let row = w as usize * 4;
    if row == 0 || h == 0 {
        return Err("output has no pixels to write".into());
    }
    let mut lines: Vec<&[u8]> = pixels.chunks_exact(row).collect();
    if flip_rows {
        lines.reverse();
    }
    let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
    for line in lines {
        for px in line.as_chunks::<4>().0 {
            rgb.extend_from_slice(&px[..3]);
        }
    }
    // Explicit flush: a debug build's deflate can outlast the harness's SIGTERM, and a buffered
    // header that was never flushed leaves a zero-byte file.
    let mut out = std::io::BufWriter::new(std::fs::File::create(path)?);
    {
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.write_header()?.write_image_data(&rgb)?;
    }
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(w: i32, h: i32, x: i32, y: i32) -> Spec {
        Spec {
            w,
            h,
            x,
            y,
            percent: 100,
        }
    }

    #[test]
    fn parses_size_and_origin_pairs() {
        assert_eq!(
            parse("800x600@1024,0; 640x480@0,640"),
            Ok(vec![spec(800, 600, 1024, 0), spec(640, 480, 0, 640)])
        );
        assert_eq!(parse(""), Ok(vec![]));
    }

    #[test]
    fn parses_optional_scale_percent() {
        assert_eq!(
            parse("1360x768@1536,0%100;1920x1080@0,0%125"),
            Ok(vec![
                spec(1360, 768, 1536, 0),
                Spec {
                    percent: 125,
                    ..spec(1920, 1080, 0, 0)
                },
            ])
        );
    }

    #[test]
    fn rejects_malformed_or_empty_size() {
        assert!(parse("800x600").is_err());
        assert!(parse("800@0,0").is_err());
        assert!(parse("800x600@0").is_err());
        assert!(parse("0x600@0,0").is_err());
        assert!(parse("abcx600@0,0").is_err());
        assert!(parse("800x600@0,0%99").is_err());
        assert!(parse("800x600@0,0%201").is_err());
        assert!(parse("800x600@0,0%x").is_err());
    }
}
