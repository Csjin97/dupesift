//! Precise-scan Chromaprint extraction. Failure to find or use audio is not relation evidence.
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use dupesift_core::{Error, Result};
use dupesift_matcher::audio::{
    AudioFingerprint, AudioSidecar, DELAY_SAMPLES, MAX_WORDS, SAMPLE_RATE, word_ms,
};
use dupesift_parser::fallback::{
    FfmpegBinaries, run_with_timeout, run_with_timeout_cancellable_fn,
};

const MAX_AUDIO_DURATION_MS: u64 = 2 * 60 * 60 * 1000;
const AUDIO_TIMEOUT: Duration = Duration::from_secs(120);

pub(crate) fn unavailable() -> Vec<u8> {
    AudioSidecar::Unavailable.encode()
}

/// A muxer listing returns at once; the bound only keeps a hung FFmpeg from stalling server start.
const MUXER_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Errors (including a timeout) mean "not available"; callers log them as warnings.
pub(crate) fn chromaprint_available(bins: &FfmpegBinaries) -> Result<bool> {
    let output = run_with_timeout(
        Command::new(bins.ffmpeg())
            .args(["-nostdin", "-hide_banner", "-muxers"])
            .stdin(std::process::Stdio::null()),
        MUXER_PROBE_TIMEOUT,
        "chromaprint_muxer_probe",
    )?;
    if !output.status.success() {
        return Err(Error::Unsupported(format!(
            "FFmpeg muxer probe failed with {:?}",
            output.status.code()
        )));
    }
    Ok(muxer_output_contains_chromaprint(&output.stdout)
        || muxer_output_contains_chromaprint(&output.stderr))
}

fn muxer_output_contains_chromaprint(output: &[u8]) -> bool {
    String::from_utf8_lossy(output).lines().any(|line| {
        let mut fields = line.split_ascii_whitespace();
        fields
            .next()
            .is_some_and(|flag| flag == "E" || flag == "E...")
            && fields.next() == Some("chromaprint")
    })
}

/// Input options of the audio route: word times and silence spans start at zero.
pub(crate) const INPUT_ARGS: [&str; 2] = ["-copyts", "-start_at_zero"];

/// Output options of the audio route, up to the output target. The merged frame run
/// (`decode::merged_ffmpeg_args`) reuses them unchanged.
pub(crate) const OUTPUT_ARGS: [&str; 21] = [
    "-map",
    "0:a:0",
    "-vn",
    "-sn",
    "-dn",
    "-ac",
    "1",
    "-ar",
    "11025",
    "-af",
    "aresample=11025:first_pts=0,silencedetect=noise=-50dB:d=0.1,asetnsamples=n=11025:p=0,ashowinfo",
    "-t",
    "7201",
    "-progress",
    "pipe:2",
    "-f",
    "chromaprint",
    "-algorithm",
    "1",
    "-fp_format",
    "raw",
];

fn chromaprint_command(bins: &FfmpegBinaries, path: &Path) -> Command {
    let mut command = Command::new(bins.ffmpeg());
    command
        .args(["-nostdin", "-hide_banner", "-nostats", "-v", "info"])
        .args(INPUT_ARGS)
        .arg("-i")
        .arg(path)
        .args(OUTPUT_ARGS)
        .arg("pipe:1");
    command
}

/// True when the audio of a file this long can be extracted in the same FFmpeg run as its
/// frames. Other durations store [`unavailable`] through [`build`] without decoding.
pub(crate) fn mergeable(duration_ms: u64) -> bool {
    duration_ms > 0 && duration_ms <= MAX_AUDIO_DURATION_MS
}

/// Whether a stderr line of the merged run is one [`finish_output`] reads. The merged run logs
/// at info level for the whole video, so only these lines are kept.
pub(crate) fn is_audio_stderr_line(line: &str) -> bool {
    [
        "silence_start: ",
        "silence_end: ",
        "ashowinfo",
        "progress=end",
        "Audio:",
        "matches no streams",
    ]
    .iter()
    .any(|key| line.contains(key))
}

