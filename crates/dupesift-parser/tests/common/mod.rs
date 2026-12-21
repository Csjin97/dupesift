#![allow(dead_code)]

use std::path::{Path, PathBuf};

use dupesift_parser::fallback::FfmpegBinaries;

pub fn collect_frames(
    bins: &FfmpegBinaries,
    path: &Path,
    budget: usize,
) -> dupesift_core::Result<dupesift_parser::DecodedVideo> {
    let mut frames = Vec::new();
    let metadata = dupesift_parser::probe_and_decode_sparse_budgets_streaming_with_hwaccel(
        bins,
        path,
        budget,
        &dupesift_parser::fallback::DecodeConcurrency::serial(),
        dupesift_parser::Cancel::default(),
        false,
        |frame| {
            frames.push(frame.clone());
            Ok(())
        },
    )?;
    Ok(dupesift_parser::DecodedVideo { metadata, frames })
}

#[cfg(any(feature = "heavy-tests", feature = "gpu-tests"))]
pub mod fallback_grid {
    use super::{FfmpegBinaries, Path};
    use dupesift_core::{Result, types::Codec};
    use dupesift_parser::{
        Cancel,
        fallback::{DecodeConcurrency, decode_timestamp_grid, plan_fallback_timestamps},
        sparse::GrayscaleFrame,
    };
    #[allow(clippy::too_many_arguments)]
    pub fn stream_fallback_grid<F>(
        bins: &FfmpegBinaries,
        path: &Path,
        duration_ms: u64,
        width: u32,
        height: u32,
        budget: usize,
        codec: &Codec,
        fps_x1000: Option<u32>,
        has_b_frames: Option<bool>,
        conc: &DecodeConcurrency,
        cancel: Cancel<'_>,
        hwaccel: bool,
        on_frame: F,
    ) -> Result<()>
    where
        F: FnMut(&GrayscaleFrame) -> Result<()>,
    {
        let timestamps = plan_fallback_timestamps(duration_ms, budget);
        decode_timestamp_grid(
            bins,
            path,
            &timestamps,
            width,
            height,
            codec,
            fps_x1000,
            has_b_frames,
            conc,
            cancel,
            hwaccel,
            on_frame,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn collect_fallback_grid(
        bins: &FfmpegBinaries,
        path: &Path,
        duration_ms: u64,
        width: u32,
        height: u32,
        budget: usize,
        codec: &Codec,
        fps_x1000: Option<u32>,
        has_b_frames: Option<bool>,
        conc: &DecodeConcurrency,
    ) -> Result<Vec<GrayscaleFrame>> {
        let mut frames = Vec::new();
        stream_fallback_grid(
            bins,
            path,
            duration_ms,
            width,
            height,
            budget,
            codec,
            fps_x1000,
            has_b_frames,
            conc,
            Cancel::default(),
            false,
            |frame| {
                frames.push(frame.clone());
                Ok(())
            },
        )?;
        Ok(frames)
    }
}

fn require_ffmpeg_gate(test: &str) {
    assert!(
        std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none(),
        "DUPESIFT_REQUIRE_FFMPEG set but ffmpeg/ffprobe unresolved \
         (PATH/DUPESIFT_FFMPEG_DIR) — refusing to silent-skip (test: {test})"
    );
}

pub fn binaries_or_skip(test: &str) -> Option<FfmpegBinaries> {
    match FfmpegBinaries::resolve() {
        Ok(bins) => Some(bins),
        Err(e) => {
            require_ffmpeg_gate(test);
            eprintln!(
                "SKIP {test}: ffmpeg/ffprobe not resolvable ({e}); \
                 set DUPESIFT_FFMPEG_DIR or install on PATH"
            );
            None
        }
    }
}

/// `tests/fixtures/<name>` 절대 경로.
/// 파일마다 같은 경로 조립을 복제하던 것을 합쳤다.
pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

/// 작은 기준 프레임은 파일 왕복 없이 비교한다. 검사 자체의 디코드·필터 스레드는 하나로 제한한다.
pub fn assert_luma_reference(ffmpeg: &Path, input: &Path, reference: &[u8]) {
    let output = std::process::Command::new(ffmpeg)
        .args(["-nostdin", "-v", "error", "-threads", "1", "-i"])
        .arg(input)
        .args([
            "-frames:v",
            "1",
            "-filter_threads",
            "1",
            "-vf",
            "extractplanes=y",
            "-threads",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "gray",
            "pipe:1",
        ])
        .output()
        .expect("run FFmpeg reference decode");
    assert!(
        output.status.success(),
        "FFmpeg reference decode failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        reference, output.stdout,
        "committed luma reference differs from FFmpeg"
    );
}
