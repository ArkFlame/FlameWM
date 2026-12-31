//! Bounded single-frame video previews for the explorer thumbnail worker.

use crate::thumbs::THUMB_SIZE;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::{ThumbFormat, thumbnail_from_bytes_at};

const TIMEOUT: Duration = Duration::from_secs(3);

/// Extracts one early frame through ffmpeg and decorates it as a film strip.
/// The caller must invoke this on the thumbnail worker, never on the UI thread.
#[must_use]
#[allow(dead_code)] // wrapper used by tests
pub fn render(path: &Path) -> Option<Vec<u8>> {
    render_at(path, THUMB_SIZE)
}

pub fn render_at(path: &Path, edge: u32) -> Option<Vec<u8>> {
    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-ss", "1", "-i"])
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &format!("scale={edge}:{edge}:force_original_aspect_ratio=decrease"),
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    loop {
        if child.try_wait().ok()?.is_some() {
            break;
        }
        if started.elapsed() >= TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let canvas = thumbnail_from_bytes_at(
        &output.stdout,
        edge,
        ThumbFormat::Raster(flamewm_image_core::ImageSourceFormat::Png),
    )?;
    Some(decorate(canvas, edge))
}

fn decorate(mut canvas: Vec<u8>, edge: u32) -> Vec<u8> {
    // Film strips down both sides of the frame itself, not of the letterboxed canvas.
    let edge = edge as usize;
    let Some((left, top, right, bottom)) = opaque_bounds(&canvas, edge) else {
        return canvas;
    };
    let band = (edge / 9).max(3).min((right - left) / 3);
    let hole = (band / 2).max(1);
    let pitch = hole * 2;
    for y in top..bottom {
        let in_hole = (y - top + hole / 2) % pitch < hole;
        for dx in 0..band {
            let inside = dx >= (band - hole) / 2 && dx < (band - hole) / 2 + hole;
            let color: [u8; 4] = if in_hole && inside {
                [225, 225, 225, 255]
            } else {
                [14, 14, 14, 255]
            };
            for x in [left + dx, right - 1 - dx] {
                let at = (y * edge + x) * 4;
                canvas[at..at + 4].copy_from_slice(&color);
            }
        }
    }
    canvas
}

/// `(left, top, right, bottom)` of the visible pixels, right and bottom exclusive.
fn opaque_bounds(canvas: &[u8], edge: usize) -> Option<(usize, usize, usize, usize)> {
    let mut bounds: Option<(usize, usize, usize, usize)> = None;
    for (at, pixel) in canvas.as_chunks::<4>().0.iter().enumerate() {
        if pixel[3] != 0 {
            let (x, y) = (at % edge, at / edge);
            let b = bounds.get_or_insert((x, y, x + 1, y + 1));
            *b = (b.0.min(x), b.1.min(y), b.2.max(x + 1), b.3.max(y + 1));
        }
    }
    bounds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thumbs::THUMB_SIZE;

    #[test]
    fn film_strips_hug_the_frame_and_leave_the_letterbox_clear() {
        let edge = THUMB_SIZE as usize;
        let mut frame = vec![0; edge * edge * 4];
        let top = edge / 4;
        frame[top * edge * 4..(edge - top) * edge * 4].fill(200);
        let canvas = decorate(frame, THUMB_SIZE);
        let pixel = |x: usize, y: usize| &canvas[(y * edge + x) * 4..(y * edge + x) * 4 + 4];
        assert_eq!(pixel(0, edge / 2)[3], 255);
        assert_eq!(pixel(0, edge / 2), pixel(edge - 1, edge / 2));
        assert_eq!(pixel(0, 0)[3], 0);
        assert_eq!(pixel(edge / 2, edge / 2), [200; 4]);
    }
}
