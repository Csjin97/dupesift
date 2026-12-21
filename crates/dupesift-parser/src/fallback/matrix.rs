//! FFmpeg 9 rejects a reserved matrix at graph input, before setparams can run.
//! Only retry a failed decode, rewriting packet metadata in memory before decoding.
use super::{
    FfmpegBinaries,
    timeout::{FfmpegExecutionBudget, PROBE_TIMEOUT_SECS, run_with_timeout_cancellable_budgeted},
};
use crate::Cancel;
use dupesift_core::Result;
use std::{
    ffi::OsString,
    path::Path,
    process::{Command, Output, Stdio},
    time::Duration,
};

pub struct ReservedMatrix(Vec<OsString>);

impl ReservedMatrix {
    /// Called only before any frames have been returned to the consumer.
    pub fn probe(bins: &FfmpegBinaries, path: &Path, cancel: Cancel<'_>) -> Result<Option<Self>> {
        Self::probe_budgeted(bins, path, cancel, None)
    }

    fn probe_budgeted(
        bins: &FfmpegBinaries,
        path: &Path,
        cancel: Cancel<'_>,
        budget: Option<&FfmpegExecutionBudget>,
    ) -> Result<Option<Self>> {
        if cancel.fired() {
            return Err(dupesift_core::Error::Cancelled);
        }
        if budget.is_some_and(FfmpegExecutionBudget::exhausted) {
            return Ok(None);
        }
        let output = run_with_timeout_cancellable_budgeted(
            Command::new(bins.ffprobe())
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "v",
                    "-show_entries",
                    "stream=index,codec_name,color_space",
                    "-of",
                    "json",
                    "--",
                ])
                .arg(path),
            Duration::from_secs(PROBE_TIMEOUT_SECS),
            cancel,
            "reserved-matrix-probe",
            budget,
        )?;
        if !output.status.success() {
            return Ok(None);
        }
        Ok(serde_json::from_slice(&output.stdout)
            .ok()
            .as_ref()
            .and_then(Self::from_streams))
    }

    fn from_streams(json: &serde_json::Value) -> Option<Self> {
        let mut opts = Vec::new();
        for stream in json["streams"].as_array()? {
            if stream["color_space"] != "reserved" {
                continue;
            }
            let filter = match stream["codec_name"].as_str()? {
                "mpeg2video" => "mpeg2_metadata=matrix_coefficients=2",
                "h264" => "h264_metadata=matrix_coefficients=2",
                "hevc" => "hevc_metadata=matrix_coefficients=2",
                "av1" => "av1_metadata=matrix_coefficients=2",
                _ => continue,
            };
            opts.push(format!("-bsf:{}", stream["index"].as_u64()?).into());
            opts.push(filter.into());
        }
        (!opts.is_empty()).then_some(Self(opts))
    }

    /// Multi-seek repeats the same input. Apply per-input options to each occurrence.
    pub fn apply(&self, args: &mut Vec<OsString>) {
        for i in (0..args.len()).rev() {
            if args[i] == "-i" {
                args.splice(i..i, self.0.iter().cloned());
            }
        }
    }
}

pub(super) fn run_video(
    bins: &FfmpegBinaries,
    path: &Path,
    mut args: Vec<OsString>,
    timeout: Duration,
    cancel: Cancel<'_>,
    caller: &'static str,
    budget: Option<&FfmpegExecutionBudget>,
) -> Result<Output> {
    let run = |args: &[OsString]| {
        run_with_timeout_cancellable_budgeted(
            Command::new(bins.ffmpeg()).args(args).stdin(Stdio::null()),
            timeout,
            cancel,
            caller,
            budget,
        )
    };
    let output = run(&args)?;
    if !output.status.success()
        && output.stdout.is_empty()
        && String::from_utf8_lossy(&output.stderr).contains("Invalid color space")
        && let Some(fix) = ReservedMatrix::probe_budgeted(bins, path, cancel, budget)?
    {
        fix.apply(&mut args);
        return run(&args);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_prevents_probe_and_retry() {
        let pause = std::sync::atomic::AtomicBool::new(true);
        let bins = FfmpegBinaries::new("missing".into(), "missing".into());
        let cancel = Cancel {
            pause: Some(&pause),
            ..Cancel::default()
        };
        assert!(matches!(
            ReservedMatrix::probe(&bins, Path::new("reserved.mpg"), cancel),
            Err(dupesift_core::Error::Cancelled)
        ));
    }

    #[test]
    fn only_reserved_streams_are_rewritten() {
        let fix = ReservedMatrix::from_streams(&serde_json::json!({"streams":[
            {"index":0,"codec_name":"h264","color_space":"bt709"},
            {"index":1,"codec_name":"hevc","color_space":"reserved"},
            {"index":2,"codec_name":"av1"}
        ]}))
        .unwrap();
        let mut args = vec!["-i".into(), "a".into(), "-i".into(), "a".into()];
        fix.apply(&mut args);
        for input in args.chunks_exact(4) {
            assert_eq!(
                input,
                ["-bsf:1", "hevc_metadata=matrix_coefficients=2", "-i", "a"]
            );
        }
        assert_eq!(args.len(), 8);
    }
}
