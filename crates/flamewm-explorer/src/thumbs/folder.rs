//! Shallow directory previews: up to four child images tiled inside a folder, as Plasma's
//! `directorythumbnail` does.

use crate::thumbs::THUMB_SIZE;
use std::fs;
use std::path::Path;
use std::time::SystemTime;

use super::{ThumbKey, render_thumbnail_at};

const TILES: usize = 2;
const CHILD_LIMIT: usize = TILES * TILES;
const SCAN_LIMIT: usize = 32;
const TAB: [u8; 4] = [114, 131, 153, 255];
const BODY: [u8; 4] = [138, 158, 181, 255];

/// Builds a folder preview from direct child images. Scanning is non-recursive and stops once
/// the bounded candidate list has been collected. `None` keeps the plain folder icon.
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
    let gap = (edge / 64).max(1);
    let (grid_left, grid_top) = (edge / 8, edge * 9 / 32);
    let tile_w = (edge * 3 / 4 - gap) / TILES;
    let tile_h = (edge * 17 / 32 - gap) / TILES;
    let mut drawn = 0;
    for entry in &candidates {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let key = ThumbKey {
            path: entry.path(),
            modified: metadata.modified().ok().or(Some(SystemTime::UNIX_EPOCH)),
            size: metadata.len(),
        };
        let Some(pixels) = render_thumbnail_at(&key, tile_w as u32, &mut || true).ready_pixels()
        else {
            continue;
        };
        let left = grid_left + drawn % TILES * (tile_w + gap);
        let top = grid_top + drawn / TILES * (tile_h + gap);
        // The child is letterboxed in a square; a tile shows its vertical middle.
        let skip = (tile_w - tile_h) / 2;
        for y in 0..tile_h {
            for x in 0..tile_w {
                let src = ((skip + y) * tile_w + x) * 4;
                let dst = ((top + y) * edge + left + x) * 4;
                if pixels.get(src + 3).is_some_and(|alpha| *alpha != 0) {
                    canvas[dst..dst + 4].copy_from_slice(&pixels[src..src + 4]);
                }
            }
        }
        drawn += 1;
    }
    (drawn > 0).then_some(canvas)
}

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
