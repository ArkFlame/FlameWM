//! Benchmarks of the desktop backdrop's per-recapture CPU work: blur, change detection, crop and
//! stamp matching. Stored sizes are those of a 1080p and a 4K output.
#![allow(clippy::items_after_statements)] // test and bench scaffolding

use super::super::backdrop_tiles::tile_grid;
use super::*;
use std::hint::black_box;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const OUTPUTS: [(usize, usize); 2] = [(1920, 1080), (3840, 2160)];
/// Stored texels: 100% blur at scale 1.
const RADIUS: f32 = 6.0;
const PAD: usize = 12;

fn noise(len: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_u32;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect()
}

fn blur(history: Option<BlurHistory>, stored: Vec<u8>, size: (usize, usize)) -> BlurHistory {
    let tiles = tile_grid(size);
    let (out, history) =
        blur_tiles(history, stored, size, RADIUS, &tiles).expect("benchmark tiles blur");
    black_box(out);
    history
}

type Fill<'a, T> = Box<dyn FnMut(&mut Vec<T>) + 'a>;

/// Asserts that every variant fills what the first (`current`) fills, then times each.
fn race<T: PartialEq + std::fmt::Debug>(
    area: &str,
    scale: usize,
    mut variants: Vec<(&str, Fill<'_, T>)>,
) {
    let (mut want, mut got) = (Vec::new(), Vec::new());
    (variants[0].1)(&mut want);
    for (name, fill) in &mut variants {
        fill(&mut got);
        assert!(got == want, "{area} {name} differs from current");
    }
    for (name, fill) in &mut variants {
        harness::bench(area, name, scale, || {
            fill(&mut got);
            black_box(&got);
        });
    }
}

fn image(size: (usize, usize), pixels: Vec<u8>) -> RgbaImage {
    RgbaImage {
        width: size.0 as u32,
        height: size.1 as u32,
        pixels,
    }
}

/// Appends the blur of `tile` of `source` to `out`.
fn frost(scratch: &mut BlurScratch, source: &RgbaImage, tile: TileRect, out: &mut Vec<u8>) {
    let rect = ImageRect {
        x: tile.x as i32,
        y: tile.y as i32,
        width: tile.w as u32,
        height: tile.h as u32,
    };
    frosted_backdrop_append(scratch, source, rect, RADIUS, out);
}

/// The kept blurred tiles of `history`, in grid order, with the `dirty` ones blurred again.
fn patch(
    out: &mut Vec<u8>,
    scratch: &mut BlurScratch,
    source: &RgbaImage,
    history: &BlurHistory,
    mut dirty: impl FnMut(TileRect) -> bool,
) {
    out.clear();
    for (tile, pixels) in &history.tiles {
        if dirty(*tile) {
            frost(scratch, source, *tile, out);
        } else {
            out.extend_from_slice(pixels);
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_backdrop_reblur() {
    let pad = (2.0 * RADIUS).ceil() as usize;
    for dims in OUTPUTS {
        let size = stored_size(dims);
        let (sw, sh) = size;
        let stored = noise(sw * sh * 4);
        let history = blur(None, stored.clone(), size);
        // One terminal line: 8 stored rows, a quarter of the width.
        let mut line = stored.clone();
        for row in sh / 2..sh / 2 + 8 {
            for byte in &mut line[row * sw * 4..][..sw] {
                *byte = byte.wrapping_add(1);
            }
        }
        let tiles = tile_grid(size);
        let source = image(size, line.clone());
        let (stored, line, history, tiles, source) = (&stored, &line, &history, &tiles, &source);
        // Whether the padded window of `tile` meets the texel box `[x0, y0, x1, y1)`.
        let meets = move |t: TileRect, b: [usize; 4]| {
            t.x.saturating_sub(pad) < b[2]
                && t.x + t.w + pad > b[0]
                && t.y.saturating_sub(pad) < b[3]
                && t.y + t.h + pad > b[1]
        };
        let changed_row =
            move |row: usize| stored[row * sw * 4..][..sw * 4] != line[row * sw * 4..][..sw * 4];
        let variants: Vec<(&str, Fill<'_, u8>)> = vec![
            (
                "current",
                Box::new(move |out: &mut Vec<u8>| {
                    let (got, _) =
                        blur_tiles(Some(history.clone()), line.clone(), size, RADIUS, tiles)
                            .expect("benchmark tiles blur");
                    *out = got;
                }),
            ),
            (
                "tiles_without_history",
                Box::new(move |out: &mut Vec<u8>| {
                    let (got, _) = blur_tiles(None, line.clone(), size, RADIUS, tiles)
                        .expect("benchmark tiles blur");
                    *out = got;
                }),
            ),
            (
                "fresh_scratch_per_call",
                Box::new(move |out: &mut Vec<u8>| {
                    let mut scratch = BlurScratch::new();
                    out.clear();
                    for &t in tiles {
                        frost(&mut scratch, source, t, out);
                    }
                }),
            ),
            (
                "fresh_scratch_per_tile",
                Box::new(move |out: &mut Vec<u8>| {
                    out.clear();
                    for &t in tiles {
                        frost(&mut BlurScratch::new(), source, t, out);
                    }
                }),
            ),
            ("borrowed_history_window_compare", {
                let mut scratch = BlurScratch::new();
                Box::new(move |out: &mut Vec<u8>| {
                    patch(out, &mut scratch, source, history, |t| {
                        !window_unchanged(stored, line, size, t, pad)
                    });
                })
            }),
            ("dirty_by_row_diff", {
                let mut scratch = BlurScratch::new();
                Box::new(move |out: &mut Vec<u8>| {
                    let rows: Vec<bool> = (0..sh).map(changed_row).collect();
                    patch(out, &mut scratch, source, history, |t| {
                        rows[t.y.saturating_sub(pad)..(t.y + t.h + pad).min(sh)].contains(&true)
                    });
                })
            }),
            ("dirty_by_changed_bbox", {
                let mut scratch = BlurScratch::new();
                Box::new(move |out: &mut Vec<u8>| {
                    let mut b = [sw, sh, 0, 0];
                    for row in (0..sh).filter(|&row| changed_row(row)) {
                        for x in 0..sw {
                            let at = (row * sw + x) * 4;
                            if stored[at..at + 4] != line[at..at + 4] {
                                b = [
                                    b[0].min(x),
                                    b[1].min(row),
                                    b[2].max(x + 1),
                                    b[3].max(row + 1),
                                ];
                            }
                        }
                    }
                    patch(out, &mut scratch, source, history, |t| meets(t, b));
                })
            }),
            ("flat_copy_patched_in_place", {
                let mut scratch = BlurScratch::new();
                let flat: Vec<u8> = history
                    .tiles
                    .iter()
                    .flat_map(|(_, p)| p.iter().copied())
                    .collect();
                let mut one = Vec::new();
                Box::new(move |out: &mut Vec<u8>| {
                    out.clone_from(&flat);
                    let mut start = 0;
                    for &t in tiles {
                        let len = t.w * t.h * 4;
                        if !window_unchanged(stored, line, size, t, pad) {
                            one.clear();
                            frost(&mut scratch, source, t, &mut one);
                            out[start..start + len].copy_from_slice(&one);
                        }
                        start += len;
                    }
                })
            }),
            ("vec_per_tile_then_concat", {
                let mut scratch = BlurScratch::new();
                Box::new(move |out: &mut Vec<u8>| {
                    let parts: Vec<Vec<u8>> = tiles
                        .iter()
                        .map(|&t| {
                            let mut part = Vec::new();
                            frost(&mut scratch, source, t, &mut part);
                            part
                        })
                        .collect();
                    *out = parts.concat();
                })
            }),
            (
                "four_scoped_threads",
                Box::new(move |out: &mut Vec<u8>| {
                    let parts: Vec<Vec<u8>> = std::thread::scope(|scope| {
                        let workers: Vec<_> = tiles
                            .chunks(tiles.len().div_ceil(4))
                            .map(|chunk| {
                                scope.spawn(move || {
                                    let mut scratch = BlurScratch::new();
                                    let mut part = Vec::new();
                                    for &t in chunk {
                                        frost(&mut scratch, source, t, &mut part);
                                    }
                                    part
                                })
                            })
                            .collect();
                        workers
                            .into_iter()
                            .map(|w| w.join().expect("blur worker"))
                            .collect()
                    });
                    *out = parts.concat();
                }),
            ),
        ];
        race("backdrop_reblur", dims.0, variants);
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_backdrop_change_detection() {
    for dims in OUTPUTS {
        let size = stored_size(dims);
        let (sw, sh) = size;
        let old = noise(sw * sh * 4);
        let mut new = old.clone();
        // A few changed texels, so both answers occur among the tiles.
        for (x, y) in [(5, 5), (sw / 2, sh / 2), (sw - 1, sh - 1)] {
            new[(y * sw + x) * 4] ^= 1;
        }
        let tiles = tile_grid(size);
        let (old, new, tiles) = (&old, &new, &tiles);
        // The padded window of a tile: texel columns and rows.
        let window = move |t: TileRect| {
            (
                t.x.saturating_sub(PAD)..(t.x + t.w + PAD).min(sw),
                t.y.saturating_sub(PAD)..(t.y + t.h + PAD).min(sh),
            )
        };
        let line = move |data: &'_ [u8], row: usize, cols: &std::ops::Range<usize>| {
            data[(row * sw + cols.start) * 4..(row * sw + cols.end) * 4].to_owned()
        };
        // Byte offsets of one window row.
        let span = move |row: usize, cols: &std::ops::Range<usize>| {
            (row * sw + cols.start) * 4..(row * sw + cols.end) * 4
        };
        let differs = move |x: usize, y: usize| {
            let at = (y * sw + x) * 4;
            old[at..at + 4] != new[at..at + 4]
        };
        let per_tile = move |out: &mut Vec<bool>, same: &dyn Fn(TileRect) -> bool| {
            out.clear();
            out.extend(black_box(tiles).iter().map(|&t| same(t)));
        };
        let variants: Vec<(&str, Fill<'_, bool>)> = vec![
            (
                "current",
                Box::new(move |out: &mut Vec<bool>| {
                    per_tile(out, &|t| window_unchanged(old, new, size, t, PAD));
                }),
            ),
            (
                "copied_rows",
                Box::new(move |out: &mut Vec<bool>| {
                    per_tile(out, &|t| {
                        let (cols, mut rows) = window(t);
                        rows.all(|row| line(old, row, &cols) == line(new, row, &cols))
                    });
                }),
            ),
            (
                "bytewise",
                Box::new(move |out: &mut Vec<bool>| {
                    per_tile(out, &|t| {
                        let (cols, mut rows) = window(t);
                        rows.all(|row| {
                            old[span(row, &cols)]
                                .iter()
                                .eq(new[span(row, &cols)].iter())
                        })
                    });
                }),
            ),
            (
                "u64_words",
                Box::new(move |out: &mut Vec<bool>| {
                    per_tile(out, &|t| {
                        let (cols, mut rows) = window(t);
                        rows.all(|row| {
                            let (a, at) = old[span(row, &cols)].as_chunks::<8>();
                            let (b, bt) = new[span(row, &cols)].as_chunks::<8>();
                            a.iter()
                                .zip(b)
                                .all(|(a, b)| u64::from_ne_bytes(*a) == u64::from_ne_bytes(*b))
                                && at == bt
                        })
                    });
                }),
            ),
            (
                "xor_or_fold",
                Box::new(move |out: &mut Vec<bool>| {
                    per_tile(out, &|t| {
                        let (cols, rows) = window(t);
                        rows.fold(0_u8, |acc, row| {
                            old[span(row, &cols)]
                                .iter()
                                .zip(&new[span(row, &cols)])
                                .fold(acc, |acc, (a, b)| acc | (a ^ b))
                        }) == 0
                    });
                }),
            ),
            (
                "pixel_chunks_64",
                Box::new(move |out: &mut Vec<bool>| {
                    per_tile(out, &|t| {
                        let (cols, mut rows) = window(t);
                        rows.all(|row| {
                            old[span(row, &cols)]
                                .chunks(64)
                                .zip(new[span(row, &cols)].chunks(64))
                                .all(|(a, b)| a == b)
                        })
                    });
                }),
            ),
            (
                "bottom_row_first",
                Box::new(move |out: &mut Vec<bool>| {
                    per_tile(out, &|t| {
                        let (cols, rows) = window(t);
                        rows.rev()
                            .all(|row| old[span(row, &cols)] == new[span(row, &cols)])
                    });
                }),
            ),
            (
                "whole_eq_shortcut",
                Box::new(move |out: &mut Vec<bool>| {
                    let equal = black_box(old) == black_box(new);
                    per_tile(out, &|t| equal || window_unchanged(old, new, size, t, PAD));
                }),
            ),
            (
                "row_flags_then_columns",
                Box::new(move |out: &mut Vec<bool>| {
                    let dirty: Vec<bool> = (0..sh)
                        .map(|row| old[span(row, &(0..sw))] != new[span(row, &(0..sw))])
                        .collect();
                    per_tile(out, &|t| {
                        let (cols, mut rows) = window(t);
                        rows.all(|row| {
                            !dirty[row] || old[span(row, &cols)] == new[span(row, &cols)]
                        })
                    });
                }),
            ),
            (
                "difference_list",
                Box::new(move |out: &mut Vec<bool>| {
                    let mut list = Vec::new();
                    for y in 0..sh {
                        if old[span(y, &(0..sw))] != new[span(y, &(0..sw))] {
                            list.extend((0..sw).filter(|&x| differs(x, y)).map(|x| (x, y)));
                        }
                    }
                    per_tile(out, &|t| {
                        let (cols, rows) = window(t);
                        !list
                            .iter()
                            .any(|(x, y)| cols.contains(x) && rows.contains(y))
                    });
                }),
            ),
            (
                "summed_area_table",
                Box::new(move |out: &mut Vec<bool>| {
                    let stride = sw + 1;
                    let mut sum = vec![0_u32; stride * (sh + 1)];
                    for y in 0..sh {
                        let mut run = 0;
                        for x in 0..sw {
                            run += u32::from(differs(x, y));
                            sum[(y + 1) * stride + x + 1] = sum[y * stride + x + 1] + run;
                        }
                    }
                    per_tile(out, &|t| {
                        let (c, r) = window(t);
                        sum[r.end * stride + c.end] + sum[r.start * stride + c.start]
                            == sum[r.start * stride + c.end] + sum[r.end * stride + c.start]
                    });
                }),
            ),
        ];
        race("backdrop_change", dims.0, variants);
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_backdrop_assemble() {
    for dims in OUTPUTS {
        let (sw, sh) = stored_size(dims);
        let parts = ReducedBytes {
            quarter: noise(dims.0 / DESKTOP_SCALE * (dims.1 / DESKTOP_SCALE) * 4),
            bottom: Vec::new(),
            right: Vec::new(),
        };
        let parts = &parts;
        // Both outputs are whole blocks, so the stored image is the quarter readback.
        let len = sw * sh * 4;
        assert_eq!(parts.quarter.len(), len);
        let row = sw * 4;
        let variants: Vec<(&str, Fill<'_, u8>)> = vec![
            (
                "current",
                Box::new(move |out: &mut Vec<u8>| {
                    *out = assemble_reduced(dims, black_box(parts)).expect("sizes match");
                }),
            ),
            (
                "to_vec",
                Box::new(move |out: &mut Vec<u8>| *out = black_box(parts).quarter.clone()),
            ),
            (
                "reused_extend",
                Box::new(move |out: &mut Vec<u8>| {
                    out.clear();
                    out.extend_from_slice(&black_box(parts).quarter);
                }),
            ),
            (
                "zeroed_then_copy",
                Box::new(move |out: &mut Vec<u8>| {
                    let mut stored = vec![0_u8; len];
                    stored.copy_from_slice(&black_box(parts).quarter);
                    *out = stored;
                }),
            ),
            (
                "row_extend",
                Box::new(move |out: &mut Vec<u8>| {
                    let mut stored = Vec::with_capacity(len);
                    for source in black_box(parts).quarter.chunks_exact(row) {
                        stored.extend_from_slice(source);
                    }
                    *out = stored;
                }),
            ),
            (
                "rows_concat",
                Box::new(move |out: &mut Vec<u8>| {
                    let rows: Vec<&[u8]> = black_box(parts).quarter.chunks_exact(row).collect();
                    *out = rows.concat();
                }),
            ),
            (
                "iter_copied",
                Box::new(move |out: &mut Vec<u8>| {
                    *out = black_box(parts).quarter.clone();
                }),
            ),
            (
                "pixel_flatten",
                Box::new(move |out: &mut Vec<u8>| {
                    *out = black_box(parts).quarter.as_chunks::<4>().0.concat();
                }),
            ),
            (
                "u64_word_extend",
                Box::new(move |out: &mut Vec<u8>| {
                    let (words, tail) = black_box(parts).quarter.as_chunks::<8>();
                    let mut stored = Vec::with_capacity(len);
                    for word in words {
                        stored.extend_from_slice(&u64::from_ne_bytes(*word).to_ne_bytes());
                    }
                    stored.extend_from_slice(tail);
                    *out = stored;
                }),
            ),
            (
                "two_scoped_threads",
                Box::new(move |out: &mut Vec<u8>| {
                    let mut stored = vec![0_u8; len];
                    let (top, low) = stored.split_at_mut(len / 2);
                    let (a, b) = black_box(parts).quarter.split_at(len / 2);
                    std::thread::scope(|scope| {
                        scope.spawn(move || top.copy_from_slice(a));
                        low.copy_from_slice(b);
                    });
                    *out = stored;
                }),
            ),
        ];
        race("backdrop_assemble", dims.0, variants);
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_backdrop_titlebar_crop() {
    const HEIGHT: usize = 28;
    const ORIGIN_Y: usize = 100;
    for dims in OUTPUTS {
        let (sw, sh) = stored_size(dims);
        let pixels = noise(sw * sh * 4);
        let pixels = &pixels;
        let width = dims.0;
        let scale = DESKTOP_SCALE as f32;
        // `(low texel, high texel, 10-bit weight)` of an output coordinate.
        let axis = move |at: usize, src: usize, stored: usize| {
            let o = (at as f32).clamp(0.0, (src - 1) as f32);
            let f = ((o + 0.5) / scale - 0.5).clamp(0.0, (stored - 1) as f32);
            let low = f as usize;
            (
                low,
                (low + 1).min(stored - 1),
                ((f - low as f32) * 1024.0 + 0.5) as u32,
            )
        };
        let column = move |x: usize| axis(x, dims.0, sw);
        let line = move |y: usize| axis(ORIGIN_Y + y, dims.1, sh);
        let texel = move |x: usize, y: usize, c: usize| u32::from(pixels[(y * sw + x) * 4 + c]);
        let round = |sum: u32| ((sum + (1 << 19)) >> 20) as u8;
        // Both source rows resampled horizontally, then blended.
        let resample = move |y: usize, columns: &[(usize, usize, u32)], out: &mut Vec<u32>| {
            out.clear();
            for &(x0, x1, tx) in columns {
                out.extend((0..4).map(|c| texel(x0, y, c) * (1024 - tx) + texel(x1, y, c) * tx));
            }
        };
        let columns: Vec<(usize, usize, u32)> = (0..width).map(column).collect();
        let columns = &columns;
        let used = columns.last().map_or(0, |c| c.1 + 1);
        let variants: Vec<(&str, Fill<'_, u8>)> = vec![
            (
                "current",
                Box::new(move |out: &mut Vec<u8>| {
                    *out = crop_capture(pixels, dims, (0, ORIGIN_Y as i32), width, HEIGHT, 1.0);
                }),
            ),
            (
                "scalar_per_pixel",
                Box::new(move |out: &mut Vec<u8>| {
                    out.clear();
                    for y in 0..HEIGHT {
                        for x in 0..width {
                            let (x0, x1, tx) = column(x);
                            let (y0, y1, ty) = line(y);
                            for c in 0..4 {
                                let a = texel(x0, y0, c) * (1024 - ty) + texel(x0, y1, c) * ty;
                                let b = texel(x1, y0, c) * (1024 - ty) + texel(x1, y1, c) * ty;
                                out.push(round(a * (1024 - tx) + b * tx));
                            }
                        }
                    }
                }),
            ),
            (
                "four_tap_weights",
                Box::new(move |out: &mut Vec<u8>| {
                    out.clear();
                    for y in 0..HEIGHT {
                        let (y0, y1, ty) = line(y);
                        for &(x0, x1, tx) in columns {
                            let w = [
                                (1024 - tx) * (1024 - ty),
                                tx * (1024 - ty),
                                (1024 - tx) * ty,
                                tx * ty,
                            ];
                            out.extend((0..4).map(|c| {
                                round(
                                    texel(x0, y0, c) * w[0]
                                        + texel(x1, y0, c) * w[1]
                                        + texel(x0, y1, c) * w[2]
                                        + texel(x1, y1, c) * w[3],
                                )
                            }));
                        }
                    }
                }),
            ),
            (
                "horizontal_then_vertical",
                Box::new({
                    let (mut top, mut bottom) = (Vec::new(), Vec::new());
                    move |out: &mut Vec<u8>| {
                        out.clear();
                        for y in 0..HEIGHT {
                            let (y0, y1, ty) = line(y);
                            resample(y0, columns, &mut top);
                            resample(y1, columns, &mut bottom);
                            out.extend(
                                top.iter()
                                    .zip(&bottom)
                                    .map(|(&a, &b)| round(a * (1024 - ty) + b * ty)),
                            );
                        }
                    }
                }),
            ),
            (
                "resampled_row_cache",
                Box::new({
                    let mut rows: Vec<(usize, Vec<u32>)> = Vec::new();
                    move |out: &mut Vec<u8>| {
                        out.clear();
                        rows.clear();
                        for y in 0..HEIGHT {
                            let (y0, y1, ty) = line(y);
                            for wanted in [y0, y1] {
                                if !rows.iter().any(|r| r.0 == wanted) {
                                    let mut row = Vec::new();
                                    resample(wanted, columns, &mut row);
                                    rows.push((wanted, row));
                                }
                            }
                            let find = |wanted| {
                                &rows.iter().find(|r| r.0 == wanted).expect("cached row").1
                            };
                            out.extend(
                                find(y0)
                                    .iter()
                                    .zip(find(y1))
                                    .map(|(&a, &b)| round(a * (1024 - ty) + b * ty)),
                            );
                        }
                    }
                }),
            ),
            (
                "vertical_row_fresh_columns",
                Box::new(move |out: &mut Vec<u8>| {
                    out.clear();
                    let fresh: Vec<_> = (0..width).map(column).collect();
                    let mut blended = vec![0_u32; used * 4];
                    for y in 0..HEIGHT {
                        let (y0, y1, ty) = line(y);
                        for (at, value) in blended.iter_mut().enumerate() {
                            *value = u32::from(pixels[y0 * sw * 4 + at]) * (1024 - ty)
                                + u32::from(pixels[y1 * sw * 4 + at]) * ty;
                        }
                        for &(x0, x1, tx) in &fresh {
                            out.extend((0..4).map(|c| {
                                round(blended[x0 * 4 + c] * (1024 - tx) + blended[x1 * 4 + c] * tx)
                            }));
                        }
                    }
                }),
            ),
            (
                "u32x4_blended_texels",
                Box::new({
                    let mut blended: Vec<[u32; 4]> = Vec::new();
                    move |out: &mut Vec<u8>| {
                        out.clear();
                        for y in 0..HEIGHT {
                            let (y0, y1, ty) = line(y);
                            blended.clear();
                            blended.extend((0..used).map(|x| {
                                std::array::from_fn::<u32, 4, _>(|c| {
                                    texel(x, y0, c) * (1024 - ty) + texel(x, y1, c) * ty
                                })
                            }));
                            for &(x0, x1, tx) in columns {
                                let (a, b) = (blended[x0], blended[x1]);
                                out.extend_from_slice(&std::array::from_fn::<u8, 4, _>(|c| {
                                    round(a[c] * (1024 - tx) + b[c] * tx)
                                }));
                            }
                        }
                    }
                }),
            ),
            (
                "swar_two_lanes",
                Box::new(move |out: &mut Vec<u8>| {
                    out.clear();
                    let lanes = |x: usize, y: usize, c: usize| {
                        u64::from(texel(x, y, c)) | (u64::from(texel(x, y, c + 2)) << 32)
                    };
                    for y in 0..HEIGHT {
                        let (y0, y1, ty) = line(y);
                        let ty = u64::from(ty);
                        for &(x0, x1, tx) in columns {
                            let tx = u64::from(tx);
                            let mix = |c: usize| {
                                let a = lanes(x0, y0, c) * (1024 - ty) + lanes(x0, y1, c) * ty;
                                let b = lanes(x1, y0, c) * (1024 - ty) + lanes(x1, y1, c) * ty;
                                a * (1024 - tx) + b * tx + ((1 << 19) | (1 << 51))
                            };
                            let (rb, ga) = (mix(0), mix(1));
                            out.extend_from_slice(&[
                                (rb >> 20) as u8,
                                (ga >> 20) as u8,
                                (rb >> 52) as u8,
                                (ga >> 52) as u8,
                            ]);
                        }
                    }
                }),
            ),
            (
                "column_major",
                Box::new(move |out: &mut Vec<u8>| {
                    out.clear();
                    out.resize(width * HEIGHT * 4, 0);
                    let rows: Vec<_> = (0..HEIGHT).map(line).collect();
                    for (x, &(x0, x1, tx)) in columns.iter().enumerate() {
                        for (y, &(y0, y1, ty)) in rows.iter().enumerate() {
                            for c in 0..4 {
                                let a = texel(x0, y0, c) * (1024 - ty) + texel(x0, y1, c) * ty;
                                let b = texel(x1, y0, c) * (1024 - ty) + texel(x1, y1, c) * ty;
                                out[(y * width + x) * 4 + c] = round(a * (1024 - tx) + b * tx);
                            }
                        }
                    }
                }),
            ),
            (
                "four_scoped_threads",
                Box::new(move |out: &mut Vec<u8>| {
                    out.clear();
                    out.resize(width * HEIGHT * 4, 0);
                    std::thread::scope(|scope| {
                        for (band, chunk) in out.chunks_mut(width * 4 * 7).enumerate() {
                            scope.spawn(move || {
                                for (dy, row) in chunk.chunks_exact_mut(width * 4).enumerate() {
                                    let (y0, y1, ty) = line(band * 7 + dy);
                                    for (pixel, &(x0, x1, tx)) in
                                        row.as_chunks_mut::<4>().0.iter_mut().zip(columns)
                                    {
                                        for (c, value) in pixel.iter_mut().enumerate() {
                                            let a = texel(x0, y0, c) * (1024 - ty)
                                                + texel(x0, y1, c) * ty;
                                            let b = texel(x1, y0, c) * (1024 - ty)
                                                + texel(x1, y1, c) * ty;
                                            *value = round(a * (1024 - tx) + b * tx);
                                        }
                                    }
                                }
                            });
                        }
                    });
                }),
            ),
        ];
        race("backdrop_crop", dims.0, variants);
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_backdrop_stamp_match() {
    for windows in [8_i32, 64] {
        let samplers: Vec<Sampler> = (0..windows)
            .map(|i| Sampler {
                rect: Rectangle::new((i * 20, i * 10).into(), (800, 100).into()),
                z: i as u32,
            })
            .collect();
        let mut cached: Vec<StampEntry> = (0..windows)
            .map(|i| ((i * 20, i * 10, 800, 600), CommitCounter::default()))
            .collect();
        let current = cached.clone();
        harness::bench("backdrop_stamp", "unchanged", windows as usize, || {
            black_box(
                match_samplers(
                    &samplers,
                    &mut cached,
                    current
                        .iter()
                        .enumerate()
                        .map(|(z, (rect, commit))| (*rect, *commit, z as u32)),
                    |_, _| StampDamage::Unknown,
                )
                .is_some(),
            );
        });

        // Nothing changed, so every variant below answers like `match_samplers`: a match.
        type Same = fn(&[StampEntry], &[StampEntry]) -> bool;
        let variants: [(&str, Same); 9] = [
            ("slice_eq", |a, b| a == b),
            ("iter_eq", |a, b| a.iter().eq(b.iter())),
            ("zip_all", |a, b| {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x == y)
            }),
            ("index_loop", |a, b| {
                if a.len() != b.len() {
                    return false;
                }
                for i in 0..a.len() {
                    if a[i] != b[i] {
                        return false;
                    }
                }
                true
            }),
            ("rects_then_commits", |a, b| {
                a.len() == b.len()
                    && a.iter().zip(b).all(|(x, y)| x.0 == y.0)
                    && a.iter().zip(b).all(|(x, y)| x.1 == y.1)
            }),
            ("no_early_exit", |a, b| {
                a.len() == b.len() && a.iter().zip(b).fold(true, |same, (x, y)| same && (x == y))
            }),
            ("chunks8", |a, b| {
                a.len() == b.len() && a.chunks(8).zip(b.chunks(8)).all(|(x, y)| x == y)
            }),
            ("first_mismatch", |a, b| {
                a.len() == b.len() && a.iter().zip(b).position(|(x, y)| x != y).is_none()
            }),
            ("reverse_walk", |a, b| {
                a.len() == b.len() && a.iter().rev().zip(b.iter().rev()).all(|(x, y)| x == y)
            }),
        ];
        for (name, same) in variants {
            assert!(same(&cached, &current), "{name}");
            harness::bench("backdrop_stamp", name, windows as usize, || {
                black_box(same(black_box(&cached), black_box(&current)));
            });
        }
    }
}
