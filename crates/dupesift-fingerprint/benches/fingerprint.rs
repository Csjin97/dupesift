#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
#![allow(missing_docs)]

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use dupesift_core::{Codec, VideoDuration};
use dupesift_fingerprint::format::{decode_tier2, encode_tier2};
use dupesift_fingerprint::tier1::phash_frames;
use dupesift_fingerprint::{
    GrayFrame, Region, SceneHash, Tier1Builder, Tier2Builder, Tier2Fingerprint, TimedFrame,
    build_tier1, build_tier2, dct_energy, hamming_distance, hamming_distance_batch, region_views,
    sequence_similarity,
};
use std::hint::black_box;
use std::io::Read;

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn synth_pixels(width: u32, height: u32, seed: u64) -> Vec<u8> {
    let n = width as usize * height as usize;
    let mut state = seed;
    let mut px = vec![0u8; n];
    for p in &mut px {
        *p = (splitmix64(&mut state) & 0xFF) as u8;
    }
    px
}

fn synth_tier2(scenes: usize, seed: u64) -> Tier2Fingerprint {
    let mut state = seed;
    Tier2Fingerprint {
        scenes: (0..scenes)
            .map(|i| SceneHash {
                timestamp_ms: i as u64 * 1000,
                phash: splitmix64(&mut state),
            })
            .collect(),
    }
}

fn bench_phash(c: &mut Criterion) {
    let (w, h) = (1280u32, 720u32);
    let mut group = c.benchmark_group("phash_frames");
    for count in [1usize, 8] {
        let buffers: Vec<Vec<u8>> = (0..count)
            .map(|i| synth_pixels(w, h, 0x00A1_1CE5 + i as u64))
            .collect();
        let frames: Vec<GrayFrame<'_>> = buffers
            .iter()
            .map(|b| GrayFrame {
                width: w,
                height: h,
                pixels: b,
            })
            .collect();
        group.throughput(Throughput::Elements(count as u64));
        group.bench_with_input(BenchmarkId::from_parameter(count), &frames, |b, frames| {
            b.iter(|| phash_frames(black_box(frames)));
        });
    }
    group.finish();
}

fn bench_build_tier1(c: &mut Criterion) {
    let (w, h) = (1280u32, 720u32);
    let buffers: Vec<Vec<u8>> = (0..8)
        .map(|i| synth_pixels(w, h, 0x00B0_0B00 + i as u64))
        .collect();
    let frames: Vec<GrayFrame<'_>> = buffers
        .iter()
        .map(|b| GrayFrame {
            width: w,
            height: h,
            pixels: b,
        })
        .collect();
    let gop: Vec<u64> = (0..32).map(|i| 400 + (i % 5) * 50).collect();
    c.bench_function("build_tier1", |b| {
        b.iter(|| {
            build_tier1(
                black_box(VideoDuration::from_millis(3_600_000)),
                black_box(Codec::H264),
                black_box(&gop),
                black_box(&frames),
            )
        });
    });
}

/// Letterboxed area of a `w`×`h` frame (1/8 bars top and bottom), like a border-trimmed region.
fn letterbox_region(w: u32, h: u32) -> Region {
    let bar = h as usize / 8;
    Region {
        x: 0,
        y: bar,
        width: w as usize,
        height: h as usize - 2 * bar,
    }
}

/// Product indexing path (`indexing/decode.rs`): one `push_frame` per decoded frame.
fn bench_push_frame(c: &mut Criterion) {
    let (w, h) = (640u32, 360u32);
    let buffers: Vec<Vec<u8>> = (0..60)
        .map(|i| synth_pixels(w, h, 0x00E0_F00D + i as u64))
        .collect();
    let frames: Vec<GrayFrame<'_>> = buffers
        .iter()
        .map(|pixels| GrayFrame {
            width: w,
            height: h,
            pixels,
        })
        .collect();
    let mut group = c.benchmark_group("tier1_push_frame");
    group.throughput(Throughput::Elements(frames.len() as u64));
    for (name, region) in [
        ("whole/60", None),
        ("region/60", Some(letterbox_region(w, h))),
    ] {
        group.bench_function(name, |b| {
            b.iter(|| {
                let mut tier1 = Tier1Builder::new();
                for frame in black_box(&frames) {
                    black_box(tier1.push_frame(frame, region));
                }
                black_box(tier1.finish_with_secondary())
            });
        });
    }
    group.finish();
}

