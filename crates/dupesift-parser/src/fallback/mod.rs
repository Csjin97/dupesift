mod binary;
mod matrix;
pub use matrix::ReservedMatrix;
pub mod concurrency;
mod decode;
mod events;
mod probe;
mod timeout;
pub(crate) mod uniform_stream;

use std::collections::VecDeque;

use dupesift_core::Error;

pub use binary::FfmpegBinaries;
pub use concurrency::{DecodeConcurrency, DecodePermit};
#[cfg(any(test, feature = "test-support"))]
pub use decode::decode_sparse;
pub use decode::{
    FFMPEG_VIDEO_DECODE_THREADS, HwDecodeDevice, MAX_VIDEO_DECODE_THREADS, RESET_COLOR_TAGS,
    decode_frame_at, decode_sparse_strided_with_streaming, decode_thumb_frame_at,
    decode_thumb_frame_at_cancel, decode_thumb_with_fallback, fallback_spawn_plan, format_seconds,
    full_grid_len, hwaccel_input_args, list_hardware_decode_devices,
    log_hardware_decode_device_once, set_hwaccel_device, set_video_decode_threads,
    thumb_decode_args, video_decode_threads,
};
#[cfg(any(feature = "heavy-tests", feature = "gpu-tests"))]
pub use decode::{decode_timestamp_grid, plan_fallback_timestamps};
pub use events::{
    DecodeFallback, DecodeFallbackCounts, record_decode_attempt, record_decode_fallback,
};
pub(crate) use probe::MAX_PROBE_DIMENSION;
pub(crate) use probe::probe_fallback_with_audio_hint;
pub use probe::{probe_fallback, probe_fallback_cancellable};
pub use timeout::{
    BudgetCharge, FileBudgetClock, RENDER_TIMEOUT_SECS, TIMEOUT_TOKEN, file_execution_budget,
    hide_console_window, run_with_timeout, run_with_timeout_cancellable,
    run_with_timeout_cancellable_fn, set_ffmpeg_child_spawned_observer, set_file_execution_budget,
    spawn_fallback_child, wait_child_without_holding_lock,
};
pub use uniform_stream::{DecodeSurface, HW_DOWNLOAD_FILTER, MidstreamResume, hw_decode_args};

pub const FALLBACK_ATTEMPTED_TOKEN: &str = "dupesift-fallback-already-attempted";

/// Bounded ring of recent FFmpeg stderr lines, joined with `" | "` on error.
#[derive(Debug)]
pub struct StderrTail {
    lines: VecDeque<String>,
    limit: usize,
}

impl StderrTail {
    pub const DEFAULT_LIMIT: usize = 8;

    #[must_use]
    pub fn new(limit: usize) -> Self {
        Self {
            lines: VecDeque::with_capacity(limit),
            limit,
        }
    }

    pub fn push(&mut self, line: String) {
        if self.limit == 0 {
            return;
        }
        if self.lines.len() == self.limit {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    #[must_use]
    pub fn join(&self) -> String {
        let mut out = String::new();
        for (i, line) in self.lines.iter().enumerate() {
            if i > 0 {
                out.push_str(" | ");
            }
            out.push_str(line);
        }
        out
    }

    /// [`Self::join`] with the input path replaced by `<input>`: FFmpeg error lines name the
    /// file, and this text goes to logs and stored errors.
    #[must_use]
    pub fn join_scrubbed(&self, input: &std::path::Path) -> String {
        decode::scrub_input_path(&self.join(), input)
    }
}

#[must_use]
pub fn should_probe_fallback(err: &Error) -> bool {
    matches!(err, Error::Unsupported(_) | Error::Parse(_))
}

pub(crate) fn can_retry_decode(err: &Error) -> bool {
    !matches!(err, Error::Cancelled) && !err.to_string().contains(TIMEOUT_TOKEN)
}

pub(crate) fn mark_fallback_attempted(err: Error) -> Error {
    let mark = |message: String| format!("{FALLBACK_ATTEMPTED_TOKEN}: {message}");
    match err {
        Error::Parse(message) => Error::Parse(mark(message)),
        Error::Unsupported(message) => Error::Unsupported(mark(message)),
        Error::Decode(message) => Error::Decode(mark(message)),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timed_out_or_cancelled_decodes_cannot_be_retried() {
        assert!(!can_retry_decode(&Error::Decode(format!(
            "ffmpeg {TIMEOUT_TOKEN} 1s"
        ))));
        assert!(!can_retry_decode(&Error::Cancelled));
        assert!(can_retry_decode(&Error::Decode(
            "hardware device unavailable".into()
        )));
    }

    #[test]
    fn probe_fallback_escalates_on_unsupported_and_parse_only() {
        assert!(should_probe_fallback(&Error::Unsupported("av1".into())));
        assert!(should_probe_fallback(&Error::Parse("bad box".into())));
        assert!(!should_probe_fallback(&Error::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "missing"
        ))));
        assert!(!should_probe_fallback(&Error::Decode("x".into())));
    }

    #[test]
    fn stderr_tail_keeps_last_n_lines_matching_vec_truncation() {
        let mut tail = StderrTail::new(StderrTail::DEFAULT_LIMIT);
        let mut legacy = Vec::new();
        assert!(tail.lines.is_empty());
        assert_eq!(tail.join(), "");

        for i in 0..20 {
            let line = format!("error line {i}");
            tail.push(line.clone());
            legacy.push(line);
            if legacy.len() > StderrTail::DEFAULT_LIMIT {
                legacy.remove(0);
            }
            assert_eq!(tail.lines.len(), legacy.len());
            assert_eq!(tail.lines.iter().cloned().collect::<Vec<_>>(), legacy);
            assert_eq!(tail.join(), legacy.join(" | "));
        }

        let mut zero = StderrTail::new(0);
        zero.push("ignored".to_owned());
        assert!(zero.lines.is_empty());
        assert_eq!(zero.join(), "");
    }

    #[test]
    fn stderr_tail_scrubbed_join_hides_the_input_path() {
        let input = std::path::Path::new("/synthetic/library/secret-title.mkv");
        let mut tail = StderrTail::new(StderrTail::DEFAULT_LIMIT);
        tail.push(format!("Error opening input file {}.", input.display()));
        tail.push("Error opening input files: Invalid data found".to_owned());
        let text = tail.join_scrubbed(input);
        assert!(!text.contains("secret-title"), "{text}");
        assert!(
            text.contains("<input>") && text.contains("Invalid data found"),
            "{text}"
        );
    }
}
