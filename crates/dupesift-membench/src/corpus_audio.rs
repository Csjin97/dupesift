//! Audio policy for evaluation media, independent of legacy synth defaults.
use dupesift_core::{Error, Result};
use dupesift_synth::{AudioMode, ConcatPart, FfmpegBinaries, Recipe, RenderPlan};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Whether an input contains an audio stream.
/// # Errors
/// Returns probe launch, timeout or invalid-media errors.
pub fn has_audio(bins: &FfmpegBinaries, path: &Path) -> Result<bool> {
    let output = dupesift_parser::fallback::run_with_timeout(
        Command::new(bins.ffprobe())
            .args([
                "-v",
                "error",
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=index",
                "-of",
                "csv=p=0",
            ])
            .arg(path),
        std::time::Duration::from_secs(30),
        "corpus audio probe",
    )?;
    if !output.status.success() {
        return Err(Error::Decode(format!(
            "audio probe failed: {}",
            path.display()
        )));
    }
    Ok(!output.stdout.is_empty())
}

/// Render evaluation media while retaining source audio unless explicitly replaced.
/// # Errors
/// Returns probe/render errors and rejects missing replacement audio or lost output audio.
pub fn render_recipe(
    bins: &FfmpegBinaries,
    recipe: &Recipe,
    seed: u64,
    out: &Path,
) -> Result<PathBuf> {
    let mut recipe = recipe.clone();
    // Evaluation copies retain speech; legacy synth recipes still default to Strip.
    if recipe.audio == AudioMode::Strip {
        recipe.audio = AudioMode::PreserveAac;
    }
    let audio_source = match &recipe.audio {
        AudioMode::ReplaceAudio(path) => path,
        _ => &recipe.source,
    };
    let expected = has_audio(bins, audio_source)?;
    if matches!(recipe.audio, AudioMode::ReplaceAudio(_)) && !expected {
        return Err(Error::Unsupported(
            "replacement track has no audio stream".into(),
        ));
    }
    // MPEG program streams cannot mux AAC. Keep the MPEG-2 video in Matroska.
    if expected && recipe.container == dupesift_synth::Container::Mpeg {
        recipe.container = dupesift_synth::Container::Mkv;
    }
    let path = dupesift_synth::render_recipe(bins, &recipe, seed, out)?;
    if expected && !has_audio(bins, &path)? {
        return Err(Error::Decode(
            "generated corpus file lost its audio stream".into(),
        ));
    }
    Ok(path)
}

/// Preserve each part's speech at its own offset, padding silent video fillers.
/// # Errors
/// Returns probe errors or invalid concat-plan errors.
pub fn plan_concat(
    bins: &FfmpegBinaries,
    parts: &[ConcatPart],
    name: &str,
    out: &Path,
) -> Result<RenderPlan> {
    use std::fmt::Write as _;
    let present = parts
        .iter()
        .map(|p| has_audio(bins, &p.source))
        .collect::<Result<Vec<_>>>()?;
    if !present.iter().any(|p| *p) {
        return dupesift_synth::plan_concat(parts, name, out);
    }
    let mut plan =
        dupesift_synth::plan_concat_with_audio(parts, name, out, &AudioMode::PreserveAac)?;
    let mut graph = String::new();
    for (i, part) in parts.iter().enumerate() {
        let duration = format!("{}.{:03}", part.duration_ms / 1000, part.duration_ms % 1000);
        let _ = write!(graph, "[{i}:v:0]setsar=1,setpts=PTS-STARTPTS[s{i}];");
        if present[i] {
            let _ = write!(
                graph,
                "[{i}:a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,apad,atrim=duration={duration},asetpts=PTS-STARTPTS[a{i}];"
            );
        } else {
            let _ = write!(
                graph,
                "anullsrc=r=48000:cl=stereo,atrim=duration={duration}[a{i}];"
            );
        }
    }
    for i in 0..parts.len() {
        let _ = write!(graph, "[s{i}][a{i}]");
    }
    let _ = write!(graph, "concat=n={}:v=1:a=1[v][a]", parts.len());
    let index = plan
        .args
        .iter()
        .position(|a| a == "-filter_complex")
        .expect("concat graph");
    plan.args[index + 1] = graph.into();
    Ok(plan)
}

