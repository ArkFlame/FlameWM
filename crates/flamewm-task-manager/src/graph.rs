//! Small line graphs for the metric cards: a one-minute history per series, drawn into one
//! straight-alpha RGBA raster per card on each sample. No per-frame state beyond the history.

pub const WIDTH: u32 = 208;
pub const HEIGHT: u32 = 88;
pub const SAMPLES: usize = 60;

const GRID: [u8; 4] = [255, 255, 255, 22];
const AREA_ALPHA: u8 = 52;

/// Fixed-size ring: `SAMPLES` values with an O(1) push and no shifting or reallocation.
pub struct History {
    values: [f32; SAMPLES],
    /// Number of valid entries, at most `SAMPLES`.
    len: usize,
    /// Physical slot that the next push overwrites.
    head: usize,
    /// Most recent sanitized value.
    last: f32,
    /// Trailing run of pushes equal to `last`, capped at `SAMPLES`.
    run: usize,
}

impl Default for History {
    fn default() -> Self {
        Self {
            values: [0.0; SAMPLES],
            len: 0,
            head: 0,
            last: 0.0,
            run: 0,
        }
    }
}

impl History {
    /// Appends one sample. Returns `false` when the logical history is unchanged, which only happens
    /// when the whole window already holds this value: a flat idle line then needs no redraw.
    pub fn push(&mut self, value: f32) -> bool {
        let value = if value.is_finite() {
            value.max(0.0)
        } else {
            0.0
        };
        let unchanged = self.run == SAMPLES && self.last == value;
        let same = self.len > 0 && self.last == value;
        self.run = if same { (self.run + 1).min(SAMPLES) } else { 1 };
        self.last = value;
        self.values[self.head] = value;
        self.head = (self.head + 1) % SAMPLES;
        if self.len < SAMPLES {
            self.len += 1;
        }
        !unchanged
    }

    /// Logical order, oldest sample first. Two slice walks instead of a modulo per element:
    /// `copy_in_order` and `peak` run for every drawn series on every sample.
    fn in_order(&self) -> impl Iterator<Item = f32> + '_ {
        let start = (self.head + SAMPLES - self.len) % SAMPLES;
        self.values[start..]
            .iter()
            .chain(self.values[..start].iter())
            .copied()
            .take(self.len)
    }

    /// Copies the history in logical order into `out`; returns the number of written entries.
    fn copy_in_order(&self, out: &mut [f32; SAMPLES]) -> usize {
        let mut count = 0;
        for (slot, value) in out.iter_mut().zip(self.in_order()) {
            *slot = value;
            count += 1;
        }
        count
    }

    pub fn peak(&self) -> f32 {
        self.in_order().fold(0.0, f32::max)
    }
}

/// One series of a graph: its history, its colour and whether the area under it is filled.
pub struct Series<'a> {
    pub history: &'a History,
    pub rgb: u32,
    pub filled: bool,
}

