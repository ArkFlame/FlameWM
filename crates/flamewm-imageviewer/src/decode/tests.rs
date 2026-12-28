use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../flamewm-image-core/tests/fixtures")
        .join(name)
}

#[test]
fn decodes_a_jpeg_fixture_by_magic() {
    let image = decode_file(&fixture("baseline-16x16.jpg")).expect("jpeg decodes");
    assert_eq!((image.width, image.height), (16, 16));
}

#[test]
fn large_header_selects_a_reduced_decode_target() {
    // 10 000 x 10 000 is 100 MP: the header probe must choose a bounded decode edge.
    let Some((width, height)) = decode_target(10_000, 10_000) else {
        panic!("a 100 MP header must select a reduced target");
    };
    assert!(width.max(height) <= MAX_DECODE_EDGE);
    assert!(width > 0 && height > 0);
    // Small images decode at natural size so their pixels stay identical.
    assert_eq!(decode_target(16, 16), None);
}

#[test]
fn activate_frees_cached_images_except_the_new_active_one() {
    let dir = std::env::temp_dir().join(format!("imgv-free-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let first = write_ppm(&dir, "first.ppm");
    let second = write_ppm(&dir, "second.ppm");
    let mut worker = Worker::new(decode_file_until);
    worker.activate(&first);
    worker.image(&first).expect("first ppm decodes");
    worker.activate(&second);
    let state = lock(&worker.shared.0);
    assert!(state.cache.iter().all(|(cached, _)| cached == &second));
    assert!(worker.reduced.is_none());
    drop(state);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cancelled_decode_stops_before_reading_pixels() {
    let dir = std::env::temp_dir().join(format!("imgv-cancel-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = write_ppm(&dir, "cancel.ppm");
    let error = decode_file_until(&path, &|| true).expect_err("cancelled decode fails");
    assert!(error.contains("cancelled"), "{error}");
    assert!(decode_file_until(&path, &|| false).is_ok());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prefetch_is_cancelled_only_after_the_active_image_moved_away() {
    let state = Mutex::new(Shared::default());
    let (a, b, c) = (Path::new("a.jpg"), Path::new("b.jpg"), Path::new("c.jpg"));
    {
        let mut guard = lock(&state);
        guard.active = Some(a.to_path_buf());
        guard.epoch = 1;
    }
    // Started under the current epoch: keep going.
    assert!(!prefetch_cancelled(&state, b, 1));
    // The user moved to C: the neighbour B is stale and stops.
    lock(&state).active = Some(c.to_path_buf());
    lock(&state).epoch = 2;
    assert!(prefetch_cancelled(&state, b, 1));
    // The prefetch of the image that became active is kept: Worker::image waits for it.
    lock(&state).active = Some(b.to_path_buf());
    assert!(!prefetch_cancelled(&state, b, 1));
}

#[test]
fn rejects_huge_declared_dimensions_before_decoding() {
    let dir = std::env::temp_dir().join(format!("imgv-huge-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    png.extend_from_slice(&20_000u32.to_be_bytes());
    png.extend_from_slice(&20_000u32.to_be_bytes());
    // IHDR payload is 13 bytes: width, height, then five descriptor bytes.
    png.extend_from_slice(&[0; 5]);
    let png_path = dir.join("huge.png");
    fs::write(&png_path, &png).unwrap();
    let error = decode_file(&png_path).expect_err("huge png is rejected");
    assert!(error.contains("too many pixels"), "{error}");

    let mut gif = b"GIF89a".to_vec();
    gif.extend_from_slice(&u16::MAX.to_le_bytes());
    gif.extend_from_slice(&u16::MAX.to_le_bytes());
    let gif_path = dir.join("huge.gif");
    fs::write(&gif_path, &gif).unwrap();
    let error = decode_file(&gif_path).expect_err("huge gif is rejected");
    assert!(error.contains("too many pixels"), "{error}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ppm_bomb_is_rejected_by_the_shared_decode_budget() {
    // The PPM header probe rejects the bomb before decode; the facade's check_size_limits is
    // the backstop if a header is ever missed.
    assert_eq!(MAX_PIXELS, flamewm_image_core::MAX_DECODE_PIXELS);
    let dir = std::env::temp_dir().join(format!("imgv-ppm-bomb-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("huge.ppm");
    fs::write(&path, b"P6\n20000 20000\n255\n").unwrap();
    let error = decode_file(&path).expect_err("huge ppm is rejected");
    assert!(error.contains("pixel"), "{error}");
    let _ = fs::remove_dir_all(&dir);
}

fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[0; 5]);
    bytes
}

fn gif_header(width: u16, height: u16) -> Vec<u8> {
    let mut bytes = b"GIF89a".to_vec();
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes
}

fn jpeg_frame(width: u16, height: u16) -> Vec<u8> {
    let mut bytes = vec![0xff, 0xd8, 0xff, 0xc0, 0x00, 0x11, 0x08];
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes
}

fn webp_canvas(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
    bytes.extend_from_slice(&[0; 4]); // flags and reserved
    bytes.extend_from_slice(&width.saturating_sub(1).to_le_bytes()[..3]);
    bytes.extend_from_slice(&height.saturating_sub(1).to_le_bytes()[..3]);
    bytes
}

#[test]
fn one_header_probe_reads_dimensions_for_every_supported_binary_format() {
    assert_eq!(
        declared_dimensions(&png_header(16, 24), ImageSourceFormat::Png),
        Some((16, 24))
    );
    assert_eq!(
        declared_dimensions(&gif_header(4, 7), ImageSourceFormat::Gif),
        Some((4, 7))
    );
    assert_eq!(
        declared_dimensions(&jpeg_frame(16, 12), ImageSourceFormat::Jpeg),
        Some((16, 12))
    );
    // Fill 0xff bytes before the marker, and an APP segment ahead of SOF, must still parse.
    let mut filled = vec![0xff, 0xd8, 0xff, 0xff, 0xc0, 0x00, 0x11, 0x08];
    filled.extend_from_slice(&12u16.to_be_bytes());
    filled.extend_from_slice(&16u16.to_be_bytes());
    assert_eq!(
        declared_dimensions(&filled, ImageSourceFormat::Jpeg),
        Some((16, 12))
    );
    let mut segmented = vec![
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0, 0, 0xff, 0xc0, 0x00, 0x11, 0x08,
    ];
    segmented.extend_from_slice(&12u16.to_be_bytes());
    segmented.extend_from_slice(&16u16.to_be_bytes());
    assert_eq!(
        declared_dimensions(&segmented, ImageSourceFormat::Jpeg),
        Some((16, 12))
    );
    assert_eq!(
        declared_dimensions(&webp_canvas(3840, 2160), ImageSourceFormat::Webp),
        Some((3840, 2160))
    );
    assert_eq!(
        declared_dimensions(b"P6\n12 7\n255\n", ImageSourceFormat::Ppm),
        Some((12, 7))
    );
    // VP8 and VP8L frames are read too, without an extended-format header.
    let mut lossy = b"RIFF\0\0\0\0WEBPVP8 \x0a\0\0\0".to_vec();
    lossy.extend_from_slice(&[0, 0, 0, 0x9d, 0x01, 0x2a, 16, 0, 9, 0]);
    assert_eq!(
        declared_dimensions(&lossy, ImageSourceFormat::Webp),
        Some((16, 9))
    );
    let mut lossless = b"RIFF\0\0\0\0WEBPVP8L\x05\0\0\0".to_vec();
    lossless.extend_from_slice(&[0x2f, 15, 0, 2, 0]);
    assert_eq!(
        declared_dimensions(&lossless, ImageSourceFormat::Webp),
        Some((16, 9))
    );
    // SVG has no binary header; its intrinsic size comes from the parsed tree, so a declared
    // width and height feed the same gates as a raster header.
    assert_eq!(
        declared_dimensions(
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"9\"/>",
            ImageSourceFormat::Svg
        ),
        Some((16, 9))
    );
    // Bytes that are not an SVG tree have no intrinsic size.
    assert_eq!(
        declared_dimensions(b"not an svg", ImageSourceFormat::Svg),
        None
    );
    // An extension fallback must not turn unrelated bytes into a header.
    assert_eq!(
        declared_dimensions(b"not a png at all", ImageSourceFormat::Png),
        None
    );
}

#[test]
fn header_probe_feeds_the_reduced_decode_target() {
    let path = fixture("wide-16385x1.jpg");
    let bytes = fs::read(&path).unwrap();
    let (width, height) = declared_dimensions(&bytes, ImageSourceFormat::Jpeg).unwrap();
    assert_eq!((width, height), (16385, 1));
    let target = decode_target(width, height).expect("a 16k edge selects a reduced target");
    assert_eq!(target, (4096, 1));
    let image = decode_file(&path).expect("wide jpeg decodes");
    assert_eq!((image.width, image.height), target);
}

#[test]
fn oversized_webp_jpeg_and_ppm_headers_are_rejected() {
    let dir = std::env::temp_dir().join(format!("imgv-bombs-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let bombs = [
        (
            "huge.webp",
            webp_canvas(16_384, 16_384),
            ImageSourceFormat::Webp,
        ),
        (
            "huge.jpg",
            jpeg_frame(40_000, 40_000),
            ImageSourceFormat::Jpeg,
        ),
        (
            "huge.ppm",
            b"P6\n20000 20000\n255\n".to_vec(),
            ImageSourceFormat::Ppm,
        ),
    ];
    for (name, bytes, format) in bombs {
        assert!(
            declared_dimensions(&bytes, format)
                .is_some_and(|(w, h)| w.saturating_mul(h) > MAX_PIXELS)
        );
        let path = dir.join(name);
        fs::write(&path, &bytes).unwrap();
        let error = decode_file(&path).expect_err("pixel bomb is rejected");
        assert!(error.contains("too many pixels"), "{error}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn decode_file_keeps_the_same_rgba_output_as_the_direct_facade() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cases = [
        (fixture("baseline-16x16.jpg"), ImageSourceFormat::Jpeg),
        (fixture("first-frame-4x4.gif"), ImageSourceFormat::Gif),
        (
            root.join("../../assets/branding/flamewm-wordmark.png"),
            ImageSourceFormat::Png,
        ),
        (
            root.join("../../assets/branding/flamewm-wallpaper.webp"),
            ImageSourceFormat::Webp,
        ),
    ];
    for (path, format) in cases {
        let bytes = fs::read(&path).unwrap();
        let expected = decode_bytes(&bytes, format).unwrap();
        assert_eq!(decode_file(&path).unwrap(), expected, "{}", path.display());
    }
    let dir = std::env::temp_dir().join(format!("imgv-output-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let ppm = write_ppm(&dir, "sample.ppm");
    let bytes = fs::read(&ppm).unwrap();
    assert_eq!(
        decode_file(&ppm).unwrap(),
        decode_bytes(&bytes, ImageSourceFormat::Ppm).unwrap()
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn missing_file_returns_an_error() {
    let missing = fixture("this-image-does-not-exist.png");
    let error = decode_file(&missing).expect_err("missing file is rejected");
    assert_ne!(error, "");
}

#[test]
fn queued_loads_decode_only_the_latest_selection() {
    let (jobs, receiver) = mpsc::channel();
    let (replies, received) = mpsc::channel();
    let (_reader, mut writer) = UnixStream::pair().unwrap();
    for generation in 1..=3 {
        jobs.send(Job::Load {
            generation,
            path: fixture("baseline-16x16.jpg"),
        })
        .unwrap();
    }
    let thread = std::thread::spawn(move || run(&receiver, &replies, &mut writer));
    assert!(matches!(
        received.recv_timeout(Duration::from_secs(10)),
        Ok(Reply::Loaded { generation: 3, .. })
    ));
    drop(jobs);
    thread.join().unwrap();
    assert!(received.try_recv().is_err());
}

#[test]
fn folder_listing_runs_on_the_worker_and_replies_sorted() {
    let dir = std::env::temp_dir().join(format!("imgv-listing-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for name in ["b.jpg", "a.jpg"] {
        fs::write(dir.join(name), b"x").unwrap();
    }
    let (jobs, receiver) = mpsc::channel();
    let (replies, received) = mpsc::channel();
    let (_reader, mut writer) = UnixStream::pair().unwrap();
    jobs.send(Job::Siblings {
        path: dir.join("a.jpg"),
    })
    .unwrap();
    let thread = std::thread::spawn(move || run(&receiver, &replies, &mut writer));
    let Ok(Reply::Siblings { path, images }) = received.recv_timeout(Duration::from_secs(10))
    else {
        panic!("worker did not reply with the folder listing");
    };
    assert_eq!(path, dir.join("a.jpg"));
    assert_eq!(images, [dir.join("a.jpg"), dir.join("b.jpg")]);
    drop(jobs);
    thread.join().unwrap();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn decodes_a_gif_fixture() {
    let image = decode_file(&fixture("first-frame-4x4.gif")).expect("gif decodes");
    assert_eq!((image.width, image.height), (4, 4));
}

#[test]
fn rejects_directories_and_non_images() {
    assert!(decode_file(&fixture("")).is_err());
    let text = std::env::temp_dir().join(format!("imgv-text-{}.txt", std::process::id()));
    fs::write(&text, b"not an image").unwrap();
    assert!(decode_file(&text).is_err());
    let _ = fs::remove_file(&text);
}

#[test]
fn crop_at_identity_copies_pixels_and_rect_offsets_select_them() {
    let pixels: Vec<u8> = (0..4 * 2 * 2).map(|v| v as u8).collect();
    let image = RgbaImage::from_rgba8(2, 2, pixels.clone()).unwrap();
    assert_eq!(
        crop(
            &image,
            (2, 2),
            Rect {
                x: 0,
                y: 0,
                w: 2,
                h: 2
            }
        ),
        pixels
    );
    // The bottom-right pixel is the last four bytes.
    assert_eq!(
        crop(
            &image,
            (2, 2),
            Rect {
                x: 1,
                y: 1,
                w: 1,
                h: 1
            }
        ),
        pixels[12..16]
    );
}

#[test]
fn crop_upscales_nearest_when_zoomed_in() {
    let image = RgbaImage::from_rgba8(1, 1, vec![9, 8, 7, 255]).unwrap();
    let out = crop(
        &image,
        (3, 3),
        Rect {
            x: 0,
            y: 0,
            w: 3,
            h: 3,
        },
    );
    assert_eq!(out.len(), 3 * 3 * 4);
    assert!(
        out.as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px == [9, 8, 7, 255])
    );
}

#[test]
fn crop_with_runs_reuses_capacity_and_keeps_identical_pixels() {
    let width = 16usize;
    let height = 4usize;
    let pixels: Vec<u8> = (0..width * height * 4)
        .map(|v| (v as u32 * 37 + 11) as u8)
        .collect();
    let image = RgbaImage::from_rgba8(width as u32, height as u32, pixels).unwrap();
    // Zoom-in: each source column maps to two output columns, so the run list holds one entry
    // per source column (many runs) instead of collapsing to a single row copy.
    let display = ((width * 2) as u32, height as u32);
    let full = Rect {
        x: 0,
        y: 0,
        w: display.0,
        h: display.1,
    };
    let mut scratch: Vec<(usize, usize)> = Vec::new();
    let first = crop_with_runs(&image, display, full, &mut scratch);
    assert_eq!(
        first,
        crop(&image, display, full),
        "matches the public crop"
    );
    let capacity = scratch.capacity();
    assert!(
        scratch.len() >= width && capacity >= scratch.len(),
        "run list was recorded and allocated once"
    );
    // Repeated pan/zoom crops clear and refill the same allocation; pixels never change.
    for step in 1..=3u32 {
        let rect = Rect {
            x: step,
            y: step,
            w: display.0 - step,
            h: display.1 - step,
        };
        let got = crop_with_runs(&image, display, rect, &mut scratch);
        assert_eq!(got, crop(&image, display, rect), "crop {step} is identical");
        assert_eq!(
            scratch.capacity(),
            capacity,
            "scratch capacity is reused, not reallocated"
        );
    }
    // Alpha and colour survive a zoom-in crop through the reused buffer.
    let solid = RgbaImage::from_rgba8(1, 1, vec![9, 8, 7, 255]).unwrap();
    let mut scratch = Vec::new();
    let up = crop_with_runs(
        &solid,
        (3, 3),
        Rect {
            x: 0,
            y: 0,
            w: 3,
            h: 3,
        },
        &mut scratch,
    );
    assert!(up.as_chunks::<4>().0.iter().all(|px| *px == [9, 8, 7, 255]));
}

#[test]
fn worker_view_reuses_crop_scratch_across_frames() {
    let mut worker = Worker::new(decode_file_until);
    let path = fixture("baseline-16x16.jpg");
    let rect = Rect {
        x: 0,
        y: 0,
        w: 32,
        h: 32,
    };
    let first = worker.view(&path, (32, 32), rect).expect("zoom-in view");
    let capacity = worker.runs.capacity();
    assert!(capacity > 0, "View populated the worker crop scratch");
    let second = worker
        .view(&path, (32, 32), rect)
        .expect("zoom-in view again");
    assert_eq!(first, second, "repeated frames are pixel-identical");
    assert_eq!(
        worker.runs.capacity(),
        capacity,
        "worker reuses scratch across View jobs"
    );
}

#[test]
fn zoomed_out_view_reduces_then_crops_exact_size() {
    let mut worker = Worker::new(decode_file_until);
    let path = fixture("baseline-16x16.jpg");
    let out = worker
        .view(
            &path,
            (8, 8),
            Rect {
                x: 0,
                y: 0,
                w: 8,
                h: 4,
            },
        )
        .expect("view renders");
    assert_eq!(out.len(), 8 * 4 * 4);
    assert!(worker.reduced.is_some());
}

#[test]
fn cache_keeps_the_active_image_when_prefetching_past_capacity() {
    let mut worker = Worker::new(decode_file_until);
    // CMYK and progressive JPEGs are unsupported, so use four generated 1x1 PPM files.
    let dir = std::env::temp_dir().join(format!("imgv-cache-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let paths: Vec<PathBuf> = (0..4)
        .map(|i| {
            let path = dir.join(format!("cache-{i}.ppm"));
            fs::write(
                &path,
                [b"P6\n1 1\n255\n".as_slice(), &[i as u8, 0, 0]].concat(),
            )
            .unwrap();
            path
        })
        .collect();
    worker.activate(&paths[0]);
    for path in &paths {
        worker.image(path).expect("generated ppm decodes");
    }
    let state = lock(&worker.shared.0);
    assert!(state.cache.len() <= CACHE_SLOTS);
    assert!(state.cache.iter().any(|(p, _)| *p == paths[0]));
    let _ = fs::remove_dir_all(&dir);
}

static GATE_ENTERED: AtomicBool = AtomicBool::new(false);
static GATE_OPEN: AtomicBool = AtomicBool::new(false);
static HELD_ENTERED: AtomicBool = AtomicBool::new(false);
static HELD_OPEN: AtomicBool = AtomicBool::new(false);
static HELD_DECODES: AtomicUsize = AtomicUsize::new(0);
static STALE_DECODES: AtomicUsize = AtomicUsize::new(0);

/// Decodes normally, but `gate.ppm` and `held.ppm` stay in progress until their gate opens.
fn gated_decode(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<RgbaImage, String> {
    match path.file_name().and_then(|name| name.to_str()) {
        Some("gate.ppm") => {
            GATE_ENTERED.store(true, Ordering::SeqCst);
            wait_for(&GATE_OPEN);
        }
        Some("held.ppm") => {
            HELD_ENTERED.store(true, Ordering::SeqCst);
            wait_for(&HELD_OPEN);
            HELD_DECODES.fetch_add(1, Ordering::SeqCst);
        }
        Some("stale.ppm") => {
            STALE_DECODES.fetch_add(1, Ordering::SeqCst);
        }
        _ => {}
    }
    // Cancellation is forwarded, so a gated prefetch still observes its cancel flag.
    decode_file_until(path, cancelled)
}

fn wait_for(flag: &AtomicBool) {
    let start = Instant::now();
    while !flag.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn write_ppm(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, b"P6\n1 1\n255\n\x01\x02\x03").unwrap();
    path
}

fn wait_until_idle(shared: &SharedState) {
    let start = Instant::now();
    while lock(&shared.0).decoding.is_some() && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn load_does_not_wait_for_an_in_flight_neighbour_preview() {
    let dir = std::env::temp_dir().join(format!("imgv-preview-skip-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = write_ppm(&dir, "neighbour.ppm");
    let worker = Worker::new(decode_file_until);
    {
        // A preview prefetch of this path is in flight. `touch` would discard its thumbnail, so
        // the load must decode at once rather than wait for it.
        let mut state = lock(&worker.shared.0);
        state.decoding = Some(path.clone());
        state.decoding_preview = true;
    }
    let (tx, rx) = mpsc::channel();
    let loader = std::thread::spawn(move || {
        let mut worker = worker;
        let ok = worker.image(&path).is_ok();
        let _ = tx.send(ok);
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(true),
        "the load decodes instead of waiting behind a preview"
    );
    let _ = loader.join();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn load_still_waits_for_an_in_flight_full_prefetch() {
    let dir = std::env::temp_dir().join(format!("imgv-full-wait-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = write_ppm(&dir, "full.ppm");
    let worker = Worker::new(decode_file_until);
    let shared = Arc::clone(&worker.shared);
    lock(&shared.0).decoding = Some(path.clone());
    let (tx, rx) = mpsc::channel();
    let loader = std::thread::spawn(move || {
        let mut worker = worker;
        let ok = worker.image(&path).is_ok();
        let _ = tx.send(ok);
    });
    assert!(
        rx.recv_timeout(Duration::from_millis(200)).is_err(),
        "the load waits while a full prefetch decodes"
    );
    {
        let (state, ready) = &*shared;
        lock(state).decoding = None;
        ready.notify_all();
    }
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(true));
    let _ = loader.join();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn load_does_not_wait_behind_a_stale_prefetch_and_queued_stale_prefetches_are_dropped() {
    let dir = std::env::temp_dir().join(format!("imgv-stale-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (gate, stale, fast) = (
        write_ppm(&dir, "gate.ppm"),
        write_ppm(&dir, "stale.ppm"),
        write_ppm(&dir, "fast.ppm"),
    );
    let mut worker = Worker::new(gated_decode);
    let shared = Arc::clone(&worker.shared);
    worker.activate(&gate);
    worker.prefetch(gate.clone());
    wait_for(&GATE_ENTERED);
    assert!(GATE_ENTERED.load(Ordering::SeqCst), "gate prefetch started");
    // Queued behind the held decode, so the next Load must drop it before it starts.
    worker.prefetch(stale.clone());
    worker.activate(&fast);
    // The Load returns while the stale decode is still held open.
    let (tx, rx) = mpsc::channel();
    let loader = std::thread::spawn(move || {
        let ok = worker.image(&fast).is_ok();
        let _ = tx.send(ok);
    });
    let loaded = rx.recv_timeout(Duration::from_secs(5));
    assert_eq!(
        loaded,
        Ok(true),
        "Load finished without waiting for the stale decode"
    );
    assert!(!GATE_OPEN.load(Ordering::SeqCst));
    GATE_OPEN.store(true, Ordering::SeqCst);
    loader.join().unwrap();
    wait_until_idle(&shared);
    assert_eq!(
        STALE_DECODES.load(Ordering::SeqCst),
        0,
        "stale prefetch was dropped"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn load_of_the_image_being_prefetched_waits_and_decodes_it_once() {
    let dir = std::env::temp_dir().join(format!("imgv-held-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let held = write_ppm(&dir, "held.ppm");
    let mut worker = Worker::new(gated_decode);
    let shared = Arc::clone(&worker.shared);
    worker.activate(&held);
    worker.prefetch(held.clone());
    wait_for(&HELD_ENTERED);
    let loader_path = held.clone();
    let (tx, rx) = mpsc::channel();
    let loader = std::thread::spawn(move || {
        let ok = worker.image(&loader_path).is_ok();
        let _ = tx.send(ok);
    });
    // Still waiting on the in-flight prefetch: nothing is sent yet.
    assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());
    HELD_OPEN.store(true, Ordering::SeqCst);
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true));
    loader.join().unwrap();
    wait_until_idle(&shared);
    assert_eq!(
        HELD_DECODES.load(Ordering::SeqCst),
        1,
        "decoded exactly once"
    );
    let _ = fs::remove_dir_all(&dir);
}

fn raster(width: u32, height: u32, fill: u8) -> Arc<RgbaImage> {
    Arc::new(RgbaImage {
        width,
        height,
        pixels: vec![fill; raster_bytes(width, height)],
    })
}

#[test]
fn stale_preview_does_not_pair_its_stamp_with_a_held_full_decode() {
    let path = Path::new("/images/a.png");
    let old = Some((SystemTime::UNIX_EPOCH, 1));
    let new = Some((SystemTime::UNIX_EPOCH, 2));
    let mut shared = Shared::default();
    shared.insert(path, new, raster(4, 4, 9));
    // A preview decoded from the older file version arrives late: it must not change the held
    // full decode or move its stamp.
    shared.insert_preview(path, old, raster(2, 2, 1));
    assert_eq!(shared.stored_stamp(path), new);
    assert!(shared.fresh(path, new));
    assert!(!shared.fresh(path, old));
    let held = shared.touch(path, new).expect("full decode is served");
    assert_eq!((held.width, held.height), (4, 4));
    assert_eq!(held.pixels[0], 9);
}

#[test]
fn full_decode_replaces_a_held_preview_with_its_own_stamp() {
    let path = Path::new("/images/b.png");
    let old = Some((SystemTime::UNIX_EPOCH, 1));
    let new = Some((SystemTime::UNIX_EPOCH, 2));
    let mut shared = Shared::default();
    shared.insert_preview(path, old, raster(2, 2, 1));
    shared.insert(path, new, raster(4, 4, 9));
    assert_eq!(shared.previews, [] as [std::path::PathBuf; 0]);
    assert_eq!(shared.stored_stamp(path), new);
    let held = shared.touch(path, new).expect("full decode is served");
    assert_eq!((held.width, held.height), (4, 4));
}
