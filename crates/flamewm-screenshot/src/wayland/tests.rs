use super::*;
use std::os::unix::net::UnixListener;

#[test]
fn stale_wayland_display_has_no_socket_to_connect_to() {
    let dir = std::env::temp_dir().join(format!("flamewm-shot-wl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("runtime dir");
    let runtime = Some(dir.as_path());
    assert!(wayland_socket_missing(Path::new("wayland-0"), runtime));
    std::fs::write(dir.join("wayland-0"), b"").expect("socket stand-in");
    assert!(!wayland_socket_missing(Path::new("wayland-0"), runtime));
    assert!(!wayland_socket_missing(&dir.join("wayland-0"), None));
    assert!(wayland_socket_missing(Path::new("wayland-0"), None));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compositor_hint_is_used_only_for_a_live_socket() {
    let dir = std::env::temp_dir().join(format!("flamewm-shot-hint-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("runtime dir");
    let runtime = Some(dir.as_os_str());
    let hint = |name: &'static str| Some(OsStr::new(name));

    // No hint (an X11 session) never selects Wayland.
    assert_eq!(hinted_socket(None, runtime), None);
    assert_eq!(hinted_socket(hint(""), runtime), None);
    // A hint whose socket is missing is stale.
    assert_eq!(hinted_socket(hint("wayland-flame"), runtime), None);
    // A plain file of that name is not a socket.
    std::fs::write(dir.join("wayland-file"), b"").expect("file stand-in");
    assert_eq!(hinted_socket(hint("wayland-file"), runtime), None);
    // A live socket resolves to its path, both relative and absolute.
    let _listener = UnixListener::bind(dir.join("wayland-flame")).expect("listener");
    assert_eq!(
        hinted_socket(hint("wayland-flame"), runtime),
        Some(dir.join("wayland-flame"))
    );
    assert_eq!(
        hinted_socket(Some(dir.join("wayland-flame").as_os_str()), None),
        Some(dir.join("wayland-flame"))
    );
    // A relative name without a usable runtime directory cannot be located.
    assert_eq!(hinted_socket(hint("wayland-flame"), None), None);
    assert_eq!(
        hinted_socket(hint("wayland-flame"), Some(OsStr::new("relative"))),
        None
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn frame_layout_is_bounded_before_allocating_shared_memory() {
    assert_eq!(frame_len(7680, 4320, 30720).unwrap(), 132_710_400);
    assert!(frame_len(0, 1, 0).is_err());
    assert!(frame_len(1, 1, 8).is_err());
    assert!(frame_len(u32::MAX, 1, 4).is_err());
    assert!(frame_len(8192, 8192, 32768).is_err());
}

#[test]
fn xrgb_rows_become_rgba_with_opaque_alpha() {
    // One pixel: B=10, G=20, R=30, X=0 in memory.
    let rgba = xrgb_to_rgba(&[10, 20, 30, 0], 1, 1, false).unwrap();
    assert_eq!(rgba, vec![30, 20, 10, 0xff]);
}

#[test]
fn y_invert_reverses_row_order() {
    let top = [1, 1, 1, 0];
    let bottom = [2, 2, 2, 0];
    let src = [top, bottom].concat();
    let flipped = xrgb_to_rgba(&src, 1, 2, true).unwrap();
    assert_eq!(&flipped[..4], &[2, 2, 2, 0xff]);
    let straight = xrgb_to_rgba(&src, 1, 2, false).unwrap();
    assert_eq!(&straight[..4], &[1, 1, 1, 0xff]);
}

/// Region reads must equal `Image::crop` of the whole-frame conversion for every rect and
/// row order, and must reuse a recycled buffer without leaking its old contents.
#[test]
fn region_read_matches_full_frame_crop() {
    let (width, height) = (5u32, 4u32);
    let frame: Vec<u8> = (0..(width * height * 4) as usize)
        .map(|i| (i * 37 % 251) as u8)
        .collect();
    let rects = [
        Rect {
            x: 0,
            y: 0,
            w: 5,
            h: 4,
        },
        Rect {
            x: 1,
            y: 0,
            w: 3,
            h: 2,
        },
        Rect {
            x: 0,
            y: 1,
            w: 5,
            h: 3,
        },
        Rect {
            x: 0,
            y: 3,
            w: 5,
            h: 1,
        },
        Rect {
            x: 4,
            y: 1,
            w: 1,
            h: 3,
        },
    ];
    let mut spare = vec![0xee; 200];
    let mut band = Vec::new();
    for y_invert in [false, true] {
        let full = Image {
            width,
            height,
            rgba: xrgb_to_rgba(&frame, width, height, y_invert).unwrap(),
            captured_at: Instant::now(),
        };
        for rect in rects {
            let expected = full.clone().crop(rect).unwrap();
            let read = read_region_with(
                |dst, offset| {
                    let at = offset as usize;
                    dst.copy_from_slice(&frame[at..at + dst.len()]);
                    Ok(())
                },
                (width, height),
                rect,
                std::mem::take(&mut spare),
                y_invert,
                &mut band,
            )
            .unwrap();
            assert_eq!((read.width, read.height), (expected.width, expected.height));
            assert_eq!(read.rgba, expected.rgba, "{rect:?} invert={y_invert}");
            spare = read.rgba;
        }
    }
}

#[test]
fn region_reads_group_rows_into_one_band() {
    let frame: Vec<u8> = (0..80).collect();
    for y_invert in [false, true] {
        for rect in [
            Rect {
                x: 0,
                y: 1,
                w: 5,
                h: 2,
            },
            Rect {
                x: 1,
                y: 1,
                w: 3,
                h: 2,
            },
        ] {
            let mut reads = 0;
            let mut band = Vec::new();
            let image = read_region_with(
                |dst, offset| {
                    reads += 1;
                    let start = offset as usize;
                    dst.copy_from_slice(&frame[start..start + dst.len()]);
                    Ok(())
                },
                (5, 4),
                rect,
                Vec::new(),
                y_invert,
                &mut band,
            )
            .unwrap();
            let expected = Image {
                width: 5,
                height: 4,
                rgba: xrgb_to_rgba(&frame, 5, 4, y_invert).unwrap(),
                captured_at: Instant::now(),
            }
            .crop(rect)
            .unwrap();
            assert_eq!(reads, 1);
            assert_eq!(image.rgba, expected.rgba);
        }
    }
}

#[test]
fn region_reads_split_rows_into_bands_under_the_cap() {
    // Rows of 279,996 bytes, 280,000 apart: a band fits three rows under the 1 MiB cap.
    let (width, height) = (70_000u32, 8u32);
    let stride = width as usize * BPP;
    let frame: Vec<u8> = (0..stride * height as usize)
        .map(|i| (i * 31 % 253) as u8)
        .collect();
    let rect = Rect {
        x: 1,
        y: 0,
        w: 69_999,
        h: height,
    };
    for y_invert in [false, true] {
        let mut reads = 0;
        let mut band = Vec::new();
        let image = read_region_with(
            |dst, offset| {
                reads += 1;
                let start = offset as usize;
                dst.copy_from_slice(&frame[start..start + dst.len()]);
                Ok(())
            },
            (width, height),
            rect,
            Vec::new(),
            y_invert,
            &mut band,
        )
        .unwrap();
        let expected = Image {
            width,
            height,
            rgba: xrgb_to_rgba(&frame, width, height, y_invert).unwrap(),
            captured_at: Instant::now(),
        }
        .crop(rect)
        .unwrap();
        assert_eq!(image.rgba, expected.rgba, "invert={y_invert}");
        assert_eq!(reads, 3);
        assert!(band.len() <= REGION_BAND_BYTES);
    }
}

#[test]
fn region_row_offsets_follow_row_order() {
    // 3 pixels wide: stride 12. Rect starts at column 1, row 0.
    assert_eq!(region_row_offset(12, 3, 1, 0, 0, false), 4);
    assert_eq!(region_row_offset(12, 3, 1, 0, 1, false), 16);
    // Bottom-up storage: output row 0 is source row 2.
    assert_eq!(region_row_offset(12, 3, 1, 0, 0, true), 28);
    assert_eq!(region_row_offset(12, 3, 1, 0, 1, true), 16);
}

#[test]
fn region_bounds_reject_empty_negative_and_overflowing_rects() {
    let size = (4, 3);
    assert!(region_within(
        size,
        Rect {
            x: 0,
            y: 0,
            w: 4,
            h: 3
        }
    ));
    assert!(region_within(
        size,
        Rect {
            x: 3,
            y: 2,
            w: 1,
            h: 1
        }
    ));
    assert!(!region_within(
        size,
        Rect {
            x: 0,
            y: 0,
            w: 0,
            h: 1
        }
    ));
    assert!(!region_within(
        size,
        Rect {
            x: -1,
            y: 0,
            w: 1,
            h: 1
        }
    ));
    assert!(!region_within(
        size,
        Rect {
            x: 4,
            y: 0,
            w: 1,
            h: 1
        }
    ));
    assert!(!region_within(
        size,
        Rect {
            x: 0,
            y: 2,
            w: 1,
            h: 2
        }
    ));
}

#[test]
fn recycling_keeps_the_larger_allocation() {
    let mut spare = Vec::with_capacity(64);
    keep_larger(&mut spare, Vec::with_capacity(16));
    assert!(spare.capacity() >= 64);
    keep_larger(&mut spare, Vec::with_capacity(256));
    assert!(spare.capacity() >= 256);
}

#[test]
fn a_short_buffer_is_rejected_not_read_past() {
    assert_eq!(xrgb_to_rgba(&[0; 7], 1, 2, false), None);
}

#[test]
fn a_finished_copy_is_forgotten_and_the_next_one_starts_clean() {
    let mut client = Client::connected();
    let id = ObjectId::null();
    assert!(client.begin_capture(id.clone()));
    let state = client.frame_mut(&id).expect("registered copy");
    state.format = Some((4, 4, 16, Format::Xrgb8888));
    state.buffer_seen = true;
    state.buffer_done = true;
    state.y_invert = true;
    state.ready = true;
    client.finish_capture(&id);
    assert!(client.frame(&id).is_none());
    assert!(client.begin_capture(id.clone()));
    let fresh = client.frame(&id).expect("registered copy");
    assert_eq!(fresh.format, None);
    assert!(!fresh.buffer_seen);
    assert!(!fresh.buffer_done);
    assert!(!fresh.y_invert);
    assert!(!fresh.ready);
    assert!(!fresh.failed);
    assert!(fresh.buffer.is_none());
}

#[test]
fn invalidation_blocks_later_captures_and_forgets_copies_in_flight() {
    let mut client = Client::connected();
    let id = ObjectId::null();
    assert!(client.begin_capture(id.clone()));
    client.frame_mut(&id).expect("registered copy").ready = true;
    client.invalidate();
    assert!(!client.available);
    assert!(client.frame(&id).is_none());
    assert!(!client.begin_capture(id));
}

#[test]
fn missing_protocol_is_the_only_fallback() {
    let result: Result<Option<u8>, ScreencopyError> = Ok(None);
    assert_eq!(decide(result), Decision::Fallback);
}

#[test]
fn a_captured_frame_is_used_without_any_fallback() {
    assert_eq!(decide(Ok(Some(7u8))), Decision::Captured(7));
}

#[test]
fn a_compositor_refusal_is_refused_not_replaced_by_x11() {
    let refusal = ScreencopyError::Refused("compositor refused the capture".into());
    let result: Result<Option<u8>, ScreencopyError> = Err(refusal.clone());
    assert_eq!(decide(result), Decision::Refuse(refusal));
}

#[test]
fn a_broken_capture_is_refused_too() {
    let failure = ScreencopyError::Failed("read capture: EIO".into());
    let result: Result<Option<u8>, ScreencopyError> = Err(failure.clone());
    assert_eq!(decide(result), Decision::Refuse(failure));
}

#[test]
fn a_refusal_converts_to_its_message_for_string_callers() {
    let refusal = ScreencopyError::Refused("compositor refused the capture".into());
    let text: String = refusal.into();
    assert_eq!(text, "compositor refused the capture");
}

#[test]
fn an_output_with_a_mode_but_no_logical_size_is_refused_not_skipped() {
    let placed = Output {
        rect: Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        },
        px: (1920, 1080),
    };
    // Fractional scale without xdg-output: the mode is known, the logical size is not.
    let unplaced = Output {
        rect: Rect {
            x: 1920,
            y: 0,
            w: 0,
            h: 0,
        },
        px: (2560, 1440),
    };
    // Not advertised yet: no mode and no size, which the callers skip rather than refuse.
    let pending = Output {
        rect: Rect {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        },
        px: (0, 0),
    };
    assert!(!lacks_logical_size(&[placed]));
    assert!(!lacks_logical_size(&[placed, pending]));
    assert!(lacks_logical_size(&[placed, unplaced]));
}

#[test]
fn in_place_conversion_matches_byte_swaps_for_odd_geometry() {
    for (width, height) in [(1u32, 1u32), (3, 5), (7, 4), (5, 1)] {
        for y_invert in [false, true] {
            let source: Vec<u8> = (0..width * height * 4)
                .map(|i| (i * 31 + 7) as u8)
                .collect();
            let mut actual = source.clone();
            assert!(xrgb_to_rgba_in_place(&mut actual, width, height, y_invert));
            let row = width as usize * 4;
            let mut rows: Vec<&[u8]> = source.chunks_exact(row).collect();
            if y_invert {
                rows.reverse();
            }
            let expected: Vec<u8> = rows
                .concat()
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[2], p[1], p[0], 255])
                .collect();
            assert_eq!(actual, expected, "{width}x{height} invert {y_invert}");
        }
    }
}