/// The sidecar from a merged run that exited successfully: `stderr` holds the lines kept by
/// [`is_audio_stderr_line`] and `fingerprint` the Chromaprint output file.
pub(crate) fn finish_merged(
    path: &Path,
    duration_ms: u64,
    stderr: &str,
    fingerprint: &[u8],
    elapsed: Duration,
) -> Result<Vec<u8>> {
    // A merged stderr stream may lose timeline records. Leave this file
    // pending for standalone extraction instead of caching missing evidence.
    let state = finish_output(path, duration_ms, true, None, stderr, fingerprint, elapsed);
    if state == AudioSidecar::Unavailable {
        return Err(Error::Unsupported(
            "Incomplete merged audio timeline".into(),
        ));
    }
    Ok(state.encode())
}

pub fn build(
    bins: &FfmpegBinaries,
    path: &Path,
    duration_ms: u64,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<u8>> {
    if cancelled() {
        return Err(Error::Cancelled);
    }
    if duration_ms == 0 || duration_ms > MAX_AUDIO_DURATION_MS {
        tracing::debug!(
            duration_ms,
            path = %crate::redact::redact_fs_path(path),
            "precise audio fingerprint unavailable for unsupported duration"
        );
        return Ok(unavailable());
    }
    let mut command = chromaprint_command(bins, path);
    let start = Instant::now();
    let decoded =
        run_with_timeout_cancellable_fn(&mut command, AUDIO_TIMEOUT, cancelled, "precise_audio");
    if cancelled() {
        return Err(Error::Cancelled);
    }
    let decoded = match decoded {
        Ok(output) => output,
        Err(Error::Decode(_)) => {
            tracing::warn!(path = %crate::redact::redact_fs_path(path), "audio decode timed out");
            return Ok(unavailable());
        }
        Err(error) => return Err(error),
    };
    Ok(finish_output(
        path,
        duration_ms,
        decoded.status.success(),
        decoded.status.code(),
        &String::from_utf8_lossy(&decoded.stderr),
        &decoded.stdout,
        start.elapsed(),
    )
    .encode())
}

/// `fingerprint` is the raw Chromaprint output; `code` is only logged.
fn finish_output(
    path: &Path,
    duration_ms: u64,
    success: bool,
    code: Option<i32>,
    stderr: &str,
    fingerprint: &[u8],
    elapsed: Duration,
) -> AudioSidecar {
    if !success {
        if stderr.contains("matches no streams") {
            tracing::debug!(
                path = %crate::redact::redact_fs_path(path),
                "video has no primary audio stream"
            );
            return AudioSidecar::Unavailable;
        }
        tracing::warn!(
            status = ?code,
            path = %crate::redact::redact_fs_path(path),
            "Chromaprint extraction failed"
        );
        return AudioSidecar::Unavailable;
    }
    if !stderr.contains("progress=end") || stderr.matches("Audio:").count() > 2 {
        tracing::warn!(
            path = %crate::redact::redact_fs_path(path),
            "Chromaprint output lacks a complete single-audio timeline"
        );
        return AudioSidecar::Unavailable;
    }
    let Some(covered) = decoded_duration(stderr) else {
        tracing::warn!(
            path = %crate::redact::redact_fs_path(path),
            "Chromaprint output has a gapped audio timeline"
        );
        return AudioSidecar::Unavailable;
    };
    if covered == 0
        || covered > MAX_AUDIO_DURATION_MS
        || !fingerprint.len().is_multiple_of(4)
        || fingerprint.len() / 4 > MAX_WORDS
    {
        tracing::warn!(
            path = %crate::redact::redact_fs_path(path),
            covered_ms = covered,
            bytes = fingerprint.len(),
            "invalid Chromaprint output for AUD3"
        );
        return AudioSidecar::Unavailable;
    }
    let Ok(silences) = silent_intervals(stderr, covered) else {
        return AudioSidecar::Unavailable;
    };
    // Invalid windows alone cannot prove silence. Require a complete decoded
    // timeline and a measured silence span covering it, including the tail.
    if covered >= duration_ms
        && silences
            .iter()
            .any(|&(start, end)| start == 0 && end >= covered)
    {
        return AudioSidecar::Silent;
    }
    if fingerprint.is_empty() {
        return AudioSidecar::Unavailable;
    }
    let words: Vec<_> = fingerprint
        .chunks_exact(4)
        .map(|bytes| u32::from_ne_bytes(bytes.try_into().expect("four bytes")))
        .collect();
    let valid = (0..words.len())
        .map(|i| {
            let end = word_ms(i);
            let begin = end.saturating_sub(DELAY_SAMPLES * 1000 / SAMPLE_RATE);
            end <= covered && !silences.iter().any(|&(a, b)| a <= end && b >= begin)
        })
        .collect();
    let fingerprint = AudioFingerprint {
        duration_ms: covered,
        words,
        valid,
    };
    tracing::debug!(
        stage = "precise_audio",
        elapsed_ms = elapsed.as_millis(),
        words = fingerprint.words.len(),
        valid_words = fingerprint.valid.iter().filter(|&&valid| valid).count(),
        covered_ms = covered,
        "Chromaprint audio extracted"
    );
    AudioSidecar::Analyzed(fingerprint)
}

fn silent_intervals(stderr: &str, end: u64) -> Result<Vec<(u64, u64)>> {
    let mut spans = Vec::new();
    let mut start = None;
    for line in stderr.lines() {
        for (tag, is_start) in [("silence_start: ", true), ("silence_end: ", false)] {
            if let Some((_, value)) = line.split_once(tag) {
                let seconds = value
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .parse::<f64>()
                    .map_err(|_| Error::Unsupported("Invalid audio silence metadata".into()))?;
                if !seconds.is_finite() || seconds < 0.0 {
                    return Err(Error::Unsupported("Invalid audio silence timestamp".into()));
                }
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let ms = (seconds * 1000.0) as u64;
                if is_start {
                    if start.replace(ms).is_some() {
                        return Err(Error::Unsupported(
                            "Overlapping audio silence events".into(),
                        ));
                    }
                } else {
                    let Some(begin) = start.take().filter(|&begin| begin <= ms) else {
                        return Err(Error::Unsupported(
                            "Incomplete audio silence interval".into(),
                        ));
                    };
                    spans.push((begin, ms));
                }
            }
        }
    }
    if let Some(start) = start {
        spans.push((start, end));
    }
    Ok(spans)
}

fn decoded_duration(stderr: &str) -> Option<u64> {
    let mut end = 0_u64;
    let mut seen = false;
    for line in stderr
        .lines()
        .filter(|line| line.contains("ashowinfo") && line.contains("nb_samples:"))
    {
        let value = |key: &str| {
            line.split_whitespace()
                .find_map(|part| part.strip_prefix(key)?.parse::<u64>().ok())
        };
        let pts = value("pts:")?;
        let samples = value("nb_samples:")?;
        if pts != end {
            return None;
        }
        end = pts.checked_add(samples)?;
        seen = true;
    }
    seen.then(|| end * 1000 / SAMPLE_RATE)
}

#[cfg(test)]
mod tests {
    use dupesift_matcher::audio::AudioFingerprint;

    use super::*;

    #[test]
    fn muxer_probe_finds_chromaprint_on_either_output_stream() {
        let muxers = b"ffmpeg version 6.1\n E          chromaprint      Chromaprint\n";
        assert!(muxer_output_contains_chromaprint(muxers));
        assert!(!muxer_output_contains_chromaprint(
            b" D          chromaprint      not an encoder\n"
        ));
    }

    #[test]
    fn silence_intervals_preserve_an_unfinished_tail() {
        assert_eq!(
            silent_intervals(
                "silence_start: 1.5\nsilence_end: 2.5 | silence_duration: 1\nsilence_start: 9",
                10_000,
            )
            .unwrap(),
            [(1_500, 2_500), (9_000, 10_000)]
        );
        assert!(silent_intervals("silence_start: NaN", 10_000).is_err());
    }

    #[test]
    fn failed_decode_and_incomplete_timelines_never_prove_silence() {
        let classify = |success, log: &str| {
            finish_output(
                Path::new("synthetic.mp4"),
                4000,
                success,
                None,
                log,
                &[0; 48],
                Duration::ZERO,
            )
        };
        let full = "ashowinfo pts:0 nb_samples:44100\nsilence_start: 0\nprogress=end";
        assert_eq!(classify(true, full), AudioSidecar::Silent);
        assert_eq!(classify(false, full), AudioSidecar::Unavailable);
        assert_eq!(
            classify(false, "matches no streams"),
            AudioSidecar::Unavailable
        );
        assert_eq!(
            classify(true, "silence_start: 0\nprogress=end"),
            AudioSidecar::Unavailable
        );
        assert_eq!(
            classify(true, "ashowinfo pts:1 nb_samples:44100\nprogress=end"),
            AudioSidecar::Unavailable
        );
        assert_eq!(
            classify(true, "ashowinfo pts:0 nb_samples:44100"),
            AudioSidecar::Unavailable
        );
        assert!(
            matches!(classify(true, "ashowinfo pts:0 nb_samples:44100\nsilence_start: 0.1\nprogress=end"), AudioSidecar::Analyzed(fp) if !fp.valid.iter().any(|&v| v))
        );
    }

    #[test]
    fn decoded_duration_rejects_gaps() {
        assert_eq!(
            decoded_duration(
                "ashowinfo pts:0 nb_samples:11025\nashowinfo pts:11025 nb_samples:500"
            ),
            Some(1_045)
        );
        assert_eq!(decoded_duration("ashowinfo pts:1 nb_samples:11025"), None);
        assert!(
            finish_merged(
                Path::new("sample.mp4"),
                10_000,
                "ashowinfo pts:1 nb_samples:11025\nprogress=end",
                &[1; 400],
                Duration::ZERO,
            )
            .is_err()
        );
    }

    #[test]
    fn bundled_ffmpeg_separates_tone_and_silence_validity_when_available() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            eprintln!("SKIP precise audio extraction: bundled FFmpeg unavailable");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        for (name, filter) in [
            ("tone.wav", "sine=frequency=440:duration=12"),
            ("silence.wav", "anullsrc=r=11025:cl=mono:d=12"),
        ] {
            let path = dir.path().join(name);
            assert!(
                Command::new(bins.ffmpeg())
                    .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", filter, "-y"])
                    .arg(&path)
                    .status()
                    .unwrap()
                    .success()
            );
            let blob = build(&bins, &path, 12_000, &|| false).unwrap();
            if name == "tone.wav" {
                let fp = AudioFingerprint::decode(&blob).expect("timestamped Chromaprint");
                assert!(fp.valid.iter().any(|valid| *valid));
            } else {
                assert_eq!(AudioSidecar::decode(&blob), Some(AudioSidecar::Silent));
            }
        }
    }

    #[test]
    fn build_cancels_in_flight_child_without_polling_thread() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let fake_ffmpeg = {
            let p = dir.path().join("slow-ffmpeg.cmd");
            std::fs::write(
                &p,
                "@echo off\r\npowershell.exe -NoProfile -NonInteractive -Command \"Start-Sleep -Seconds 30\"\r\n",
            )
            .unwrap();
            p
        };
        #[cfg(unix)]
        let fake_ffmpeg = {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.path().join("slow-ffmpeg.sh");
            std::fs::write(&p, "#!/bin/sh\nsleep 30\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let bins = FfmpegBinaries::new(fake_ffmpeg.clone(), fake_ffmpeg);
        let flag = Arc::new(AtomicBool::new(false));
        let flipper = Arc::clone(&flag);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            flipper.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let err = build(
            &bins,
            Path::new("/synthetic/cancel-audio.mp4"),
            10_000,
            &|| flag.load(Ordering::Acquire),
        )
        .expect_err("mid-flight cancel must abort audio build");
        assert!(matches!(err, Error::Cancelled), "got {err:?}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "audio cancel took {:?}",
            started.elapsed()
        );
    }
}