/// Shared normalization recipe also used to locate existing normalized sources.
#[must_use]
pub fn normalization_recipe(raw: &Path, width: u32, height: u32) -> Recipe {
    use dupesift_synth::Filter;
    Recipe::reencode(raw, dupesift_core::types::Codec::H264)
        .with_clip(0, 60_000)
        .with_filter(Filter::Resize { width, height })
        .with_filter(Filter::Fps { fps_x1000: 24_000 })
        .with_preserve_aac()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dupesift_core::types::Codec;
    use std::process::Command;

    fn recipe(path: &Path) -> Recipe {
        Recipe::reencode(path, Codec::Mpeg2)
    }

    fn fixture(bins: &FfmpegBinaries, out: &Path, name: &str, frequency: u32) -> PathBuf {
        let path = out.join(format!("{name}.mkv"));
        let result = Command::new(bins.ffmpeg())
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=96x64:rate=10:duration=4",
                "-f",
                "lavfi",
                "-i",
            ])
            .arg(format!(
                "sine=frequency={frequency}:sample_rate=8000:duration=4"
            ))
            .args([
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-c:v",
                "mpeg4",
                "-threads",
                "1",
                "-c:a",
                "pcm_s16le",
                "-y",
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        path
    }
    fn audio_present(bins: &FfmpegBinaries, path: &Path) -> bool {
        let output = Command::new(bins.ffprobe())
            .args([
                "-v",
                "error",
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=index",
                "-of",
                "csv=p=0",
            ])
            .arg(path)
            .output()
            .unwrap();
        assert!(output.status.success());
        !output.stdout.is_empty()
    }
    fn frequency(bins: &FfmpegBinaries, path: &Path) -> usize {
        frequency_at(bins, path, "0.25")
    }
    fn frequency_at(bins: &FfmpegBinaries, path: &Path, start: &str) -> usize {
        let output = Command::new(bins.ffmpeg())
            .args(["-nostdin", "-v", "error", "-i"])
            .arg(path)
            .args([
                "-map", "0:a:0", "-ss", start, "-t", "0.5", "-ac", "1", "-ar", "8000", "-f",
                "s16le", "pipe:1",
            ])
            .output()
            .unwrap();
        assert!(output.status.success());
        let pcm: Vec<_> = output
            .stdout
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        pcm.windows(2).filter(|p| (p[0] < 0) != (p[1] < 0)).count() * 8000 / (2 * pcm.len())
    }
    /// Synthesis FFmpeg (`DUPESIFT_GEN_FFMPEG_DIR`, else the configured one). Without it the test prints
    /// SKIP and passes, unless `DUPESIFT_REQUIRE_FFMPEG` is set (repository FFmpeg test convention).
    fn synth_ffmpeg(test: &str) -> Option<FfmpegBinaries> {
        let bins = match std::env::var_os("DUPESIFT_GEN_FFMPEG_DIR") {
            Some(dir) => Some(FfmpegBinaries::from_dir(Path::new(&dir))),
            None => FfmpegBinaries::resolve().ok(),
        };
        assert!(
            bins.is_some() || std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none(),
            "DUPESIFT_REQUIRE_FFMPEG is set but synthesis FFmpeg is unavailable"
        );
        if bins.is_none() {
            eprintln!(
                "SKIP {test}: FFmpeg not found; set DUPESIFT_GEN_FFMPEG_DIR or DUPESIFT_FFMPEG_DIR"
            );
        }
        bins
    }
    #[test]
    fn letterbox_preserves_top_and_bottom_picture_content() {
        let Some(bins) = synth_ffmpeg("letterbox_preserves_top_and_bottom_picture_content") else {
            return;
        };
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("edge-markers.pgm");
        let mut pixels = b"P5\n96 64\n255\n".to_vec();
        for y in 0..64 {
            let value = if y < 8 {
                160
            } else if y >= 56 {
                224
            } else {
                64
            };
            pixels.extend(std::iter::repeat_n(value, 96));
        }
        std::fs::write(&source, pixels).unwrap();
        let mut recipe =
            recipe(&source).with_filter(dupesift_synth::Filter::Letterbox { bar_px: 8 });
        recipe.container = dupesift_synth::Container::Mkv;
        let path = render_recipe(&bins, &recipe, 0x0E7A_1C0B, temp.path()).unwrap();
        let decoded = Command::new(bins.ffmpeg())
            .args(["-v", "error", "-i"])
            .arg(path)
            .args([
                "-frames:v",
                "1",
                "-pix_fmt",
                "gray",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .output()
            .unwrap();
        assert!(decoded.status.success());
        assert_eq!(
            decoded.stdout.len(),
            96 * 64,
            "output dimensions must stay unchanged"
        );
        let row_mean = |y: usize| {
            decoded.stdout[y * 96..(y + 1) * 96]
                .iter()
                .map(|&p| u32::from(p))
                .sum::<u32>()
                / 96
        };
        assert!(row_mean(2) < 8 && row_mean(61) < 8, "black padding");
        assert!(
            row_mean(10) > 120,
            "top picture marker must survive scaling"
        );
        assert!(
            row_mean(53) > 180,
            "bottom picture marker must survive scaling"
        );
        assert!(row_mean(32) < 90, "middle picture stays in the middle");
    }

    #[test]
    fn generated_corpus_recipes_keep_and_replace_actual_audio_streams() {
        let Some(bins) =
            synth_ffmpeg("generated_corpus_recipes_keep_and_replace_actual_audio_streams")
        else {
            return;
        };
        let temp = tempfile::tempdir().unwrap();
        let a = fixture(&bins, temp.path(), "speech", 440);
        let b = fixture(&bins, temp.path(), "replacement", 880);
        assert!(audio_present(&bins, &a));
        let normalize = recipe(&a).with_clip(0, 3000);
        let source = render_recipe(&bins, &normalize, 1, temp.path()).unwrap();
        assert!(
            audio_present(&bins, &source),
            "normalization must retain source speech"
        );
        let talk = render_recipe(
            &bins,
            &recipe(&source).with_clip(1000, 1000),
            2,
            temp.path(),
        )
        .unwrap();
        assert!(audio_present(&bins, &talk));
        assert!(frequency(&bins, &talk).abs_diff(440) < 20);
        let dub = render_recipe(
            &bins,
            &recipe(&source).with_replace_audio(&b),
            3,
            temp.path(),
        )
        .unwrap();
        assert!(audio_present(&bins, &dub));
        assert!(frequency(&bins, &dub).abs_diff(880) < 20);
        let music_swap = render_recipe(
            &bins,
            &recipe(&source).with_replace_audio(&b),
            4,
            temp.path(),
        )
        .unwrap();
        assert!(frequency(&bins, &music_swap).abs_diff(880) < 20);

        let silent = dupesift_synth::render_recipe(&bins, &recipe(&a), 5, temp.path()).unwrap();
        assert!(!has_audio(&bins, &silent).unwrap());
        assert!(
            render_recipe(
                &bins,
                &recipe(&source).with_replace_audio(&silent),
                6,
                temp.path()
            )
            .is_err()
        );
        let still_silent = render_recipe(&bins, &recipe(&silent), 7, temp.path()).unwrap();
        assert!(!has_audio(&bins, &still_silent).unwrap());

        let parts = [&a, &silent, &b].map(|path| ConcatPart {
            source: path.clone(),
            start_ms: 1000,
            duration_ms: 1000,
        });
        let mut concat = plan_concat(&bins, &parts, "mixed", temp.path()).unwrap();
        // The LGPL test bundle has MPEG-4; retain the production audio graph unchanged.
        let encoder = concat.args.iter().position(|a| a == "libx264").unwrap();
        concat.args[encoder] = "mpeg4".into();
        let preset = concat.args.iter().position(|a| a == "-preset").unwrap();
        concat.args.drain(preset..preset + 2);
        let joined = dupesift_synth::render(&bins, &concat).unwrap();
        assert!(has_audio(&bins, &joined).unwrap());
        assert!(frequency_at(&bins, &joined, "0.25").abs_diff(440) < 20);
        assert_eq!(frequency_at(&bins, &joined, "1.25"), 0);
        assert!(frequency_at(&bins, &joined, "2.25").abs_diff(880) < 20);
    }
}
