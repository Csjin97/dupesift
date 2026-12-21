mod common;
use common::{binaries_or_skip, tier1_similarity};

use dupesift_core::types::{Codec, VideoDuration};
use dupesift_fingerprint::tier1::REENCODE_STABILITY_THRESHOLD;
use dupesift_fingerprint::{GrayFrame, Tier1Fingerprint, build_tier1};
use dupesift_synth::{FfmpegBinaries, Filter, Recipe, render_recipe};
use std::path::{Path, PathBuf};

const BUDGET: usize = 12;
const TRIM_MS: u64 = 4_000;
const VIDEO_EXTS: &[&str] = &[
    "mp4", "mkv", "mov", "webm", "m4v", "avi", "mpg", "mpeg", "ts",
];

fn real_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/real")
}

fn real_videos() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let entries = std::fs::read_dir(real_dir()).expect("read real fixture directory");
    for entry in entries {
        let entry = entry.expect("read real fixture entry");
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_video = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .is_some_and(|e| VIDEO_EXTS.contains(&e.as_str()));
        if is_video {
            out.push(path);
        }
    }
    out.sort();
    out
}

fn short_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn tier1(bins: &FfmpegBinaries, path: &Path) -> Tier1Fingerprint {
    let mut frames = Vec::new();
    let metadata = dupesift_parser::probe_and_decode_sparse_budgets_streaming_with_hwaccel(
        bins,
        path,
        BUDGET,
        &dupesift_parser::fallback::DecodeConcurrency::serial(),
        dupesift_parser::Cancel::default(),
        false,
        |frame| {
            frames.push(frame.clone());
            Ok(())
        },
    )
    .unwrap_or_else(|e| panic!("real fixture decode failed: {e}"));
    let decoded = dupesift_parser::DecodedVideo { metadata, frames };
    assert!(!decoded.frames.is_empty(), "real fixture decoded no frames");
    let views: Vec<GrayFrame<'_>> = decoded
        .frames
        .iter()
        .map(|f| GrayFrame {
            width: f.width,
            height: f.height,
            pixels: &f.pixels,
        })
        .collect();
    build_tier1(
        decoded.metadata.duration.unwrap_or(VideoDuration::ZERO),
        decoded.metadata.codec.clone(),
        &[],
        &views,
    )
}

#[test]
#[ignore = "on-demand: depends on mutable user files in fixtures/real/; run with --ignored"]
#[allow(clippy::too_many_lines)]
fn real_videos_are_distinct_and_survive_reencode() {
    let Some(bins) = binaries_or_skip("real_videos_are_distinct_and_survive_reencode") else {
        return;
    };
    let videos = real_videos();
    assert!(videos.len() >= 2, "fixtures/real needs two distinct videos");
    eprintln!(
        "[real] {} candidate file(s) in {}",
        videos.len(),
        real_dir().display()
    );

    let decoded: Vec<(PathBuf, Tier1Fingerprint)> = videos
        .iter()
        .map(|p| (p.clone(), tier1(&bins, p)))
        .collect();

    eprintln!("[real] {} file(s) decoded", decoded.len());

    for i in 0..decoded.len() {
        for j in (i + 1)..decoded.len() {
            let sim = tier1_similarity(&decoded[i].1, &decoded[j].1);
            eprintln!(
                "[real][distinct] {} vs {} -> tier1={sim:.3}",
                short_name(&decoded[i].0),
                short_name(&decoded[j].0),
            );
            assert!(
                sim < REENCODE_STABILITY_THRESHOLD,
                "distinct real videos should be separable on tier1 (got {sim:.3} for {} vs {})",
                short_name(&decoded[i].0),
                short_name(&decoded[j].0)
            );
        }
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    for (path, _) in &decoded {
        let ref_fp = render_then_tier1(
            &bins,
            dir,
            &Recipe::reencode(path, Codec::H264).with_clip(0, TRIM_MS),
            1,
        );

        let variants = [
            (
                "h265",
                Recipe::reencode(path, Codec::H265).with_clip(0, TRIM_MS),
            ),
            (
                "resized",
                Recipe::reencode(path, Codec::H264)
                    .with_clip(0, TRIM_MS)
                    .with_filter(Filter::Resize {
                        width: 256,
                        height: 144,
                    }),
            ),
        ];
        for (label, recipe) in variants {
            let v = render_then_tier1(&bins, dir, &recipe, 2);
            let sim = tier1_similarity(&ref_fp, &v);
            eprintln!(
                "[real][robust] {} {label} -> tier1={sim:.3}",
                short_name(path)
            );
            assert!(
                sim >= REENCODE_STABILITY_THRESHOLD,
                "real-content {label} robustness {sim:.3} below floor for {}",
                short_name(path)
            );
        }
    }
}

fn render_then_tier1(
    bins: &FfmpegBinaries,
    dir: &Path,
    recipe: &Recipe,
    seed: u64,
) -> Tier1Fingerprint {
    let path = render_recipe(bins, recipe, seed, dir).expect("render real fixture variant");
    tier1(bins, &path)
}
