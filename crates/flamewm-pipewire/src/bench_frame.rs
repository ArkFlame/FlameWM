//! Native protocol message framing.
//!
#![allow(clippy::type_complexity, clippy::chunks_exact_to_as_chunks)] // bench scaffolding

use std::hint::black_box;
use std::io::Write as _;

use crate::frame::{HEADER_LEN, Header, encode_message, encode_message_into};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

/// The four header words, in wire order, for id 3, opcode 1, seq 9 and no fds.
fn words(body: &[u8]) -> [u32; 4] {
    [3, body.len() as u32 | (1 << 24), 9, 0]
}

fn chained(body: &[u8]) -> Vec<u8> {
    words(body)
        .into_iter()
        .flat_map(u32::to_ne_bytes)
        .chain(body.iter().copied())
        .collect()
}

fn concat_slices(body: &[u8]) -> Vec<u8> {
    let head = words(body).map(u32::to_ne_bytes);
    [head.as_flattened(), body].concat()
}

fn zeroed_then_copy(body: &[u8]) -> Vec<u8> {
    let mut out = vec![0_u8; HEADER_LEN + body.len()];
    let (head, tail) = out.split_at_mut(HEADER_LEN);
    for (slot, word) in head.chunks_exact_mut(4).zip(words(body)) {
        slot.copy_from_slice(&word.to_ne_bytes());
    }
    tail.copy_from_slice(body);
    out
}

fn io_write(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + body.len());
    for word in words(body) {
        out.write_all(&word.to_ne_bytes()).ok();
    }
    out.write_all(body).ok();
    out
}

fn u128_header(body: &[u8]) -> Vec<u8> {
    let mut packed = 0_u128;
    for (index, word) in words(body).into_iter().enumerate() {
        let shift = if cfg!(target_endian = "little") {
            index * 32
        } else {
            (3 - index) * 32
        };
        packed |= u128::from(word) << shift;
    }
    let mut out = Vec::with_capacity(HEADER_LEN + body.len());
    out.extend_from_slice(&packed.to_ne_bytes());
    out.extend_from_slice(body);
    out
}

fn body_then_splice(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + body.len());
    out.extend_from_slice(body);
    out.splice(0..0, words(body).into_iter().flat_map(u32::to_ne_bytes));
    out
}

fn body_then_rotate(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + body.len());
    out.extend_from_slice(body);
    for word in words(body) {
        out.extend_from_slice(&word.to_ne_bytes());
    }
    out.rotate_right(HEADER_LEN);
    out
}

#[test]
#[ignore = "benchmark"]
fn bench_pipewire_frame() {
    let variants: [(&str, fn(&[u8]) -> Vec<u8>); 7] = [
        ("chained_iter", chained),
        ("concat_slices", concat_slices),
        ("zeroed_then_copy", zeroed_then_copy),
        ("io_write", io_write),
        ("u128_header", u128_header),
        ("body_then_splice", body_then_splice),
        ("body_then_rotate", body_then_rotate),
    ];
    for size in [64usize, 65_536] {
        let body = vec![0x5a_u8; size];
        let expected = encode_message(3, 1, 9, &body, 0).ok();
        harness::bench("pipewire_frame", "fresh_vec", size, || {
            black_box(encode_message(3, 1, 9, black_box(&body), 0)).ok();
        });
        for (name, encode) in variants {
            assert_eq!(Some(encode(&body)), expected, "{name}");
            harness::bench("pipewire_frame", name, size, || {
                black_box(encode(black_box(&body)));
            });
        }
        let mut out = Vec::new();
        harness::bench("pipewire_frame", "reused_vec", size, || {
            black_box(encode_message_into(&mut out, 3, 1, 9, black_box(&body), 0)).ok();
        });
        harness::bench("pipewire_frame", "decode_header", size, || {
            black_box(Header::decode(black_box(&out))).ok();
        });
    }
}
