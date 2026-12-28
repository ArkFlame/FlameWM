// Test-only fixtures: the module is `#[cfg(test)]` at its declaration, and the inner `cfg(test)`
// module marks the same boundary in this file's own text.
#[cfg(test)]
mod cases {
    use super::super::*;

    #[test]
    fn bounded_row_packing_preserves_pixels_endianness_and_padding() {
        let image = Image {
            width: 2,
            height: 3,
            rgba: vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255, 18, 52, 86,
                255, 171, 205, 239, 255,
            ],
            captured_at: Instant::now(),
        };
        for little in [true, false] {
            let mut all = vec![0xaa; 12 * 3];
            pack_rows(
                &image,
                &mut all,
                0,
                3,
                12,
                32,
                [0x00ff_0000, 0x0000_ff00, 0x0000_00ff],
                little,
                false,
            )
            .unwrap();
            let mut batched = Vec::new();
            for row in 0..3 {
                let mut buffer = vec![0xff; 12];
                pack_rows(
                    &image,
                    &mut buffer,
                    row,
                    1,
                    12,
                    32,
                    [0x00ff_0000, 0x0000_ff00, 0x0000_00ff],
                    little,
                    false,
                )
                .unwrap();
                batched.extend(buffer);
            }
            assert_eq!(all, batched);
            assert!(
                all.as_chunks::<12>()
                    .0
                    .iter()
                    .all(|row| row[8..] == [0, 0, 0, 0])
            );
            let red = if little {
                [0, 0, 255, 0]
            } else {
                [0, 255, 0, 0]
            };
            assert_eq!(&all[..4], &red);
        }
    }

    #[test]
    fn small_rgb565_batches_round_trip_in_pixel_order() {
        let image = Image {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
            captured_at: Instant::now(),
        };
        let mut output = vec![0; 4];
        pack_rows(
            &image,
            &mut output,
            0,
            1,
            4,
            16,
            [0xf800, 0x07e0, 0x001f],
            true,
            false,
        )
        .unwrap();
        assert_eq!(output, [0x00, 0xf8, 0x1f, 0x00]);
    }
}