/// Draws `series` over a faint grid, each value scaled against `full_scale`, newest sample at
/// the right edge. `pixels` is reused: clearing and resizing keeps its capacity, so a visible
/// task manager redraws its three graphs every sample without allocating a fresh raster.
pub fn render_into(series: &[Series<'_>], full_scale: f32, pixels: &mut Vec<u8>) {
    let (width, height) = (WIDTH as usize, HEIGHT as usize);
    pixels.clear();
    pixels.resize(width * height * 4, 0);
    for quarter in 1..4 {
        let y = height * quarter / 4;
        for x in (0..width).step_by(2) {
            blend(&mut pixels[..], x, y, GRID);
        }
    }
    let scale = if full_scale > 0.0 { full_scale } else { 1.0 };
    let step = (width - 1) as f32 / (SAMPLES - 1) as f32;
    let mut values = [0.0_f32; SAMPLES];
    for line in series {
        let count = line.history.copy_in_order(&mut values);
        if count == 0 {
            continue;
        }
        let values = &values[..count];
        let [r, g, b] = [
            (line.rgb >> 16) as u8,
            (line.rgb >> 8) as u8,
            line.rgb as u8,
        ];
        let first_x = (width - 1) as f32 - (values.len() - 1) as f32 * step;
        let y_of = |value: f32| (height - 1) as f32 * (1.0 - (value / scale).clamp(0.0, 1.0));
        let mut previous_y: Option<usize> = None;
        for x in first_x.ceil().max(0.0) as usize..width {
            let position = (x as f32 - first_x) / step;
            let index = (position.floor() as usize).min(values.len() - 1);
            let next = (index + 1).min(values.len() - 1);
            let blend_factor = position - index as f32;
            let value = values[index] + (values[next] - values[index]) * blend_factor;
            let y = y_of(value).round() as usize;
            if line.filled {
                fill_below(pixels, x, y, [r, g, b, AREA_ALPHA]);
            }
            let (top, bottom) = previous_y.map_or((y, y), |last| (last.min(y), last.max(y)));
            for line_y in top..=(bottom + 1).min(height - 1) {
                store(pixels, x, line_y, [r, g, b, 255]);
            }
            previous_y = Some(y);
        }
    }
}

/// Writes one opaque pixel. The line pass is always opaque, so it needs no blend: the old path
/// went through the source-over fast path for every line pixel of every column.
fn store(pixels: &mut [u8], x: usize, y: usize, source: [u8; 4]) {
    let index = (y * WIDTH as usize + x) * 4;
    if let Some(target) = pixels.get_mut(index..index + 4) {
        target.copy_from_slice(&source);
    }
}

/// Fills one column from `top` down with the translucent area colour. The raster is cleared
/// before the series are drawn, so only the grid dots are non-empty here: the common pixel is a
/// plain 4-byte store, not a full source-over with floats. The area is the widest per-sample
/// drawing primitive (~half the raster per filled card), so this is the one that matters.
fn fill_below(pixels: &mut [u8], x: usize, top: usize, source: [u8; 4]) {
    let stride = WIDTH as usize * 4;
    let mut index = top * stride + x * 4;
    while index + 4 <= pixels.len() {
        let target = &mut pixels[index..index + 4];
        if target[3] == 0 {
            target.copy_from_slice(&source);
        } else {
            blend_pixel(target, source);
        }
        index += stride;
    }
}

fn blend(pixels: &mut [u8], x: usize, y: usize, source: [u8; 4]) {
    let index = (y * WIDTH as usize + x) * 4;
    let Some(target) = pixels.get_mut(index..index + 4) else {
        return;
    };
    blend_pixel(target, source);
}

/// Source-over of one pixel into `target`.
fn blend_pixel(target: &mut [u8], source: [u8; 4]) {
    // An opaque line and an empty pixel both resolve to the source exactly; skipping the
    // floating-point source-over for them removes most of the per-sample graph math.
    if source[3] == 255 || (source[3] != 0 && target[3] == 0) {
        target.copy_from_slice(&source);
        return;
    }
    let source_alpha = f32::from(source[3]) / 255.0;
    let target_alpha = f32::from(target[3]) / 255.0;
    let alpha = source_alpha + target_alpha * (1.0 - source_alpha);
    if alpha <= 0.0 {
        return;
    }
    for channel in 0..3 {
        let mixed = (f32::from(source[channel]) * source_alpha
            + f32::from(target[channel]) * target_alpha * (1.0 - source_alpha))
            / alpha;
        target[channel] = mixed.round() as u8;
    }
    target[3] = (alpha * 255.0).round() as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test-only convenience: draws into a fresh raster through the reuse path.
    fn raster(series: &[Series<'_>], full_scale: f32) -> Vec<u8> {
        let mut pixels = Vec::new();
        render_into(series, full_scale, &mut pixels);
        pixels
    }

    #[test]
    fn history_keeps_one_minute_and_rejects_bad_values() {
        let mut history = History::default();
        for value in 0..100 {
            history.push(value as f32);
        }
        history.push(f32::NAN);
        history.push(-4.0);
        assert_eq!(history.len, SAMPLES);
        assert_eq!(history.in_order().last(), Some(0.0));
        assert_eq!(history.peak(), 99.0);
    }

    #[test]
    fn flat_full_history_reports_no_change_until_a_value_moves() {
        let mut history = History::default();
        // Filling the window changes the logical history on every push.
        for _ in 0..SAMPLES {
            assert!(history.push(0.0));
        }
        // A full window of zeros pushing zero again is the same picture: no redraw.
        assert!(!history.push(0.0));
        assert!(!history.push(-3.0));
        // Any different value changes the window, and it stays changed while the old one ages out.
        assert!(history.push(5.0));
        assert!(history.push(0.0));
        for _ in 0..SAMPLES {
            history.push(0.0);
        }
        assert!(!history.push(0.0));
    }

    #[test]
    fn full_value_draws_the_line_at_the_top_right() {
        let mut history = History::default();
        history.push(100.0);
        history.push(100.0);
        let pixels = raster(
            &[Series {
                history: &history,
                rgb: 0x0012_3456,
                filled: true,
            }],
            100.0,
        );
        let top_right = ((WIDTH - 1) * 4) as usize;
        assert_eq!(&pixels[top_right..top_right + 4], &[0x12, 0x34, 0x56, 255]);
        assert_eq!(pixels.len(), (WIDTH * HEIGHT * 4) as usize);
        assert_eq!(pixels[3], 0);
    }

    #[test]
    fn empty_graph_is_only_the_grid() {
        let pixels = raster(&[], 0.0);
        let grid_row = (HEIGHT as usize / 4) * WIDTH as usize * 4;
        assert_eq!(pixels[grid_row + 3], GRID[3]);
        assert!(pixels[..grid_row].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn render_into_reuses_the_caller_buffer_and_clears_it() {
        let mut history = History::default();
        history.push(100.0);
        // A wrong-sized, dirty buffer is reset in place to the raster size and cleared.
        let mut pixels = vec![7_u8; 10];
        render_into(
            &[Series {
                history: &history,
                rgb: 0x0012_3456,
                filled: true,
            }],
            100.0,
            &mut pixels,
        );
        assert_eq!(pixels.len(), (WIDTH * HEIGHT * 4) as usize);
        assert_eq!(pixels[3], 0);
        let capacity = pixels.capacity();
        render_into(&[], 0.0, &mut pixels);
        assert_eq!(pixels.capacity(), capacity, "capacity is kept across draws");
    }

    #[test]
    fn blend_fast_paths_preserve_the_source_value() {
        let mut pixels = vec![0_u8; 16];
        // Empty target: straight-alpha source-over resolves to the source exactly.
        blend(&mut pixels, 1, 0, [10, 20, 30, 52]);
        assert_eq!(&pixels[4..8], &[10, 20, 30, 52]);
        // Opaque line over a translucent fill stays exactly opaque.
        blend(&mut pixels, 1, 0, [200, 100, 50, 255]);
        assert_eq!(&pixels[4..8], &[200, 100, 50, 255]);
    }

    fn pixel_at(pixels: &[u8], x: usize, y: usize) -> [u8; 4] {
        let index = (y * WIDTH as usize + x) * 4;
        [
            pixels[index],
            pixels[index + 1],
            pixels[index + 2],
            pixels[index + 3],
        ]
    }

    #[test]
    fn column_fill_stores_empty_pixels_and_blends_onto_existing_ones() {
        let mut pixels = vec![0_u8; (WIDTH * HEIGHT * 4) as usize];
        fill_below(&mut pixels, 3, 1, [10, 20, 30, 52]);
        assert_eq!(
            pixel_at(&pixels, 3, 0),
            [0, 0, 0, 0],
            "fill starts at `top`"
        );
        assert_eq!(pixel_at(&pixels, 3, 1), [10, 20, 30, 52]);
        assert_eq!(pixel_at(&pixels, 3, HEIGHT as usize - 1), [10, 20, 30, 52]);
        // A non-empty target (a grid dot) keeps the source-over path.
        fill_below(&mut pixels, 3, 1, [200, 100, 50, 52]);
        assert_ne!(pixel_at(&pixels, 3, 1), [200, 100, 50, 52]);
        // The line pass is a straight overwrite.
        store(&mut pixels, 3, 1, [1, 2, 3, 255]);
        assert_eq!(pixel_at(&pixels, 3, 1), [1, 2, 3, 255]);
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use std::time::Instant;

    /// cargo test -p flamewm-task-manager --release `bench_graph_raster` -- --ignored --nocapture
    /// One raster per card per sample: this is the render share the 1 s tick pays for the three
    /// graph cards, measured alone (no document, no X11) so it can be compared with the sampler.
    #[test]
    #[ignore = "measurement only"]
    fn bench_graph_raster_per_sample() {
        const TICKS: u32 = 300;
        let history = |modulus: u32| {
            let mut history = History::default();
            for index in 0..TICKS {
                history.push((index % modulus) as f32);
            }
            history
        };
        let (cpu, download, upload) = (history(40), history(20), history(7));
        let (mut cpu_pixels, mut mem_pixels, mut net_pixels) = (Vec::new(), Vec::new(), Vec::new());
        let started = Instant::now();
        for _ in 0..TICKS {
            render_into(
                &[Series {
                    history: &cpu,
                    rgb: 0x003d_aee9,
                    filled: true,
                }],
                100.0,
                &mut cpu_pixels,
            );
            render_into(
                &[Series {
                    history: &cpu,
                    rgb: 0x00b7_7ee0,
                    filled: true,
                }],
                100.0,
                &mut mem_pixels,
            );
            render_into(
                &[
                    Series {
                        history: &download,
                        rgb: 0x004f_d18b,
                        filled: true,
                    },
                    Series {
                        history: &upload,
                        rgb: 0x00f4_a259,
                        filled: false,
                    },
                ],
                4096.0,
                &mut net_pixels,
            );
            std::hint::black_box((&cpu_pixels, &mem_pixels, &net_pixels));
        }
        let per_sample_ms = started.elapsed().as_secs_f64() * 1000.0 / f64::from(TICKS);
        println!("bench graph cards=3 per_sample_ms={per_sample_ms:.3}");
    }
}
