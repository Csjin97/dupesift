//! 지문 통합 테스트가 함께 쓰는 합성 프레임·유사도 헬퍼.
//! 테스트 바이너리마다 전체가 포함되므로 미사용 경고를 끈다.
#![allow(dead_code)]

use dupesift_fingerprint::tier1::{Tier1Fingerprint, hamming_distance};
use dupesift_parser::fallback::FfmpegBinaries;

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn blob_frame(w: u32, h: u32, shift: f64) -> Vec<u8> {
    let centers = [
        (0.30_f64 + shift, 0.35_f64, 0.18_f64),
        (0.70 - shift, 0.65, 0.12),
    ];
    let mut px = vec![0u8; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let fx = f64::from(x) / f64::from(w);
            let fy = f64::from(y) / f64::from(h);
            let mut v = 0.0;
            for (cx, cy, s) in centers {
                let d2 = (fx - cx).powi(2) + (fy - cy).powi(2);
                v += (-d2 / (2.0 * s * s)).exp();
            }
            px[(y * w + x) as usize] = (v.min(1.0) * 255.0).round() as u8;
        }
    }
    px
}

pub fn split_frame(w: u32, h: u32) -> Vec<u8> {
    let mut px = vec![0u8; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            px[(y * w + x) as usize] = if x < w / 2 { 20 } else { 235 };
        }
    }
    px
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
pub fn reencode(base: &[u8], seed: u64, amp: i32, brightness: i32) -> Vec<u8> {
    let mut s = seed;
    base.iter()
        .map(|&p| {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let n = ((s >> 33) as i32 % (2 * amp + 1)) - amp;
            (i32::from(p) + n + brightness).clamp(0, 255) as u8
        })
        .collect()
}

pub fn binaries_or_skip(test: &str) -> Option<FfmpegBinaries> {
    match FfmpegBinaries::resolve() {
        Ok(bins) => Some(bins),
        Err(e) => {
            assert!(
                std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none(),
                "DUPESIFT_REQUIRE_FFMPEG is set but ffmpeg is not resolvable: {e}"
            );
            eprintln!("SKIP {test}: ffmpeg not resolvable ({e})");
            None
        }
    }
}

pub fn tier1_similarity(a: &Tier1Fingerprint, b: &Tier1Fingerprint) -> f64 {
    let hd = hamming_distance(a.global_phash, b.global_phash);
    f64::from(64 - hd) / 64.0
}
