//! Scoped probe: resident-set growth of decoding one compiled document (`RWR_PATH`).
//! Ignored by default; run `RWR_PATH=<file.rwr> cargo test -p flamewm-render-core --release
//! --test decode_rss -- --ignored --nocapture`. The bytes are leaked so they are `'static`, like
//! the `include_bytes!` data of the real apps; file bytes are touched once before the baseline so
//! the delta is the decoded node/style storage, not the page cache of the file.

fn rss_kb() -> u64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages: u64 = statm
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    pages * 4
}

#[test]
#[ignore = "measurement probe, needs RWR_PATH"]
fn decode_rss_delta() {
    let path = std::env::var("RWR_PATH").expect("RWR_PATH");
    let bytes: &'static [u8] =
        Box::leak(std::fs::read(&path).expect("read rwr").into_boxed_slice());
    let touched: u64 = bytes.iter().step_by(4096).map(|b| u64::from(*b)).sum();
    let before = rss_kb();
    let doc = flamewm_render_core::decode_static(bytes).expect("decode");
    let after = rss_kb();
    println!(
        "RWR_RSS file={path} nodes={} file_kb={} decode_delta_kb={} touched={touched}",
        doc.nodes.len(),
        bytes.len() / 1024,
        after.saturating_sub(before)
    );
}
