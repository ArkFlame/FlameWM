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
    let inner = edge * 5 / 8;
    let mut canvas = vec![0; edge * edge * 4];
    // Folder body with a tab, so a folder never reads as a plain stack of pictures.
    fill(
        &mut canvas,
        edge,
        [edge / 16, edge / 8, edge / 2, edge / 4],
        TAB,
    );
    fill(
        &mut canvas,
        edge,
        [edge / 16, edge / 5, edge * 15 / 16, edge * 7 / 8],
        BODY,
    );
    let mut drawn = false;
    for (index, entry) in candidates.iter().enumerate().rev() {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let key = ThumbKey {
            path: entry.path(),
            modified: metadata.modified().ok().or(Some(SystemTime::UNIX_EPOCH)),
            size: metadata.len(),
        };
        let Some(pixels) = render_thumbnail_at(&key, inner as u32, &mut || true).ready_pixels()
        else {
            continue;
        };
        // The first child lands on top, centred; later ones peek out above and beside it.
        let step = index * (edge / 16).max(1);
        let (left, top) = (
            (edge - inner) / 2 + step,
            (edge * 9 / 32).saturating_sub(step),
        );
        for y in 0..inner.min(edge - top) {
            for x in 0..inner.min(edge - left) {
                let src = (y * inner + x) * 4;
                let dst = ((top + y) * edge + left + x) * 4;
                if pixels.get(src + 3).is_some_and(|alpha| *alpha != 0) {
                    canvas[dst..dst + 4].copy_from_slice(&pixels[src..src + 4]);
                    drawn = true;
                }
            }
        }
    }
    drawn.then_some(canvas)
}

const TAB: [u8; 4] = [150, 34, 40, 255];
const BODY: [u8; 4] = [196, 48, 54, 255];

fn fill(canvas: &mut [u8], edge: usize, [left, top, right, bottom]: [usize; 4], color: [u8; 4]) {
    for y in top..bottom {
        for pixel in canvas[(y * edge + left) * 4..(y * edge + right) * 4]
            .as_chunks_mut::<4>()
            .0
        {
            *pixel = color;
        }
    }
}
