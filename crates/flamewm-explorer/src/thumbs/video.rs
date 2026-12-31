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
    // Paint dark sprocket holes on both edges, preserving the extracted frame.
    let edge = edge as usize;
    for y in [edge / 9, edge / 4, edge / 2, edge * 3 / 4] {
        for x in [0usize, edge - 1] {
            let at = (y * edge + x) * 4;
            canvas[at..at + 4].copy_from_slice(&[12, 12, 12, 255]);
        }
    }
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thumbs::THUMB_SIZE;

    #[test]
    fn sprocket_holes_are_visible_on_both_frame_edges() {
        let edge = THUMB_SIZE as usize;
        let canvas = decorate(vec![200; edge * edge * 4], THUMB_SIZE);
        for y in [2usize, 4, 9, 13] {
            for x in [0usize, edge - 1] {
                let at = (y * edge + x) * 4;
                assert_eq!(&canvas[at..at + 4], &[12, 12, 12, 255]);
            }
        }
    }
}