/// Product partial build path (`indexing/partial_build.rs`): crop and mirror views of a trimmed region.
fn bench_region_views(c: &mut Criterion) {
    let (w, h) = (640u32, 360u32);
    let buffers: Vec<Vec<u8>> = (0..60)
        .map(|i| synth_pixels(w, h, 0x00F0_0D00 + i as u64))
        .collect();
    let frames: Vec<GrayFrame<'_>> = buffers
        .iter()
        .map(|pixels| GrayFrame {
            width: w,
            height: h,
            pixels,
        })
        .collect();
    let region = letterbox_region(w, h);
    let mut group = c.benchmark_group("region_views");
    group.throughput(Throughput::Elements(frames.len() as u64));
    group.bench_function("letterbox/60", |b| {
        b.iter(|| {
            for frame in black_box(&frames) {
                black_box(region_views(frame, black_box(region)));
            }
        });
    });
    group.finish();
}

// Test-oracle path: product indexing uses `Tier1Builder::push_frame` (see `tier1_push_frame`).
fn bench_build_tier2(c: &mut Criterion) {
    let (w, h) = (640u32, 360u32);
    let mut group = c.benchmark_group("build_tier2_oracle");
    for scenes in [60usize, 240] {
        let buffers: Vec<Vec<u8>> = (0..scenes)
            .map(|i| synth_pixels(w, h, 0x00C0_FFEE + i as u64))
            .collect();
        let timed: Vec<TimedFrame<'_>> = buffers
            .iter()
            .enumerate()
            .map(|(i, b)| TimedFrame {
                timestamp_ms: i as u64 * 1000,
                frame: GrayFrame {
                    width: w,
                    height: h,
                    pixels: b,
                },
            })
            .collect();
        group.throughput(Throughput::Elements(scenes as u64));
        group.bench_with_input(BenchmarkId::from_parameter(scenes), &timed, |b, timed| {
            b.iter(|| build_tier2(black_box(timed)));
        });
    }
    group.finish();
}

fn bench_combined_tier1_tier2(c: &mut Criterion) {
    let (w, h) = (1280u32, 720u32);
    let buffers: Vec<Vec<u8>> = (0..8)
        .map(|i| synth_pixels(w, h, 0x00D0_0D00 + i as u64))
        .collect();
    let frames: Vec<GrayFrame<'_>> = buffers
        .iter()
        .map(|pixels| GrayFrame {
            width: w,
            height: h,
            pixels,
        })
        .collect();

    // Test-oracle paths: product indexing uses `Tier1Builder::push_frame` (see `tier1_push_frame`).
    let mut group = c.benchmark_group("tier1_tier2_streaming_oracle");
    group.throughput(Throughput::Elements(frames.len() as u64));
    group.bench_function("separate_downscale", |b| {
        b.iter(|| {
            let mut tier1 = Tier1Builder::new();
            let mut tier2 = Tier2Builder::new();
            let mut energy = 0.0;
            for (i, frame) in black_box(&frames).iter().enumerate() {
                tier1.push(frame);
                tier2.push(&TimedFrame {
                    timestamp_ms: i as u64 * 2500,
                    frame: *frame,
                });
                energy += dct_energy(frame);
            }
            black_box((tier1.finish(), tier2.finish(), energy))
        });
    });
    group.bench_function("shared_downscale", |b| {
        b.iter(|| {
            let mut tier1 = Tier1Builder::new();
            let mut tier2 = Tier2Builder::new();
            let mut energy = 0.0;
            for (i, frame) in black_box(&frames).iter().enumerate() {
                if let Some((phash, frame_energy)) = tier1.push_and_analyze(frame) {
                    tier2.push_phash(i as u64 * 2500, phash);
                    energy += frame_energy;
                }
            }
            black_box((tier1.finish(), tier2.finish(), energy))
        });
    });
    group.finish();
}

