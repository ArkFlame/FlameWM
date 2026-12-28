use super::*;
use std::hint::black_box;
use std::time::Instant;

/// Same-process A/B of the backdrop write loop: per-pixel shape test (old) vs row span (new).
#[test]
#[ignore]
fn backdrop_write_loop_ab() {
    let (w, h) = (480_u32, 270_u32);
    let node = (0, 0, w, h);
    let corner = 12;
    let region = vec![7_u8; (w * h * 4) as usize];
    let stride = w as usize * 4;
    let mut frame = vec![0_u8; stride * h as usize];
    for round in 0..2 {
        for variant in ["per_pixel", "row_span"] {
            let start = Instant::now();
            for _ in 0..50 {
                for row in 0..h as i32 {
                    if variant == "per_pixel" {
                        for col in 0..w as i32 {
                            if !inside_node_shape(col, row, node, corner) {
                                continue;
                            }
                            let s = (row as usize * w as usize + col as usize) * 4;
                            let d = row as usize * stride + col as usize * 4;
                            frame[d..d + 3].copy_from_slice(&region[s..s + 3]);
                            frame[d + 3] = 255;
                        }
                    } else if let Some((f, l)) = node_row_span(0, row, w, node, corner) {
                        for col in f..l {
                            let s = (row as usize * w as usize + col as usize) * 4;
                            let d = row as usize * stride + col as usize * 4;
                            frame[d..d + 3].copy_from_slice(&region[s..s + 3]);
                            frame[d + 3] = 255;
                        }
                    }
                }
            }
            black_box(&frame);
            println!(
                "KAB round {round} {variant}: {:.3} ns/px",
                start.elapsed().as_nanos() as f64 / (50.0 * (w * h) as f64)
            );
        }
    }
}
