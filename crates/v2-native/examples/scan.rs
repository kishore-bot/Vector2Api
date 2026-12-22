//! Times the C++26 escape scanner against two Rust loops. P06 used it to
//! decide which one writes JSON text.
//!
//! cargo run --release -p v2-native --example scan

use std::hint::black_box;
use std::time::Instant;

use v2_native::{json_first_escape, json_first_escape_fallback};

/// Eight bytes at a time in plain Rust.
fn words(data: &[u8]) -> usize {
    const ONES: u64 = u64::MAX / 255;
    const HIGH: u64 = ONES << 7;
    let zero = |x: u64| x.wrapping_sub(ONES) & !x & HIGH;
    let (chunks, _) = data.as_chunks::<8>();
    let at = chunks.iter().position(|chunk| {
        let word = u64::from_le_bytes(*chunk);
        let control = word.wrapping_sub(ONES * 0x20) & !word & HIGH;
        control | zero(word ^ (ONES * 0x22)) | zero(word ^ (ONES * 0x5c)) != 0
    });
    let start = at.unwrap_or(chunks.len()) * 8;
    start + json_first_escape_fallback(&data[start..])
}

fn nanos(data: &[u8], scan: impl Fn(&[u8]) -> usize) -> f64 {
    let rounds = 200_000_000 / (data.len() + 20);
    let best = (0..5)
        .map(|_| {
            let start = Instant::now();
            for _ in 0..rounds {
                black_box(scan(black_box(data)));
            }
            start.elapsed().as_nanos() as f64 / rounds as f64
        })
        .fold(f64::INFINITY, f64::min);
    assert_eq!(scan(data), data.len());
    best
}

fn main() {
    println!("bytes  C++26 ns  Rust ns  Rust words ns");
    for size in [4, 8, 16, 64, 256, 4096] {
        let data = vec![b'a'; size];
        println!(
            "{size:>5}  {:>8.1}  {:>7.1}  {:>13.1}",
            nanos(&data, |d| json_first_escape(d).unwrap()),
            nanos(&data, json_first_escape_fallback),
            nanos(&data, words),
        );
    }
}