fn bench_sequence_similarity(c: &mut Criterion) {
    let a = synth_tier2(600, 1);
    let b = synth_tier2(600, 2);
    c.bench_function("sequence_similarity/600", |bn| {
        bn.iter(|| sequence_similarity(black_box(&a), black_box(&b)));
    });
}

fn bench_serialization(c: &mut Criterion) {
    let fp = synth_tier2(600, 7);
    let bytes = encode_tier2(&fp).expect("encode");
    let mut group = c.benchmark_group("tier2_serialization");
    group.bench_function("encode/600", |b| {
        b.iter(|| encode_tier2(black_box(&fp)).expect("encode"));
    });
    group.bench_function("decode/600", |b| {
        b.iter(|| decode_tier2(black_box(&bytes)).expect("decode"));
    });
    group.finish();
}

fn bench_hamming(c: &mut Criterion) {
    c.bench_function("hamming_distance", |b| {
        b.iter(|| {
            hamming_distance(
                black_box(0x0123_4567_89AB_CDEF),
                black_box(0xFEDC_BA98_7654_3210),
            )
        });
    });
}

fn bench_hamming_batch(c: &mut Criterion) {
    let mut group = c.benchmark_group("hamming_corpus");
    for n in [256usize, 4096] {
        let mut state = 0x00B7_51D0_0000_0001;
        let hashes: Vec<u64> = (0..n).map(|_| splitmix64(&mut state)).collect();
        let query = splitmix64(&mut state);
        group.throughput(Throughput::Elements(n as u64));
        group.bench_with_input(BenchmarkId::new("scalar_loop", n), &hashes, |b, hashes| {
            b.iter(|| {
                let mut acc = 0u32;
                for &h in hashes {
                    acc += hamming_distance(black_box(query), black_box(h));
                }
                acc
            });
        });
        group.bench_with_input(BenchmarkId::new("simd_batch", n), &hashes, |b, hashes| {
            b.iter(|| hamming_distance_batch(black_box(query), black_box(hashes)));
        });
    }
    group.finish();
}

fn hash_with_buffer(data: &[u8], buffer_size: usize) -> blake3::Hash {
    let mut reader = std::io::Cursor::new(data);
    let mut buffer = vec![0u8; buffer_size];
    let mut hasher = blake3::Hasher::new();
    loop {
        let read = reader.read(&mut buffer).unwrap();
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    hasher.finalize()
}

fn bench_content_hash_buffer_sizes(c: &mut Criterion) {
    let data = synth_pixels(4_096, 4_096, 0x00A1_0B1A);
    let mut group = c.benchmark_group("content_hash_buffer");
    group.throughput(Throughput::Bytes(data.len() as u64));
    for size in [64 * 1_024usize, 256 * 1_024, 1_024 * 1_024] {
        group.bench_with_input(BenchmarkId::from_parameter(size), &size, |b, &size| {
            b.iter(|| hash_with_buffer(black_box(&data), size));
        });
    }
    group.finish();
}

criterion_group!(
    benches,
    bench_phash,
    bench_build_tier1,
    bench_push_frame,
    bench_region_views,
    bench_build_tier2,
    bench_combined_tier1_tier2,
    bench_sequence_similarity,
    bench_serialization,
    bench_hamming,
    bench_hamming_batch,
    bench_content_hash_buffer_sizes
);
criterion_main!(benches);
