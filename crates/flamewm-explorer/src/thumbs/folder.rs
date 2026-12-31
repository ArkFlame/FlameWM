//! Shallow directory previews assembled from a bounded set of child images.

use crate::thumbs::THUMB_SIZE;
use std::fs;
use std::path::Path;
use std::time::SystemTime;

use super::{ThumbKey, render_thumbnail_at};

const CHILD_LIMIT: usize = 3;
const SCAN_LIMIT: usize = 32;

/// Builds a folder preview from up to three direct child images. Scanning is non-recursive and
/// stops once the bounded candidate list has been collected.
#[must_use]
#[allow(dead_code)] // wrapper used by tests
pub fn render(path: &Path) -> Option<Vec<u8>> {
    render_at(path, THUMB_SIZE)
}

pub fn render_at(path: &Path, edge: u32) -> Option<Vec<u8>> {
    let mut candidates = fs::read_dir(path)
        .ok()?
        .filter_map(Result::ok)
        .take(SCAN_LIMIT)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter(|entry| {
            crate::thumbs::thumb_format(&entry.path()).is_some_and(super::ThumbFormat::is_image)
        })
        .take(CHILD_LIMIT)
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by_key(std::fs::DirEntry::file_name);
    let edge = edge as usize;
    let mut canvas = vec![0; edge * edge * 4];
    for (index, entry) in candidates.iter().enumerate() {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let key = ThumbKey {
            path: entry.path(),
            modified: metadata.modified().ok().or(Some(SystemTime::UNIX_EPOCH)),
            size: metadata.len(),
        };
        let Some(pixels) = render_thumbnail_at(&key, edge as u32, &mut || true).ready_pixels()
        else {
            continue;
        };
        let margin = edge / 6;
        let (left, top) = match index {
            0 => (margin / 2, margin),
            1 => (margin, margin / 3),
            _ => (margin * 2, margin * 2 / 3),
        };
        for y in 0..edge.saturating_sub(top) {
            for x in 0..edge.saturating_sub(left) {
                let src = (y * edge + x) * 4;
                let dst = ((top + y) * edge + left + x) * 4;
                if src + 4 <= pixels.len() && dst + 4 <= canvas.len() {
                    canvas[dst..dst + 4].copy_from_slice(&pixels[src..src + 4]);
                }
            }
        }
    }
    canvas
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[3] != 0)
        .then_some(canvas)
}
