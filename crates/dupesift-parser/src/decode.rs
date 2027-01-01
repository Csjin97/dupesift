use std::path::Path;

use dupesift_core::{Error, Result};

use crate::cancel::Cancel;
use crate::fallback::{self, FfmpegBinaries};
use crate::probe::VideoMetadata;
use crate::sparse::GrayscaleFrame;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedVideo {
    pub metadata: VideoMetadata,
    pub frames: Vec<GrayscaleFrame>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanonicalSampleDecode {
    Seek(GrayscaleFrame),
    Replay(GrayscaleFrame),
}

impl CanonicalSampleDecode {
    #[must_use]
    pub fn frame(&self) -> &GrayscaleFrame {
        match self {
            Self::Seek(frame) | Self::Replay(frame) => frame,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn used_seek(&self) -> bool {
        matches!(self, Self::Seek(_))
    }
}

fn usable_duration_ms(metadata: &VideoMetadata) -> Option<u64> {
    metadata
        .duration
        .map(dupesift_core::types::VideoDuration::as_millis)
        .filter(|ms| *ms > 0)
}

fn required_duration_ms(metadata: &VideoMetadata) -> Result<u64> {
    usable_duration_ms(metadata)
        .ok_or_else(|| Error::Unsupported("decode: probe reported no usable duration".into()))
}

fn within_dimension_cap(metadata: &VideoMetadata) -> bool {
    let cap = crate::fallback::MAX_PROBE_DIMENSION;
    metadata.resolution.width <= cap && metadata.resolution.height <= cap
}

pub fn probe_for_decode(
    bins: &FfmpegBinaries,
    path: &Path,
    cancel: Cancel<'_>,
) -> Result<VideoMetadata> {
    probe_for_decode_with_audio_hint(bins, path, cancel).map(|(metadata, _)| metadata)
}

/// True indicates a single video track in a supported container. False is unknown.
pub fn probe_for_decode_with_audio_hint(
    bins: &FfmpegBinaries,
    path: &Path,
    cancel: Cancel<'_>,
) -> Result<(VideoMetadata, bool)> {
    let native = match crate::probe::probe_cancellable_with_audio_hint(path, cancel) {
        Ok((metadata, video_only)) => {
            if !metadata.resolution.is_empty()
                && within_dimension_cap(&metadata)
                && usable_duration_ms(&metadata).is_some()
            {
                return Ok((metadata, video_only));
            }
            // A header size past the cap is not trusted: frame buffers are sized from it, so ask
            // ffprobe (which applies the same cap) instead.
            Some(metadata).filter(within_dimension_cap)
        }
        Err(err) if fallback::should_probe_fallback(&err) => None,
        Err(err) => return Err(err),
    };

    let probed = fallback::probe_fallback_with_audio_hint(bins, path, cancel);
    let video_only = matches!(&probed, Ok((_, true)));
    merge_fallback_probe(native, probed.map(|(metadata, _)| metadata))
        .map(|metadata| (metadata, video_only))
}

fn merge_fallback_probe(
    native: Option<VideoMetadata>,
    probed: Result<VideoMetadata>,
) -> Result<VideoMetadata> {
    match probed {
        Ok(metadata) if !metadata.resolution.is_empty() => Ok(metadata),
        Ok(weak) => Ok(native.filter(|m| !m.resolution.is_empty()).unwrap_or(weak)),
        // A timed-out or cancelled ffprobe is final: falling back to the weak native metadata
        // would send the file down the same retry chain and run ffprobe again.
        Err(err) if !fallback::can_retry_decode(&err) => Err(err),
        Err(err) => native.ok_or_else(|| fallback::mark_fallback_attempted(err)),
    }
}

pub fn probe_and_decode_sparse_budgets_streaming_with_hwaccel<F>(
    bins: &FfmpegBinaries,
    path: &Path,
    fallback_budget: usize,
    conc: &crate::fallback::DecodeConcurrency,
    cancel: Cancel<'_>,
    hwaccel: bool,
    mut on_frame: F,
) -> Result<VideoMetadata>
where
    F: FnMut(&GrayscaleFrame) -> Result<()>,
{
    probe_and_decode_sparse_impl_streaming(
        bins,
        path,
        fallback_budget,
        conc,
        cancel,
        hwaccel,
        |frame, _| on_frame(frame),
    )
}

pub fn probe_and_decode_sparse_budgets_streaming_planned_with_hwaccel<F>(
    bins: &FfmpegBinaries,
    path: &Path,
    fallback_budget: usize,
    conc: &crate::fallback::DecodeConcurrency,
    cancel: Cancel<'_>,
    hwaccel: bool,
    on_frame: F,
) -> Result<VideoMetadata>
where
    F: FnMut(&GrayscaleFrame, &VideoMetadata) -> Result<()>,
{
    probe_and_decode_sparse_impl_streaming(
        bins,
        path,
        fallback_budget,
        conc,
        cancel,
        hwaccel,
        on_frame,
    )
}

fn probe_and_decode_sparse_impl_streaming<F>(
    bins: &FfmpegBinaries,
    path: &Path,
    fallback_budget: usize,
    conc: &crate::fallback::DecodeConcurrency,
    cancel: Cancel<'_>,
    hwaccel: bool,
    mut on_frame: F,
) -> Result<VideoMetadata>
where
    F: FnMut(&GrayscaleFrame, &VideoMetadata) -> Result<()>,
{
    if cancel.fired() {
        return Err(Error::Cancelled);
    }
    let probe_start = std::time::Instant::now();
    let metadata = probe_for_decode(bins, path, cancel)?;
    let probe_ms = u64::try_from(probe_start.elapsed().as_millis()).unwrap_or(u64::MAX);
    tracing::debug!(probe_ms, "probe complete");
    if probe_ms >= 2_000 {
        tracing::warn!(probe_ms, "slow probe (native parse + ffprobe fallback)");
    }

    decode_sparse_impl_streaming_preprobed(
        bins,
        path,
        &metadata,
        fallback_budget,
        conc,
        cancel,
        hwaccel,
        &mut on_frame,
    )?;

    Ok(metadata)
}

fn replay_canonical_sample_at_cancel(
    bins: &FfmpegBinaries,
    path: &Path,
    metadata: &VideoMetadata,
    fallback_budget: usize,
    target_ts_ms: u64,
    cancel: Cancel<'_>,
) -> Result<GrayscaleFrame> {
    let mut captured = None;
    let result = decode_sparse_budgets_streaming_preprobed_with_hwaccel(
        bins,
        path,
        metadata,
        fallback_budget,
        &fallback::DecodeConcurrency::new(1),
        cancel,
        false,
        |frame| {
            if frame.timestamp_ms == target_ts_ms {
                captured = Some(frame.clone());
                return Err(Error::Cancelled);
            }
            Ok(())
        },
    );
    if cancel.fired() {
        return Err(Error::Cancelled);
    }
    captured.map_or_else(
        || {
            result?;
            Err(Error::Decode(
                "thumbnail: requested scene sample is unavailable".to_owned(),
            ))
        },
        Ok,
    )
}

/// Decodes an evidence sample with exact PTS/pixel parity to the canonical sparse stream.
///
/// Uses the canonical seek fast path for all codecs, containers, rotations, durations, and
/// timeline positions by anchoring `STARTPTS` to the stream's actual first reference frame and
/// backing off on seek overshoot or open-GOP leading pictures. Any PTS mismatch or decode failure
/// falls back to start-from-zero canonical replay.
#[allow(clippy::too_many_arguments)]
pub fn decode_canonical_sample_at_cancel(
    bins: &FfmpegBinaries,
    path: &Path,
    metadata: &VideoMetadata,
    fallback_budget: usize,
    target_ts_ms: u64,
    cancel: Cancel<'_>,
) -> Result<CanonicalSampleDecode> {
    if cancel.fired() {
        return Err(Error::Cancelled);
    }
    if fallback_budget > 0 && usable_duration_ms(metadata).is_some() {
        match fallback::uniform_stream::decode_uniform_sample_from_seek(
            bins,
            path,
            metadata.resolution.width,
            metadata.resolution.height,
            target_ts_ms,
            cancel,
        ) {
            Ok(frame) if frame.timestamp_ms == target_ts_ms => {
                return Ok(CanonicalSampleDecode::Seek(frame));
            }
            Ok(frame) => tracing::warn!(
                expected_pts_ms = target_ts_ms,
                actual_pts_ms = frame.timestamp_ms,
                "canonical thumbnail seek PTS changed; replaying from stream start"
            ),
            Err(error) if !fallback::can_retry_decode(&error) => return Err(error),
            Err(error) => tracing::warn!(
                error = %error,
                "canonical thumbnail seek failed; replaying from stream start"
            ),
        }
    }
    replay_canonical_sample_at_cancel(bins, path, metadata, fallback_budget, target_ts_ms, cancel)
        .map(CanonicalSampleDecode::Replay)
}

/// Decodes multiple canonical evidence samples from the same video, using a single multi-seek
/// FFmpeg process when at least two timestamps qualify and falling back per-timestamp to
/// [`decode_canonical_sample_at_cancel`] on miss, near-start targets, or non-fatal multi-seek
/// errors. Cancellation and execution-budget timeouts abort the batch immediately.
pub fn decode_canonical_samples_at_cancel(
    bins: &FfmpegBinaries,
    path: &Path,
    metadata: &VideoMetadata,
    fallback_budget: usize,
    target_ts_ms: &[u64],
    cancel: Cancel<'_>,
) -> Result<Vec<Result<CanonicalSampleDecode>>> {
    if cancel.fired() {
        return Err(Error::Cancelled);
    }
    if target_ts_ms.is_empty() {
        return Ok(Vec::new());
    }
    if target_ts_ms.len() == 1 {
        return match decode_canonical_sample_at_cancel(
            bins,
            path,
            metadata,
            fallback_budget,
            target_ts_ms[0],
            cancel,
        ) {
            Ok(decoded) => Ok(vec![Ok(decoded)]),
            Err(err) if !fallback::can_retry_decode(&err) => Err(err),
            Err(err) => Ok(vec![Err(err)]),
        };
    }

    let mut results: Vec<Option<Result<CanonicalSampleDecode>>> =
        (0..target_ts_ms.len()).map(|_| None).collect();

    if fallback_budget > 0 && usable_duration_ms(metadata).is_some() {
        match fallback::uniform_stream::decode_uniform_samples_from_multi_seek(
            bins,
            path,
            metadata.resolution.width,
            metadata.resolution.height,
            target_ts_ms,
            cancel,
        ) {
            Ok(frames) => {
                for (slot, (frame, &expected_ms)) in
                    results.iter_mut().zip(frames.into_iter().zip(target_ts_ms))
                {
                    if let Some(frame) = frame
                        && frame.timestamp_ms == expected_ms
                    {
                        *slot = Some(Ok(CanonicalSampleDecode::Seek(frame)));
                    }
                }
            }
            Err(error) if !fallback::can_retry_decode(&error) => return Err(error),
            Err(error) => tracing::warn!(
                error = %error,
                count = target_ts_ms.len(),
                "canonical multi-seek failed; falling back to single-sample decode"
            ),
        }
    }

    let mut out = Vec::with_capacity(target_ts_ms.len());
    for (slot, &ts_ms) in results.into_iter().zip(target_ts_ms) {
        if let Some(decoded) = slot {
            out.push(decoded);
            continue;
        }
        if cancel.fired() {
            return Err(Error::Cancelled);
        }
        match decode_canonical_sample_at_cancel(
            bins,
            path,
            metadata,
            fallback_budget,
            ts_ms,
            cancel,
        ) {
            Ok(decoded) => out.push(Ok(decoded)),
            Err(err) if !fallback::can_retry_decode(&err) => return Err(err),
            Err(err) => out.push(Err(err)),
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub fn decode_sparse_budgets_streaming_preprobed_with_hwaccel<F>(
    bins: &FfmpegBinaries,
    path: &Path,
    metadata: &VideoMetadata,
    fallback_budget: usize,
    conc: &crate::fallback::DecodeConcurrency,
    cancel: Cancel<'_>,
    hwaccel: bool,
    mut on_frame: F,
) -> Result<()>
where
    F: FnMut(&GrayscaleFrame) -> Result<()>,
{
    if cancel.fired() {
        return Err(Error::Cancelled);
    }
    decode_sparse_impl_streaming_preprobed(
        bins,
        path,
        metadata,
        fallback_budget,
        conc,
        cancel,
        hwaccel,
        &mut |frame, _| on_frame(frame),
    )
}

#[allow(clippy::too_many_arguments)]
fn decode_sparse_impl_streaming_preprobed<F>(
    bins: &FfmpegBinaries,
    path: &Path,
    metadata: &VideoMetadata,
    fallback_budget: usize,
    conc: &crate::fallback::DecodeConcurrency,
    cancel: Cancel<'_>,
    hwaccel: bool,
    on_frame: &mut F,
) -> Result<()>
where
    F: FnMut(&GrayscaleFrame, &VideoMetadata) -> Result<()>,
{
    let duration_ms = required_duration_ms(metadata)?;

    // 균일 시간 표본(기본)에서는 원본(키프레임) 디코더를 쓰지 않고 FFmpeg 파일당 1개 프로세스로 균일 표본을 만든다.
    fallback::decode_sparse_strided_with_streaming(
        bins,
        path,
        duration_ms,
        metadata.resolution.width,
        metadata.resolution.height,
        fallback_budget,
        &metadata.codec,
        metadata.fps_x1000,
        metadata.has_b_frames,
        metadata.decode_surface(),
        conc,
        cancel,
        hwaccel,
        &mut |frame: &GrayscaleFrame| on_frame(frame, metadata),
    )
    .map_err(fallback::mark_fallback_attempted)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use dupesift_core::types::{Codec, Resolution};

    use super::*;
    use crate::probe::ContainerKind;

    fn weak_native() -> VideoMetadata {
        VideoMetadata {
            container: ContainerKind::Mkv,
            codec: Codec::H264,
            resolution: Resolution::new(640, 360),
            duration: None,
            fps_x1000: None,
            has_b_frames: None,
            bitrate_bps: None,
            encoder_tags: None,
            display_rotation_degrees: None,
            hevc_10bit_420: false,
        }
    }

    /// A timed-out or cancelled ffprobe used to be replaced by the weak native metadata, which
    /// sent the file through the fallback and retry chain that runs ffprobe again.
    #[test]
    fn surface_selection_requires_positive_format_evidence_and_no_rotation() {
        use crate::fallback::DecodeSurface;
        let mut meta = weak_native();
        meta.codec = dupesift_core::types::Codec::H265;
        assert_eq!(meta.decode_surface(), DecodeSurface::Nv12);
        meta.hevc_10bit_420 = true;
        assert_eq!(
            meta.decode_surface(),
            if cfg!(windows) {
                DecodeSurface::P010
            } else {
                DecodeSurface::Nv12
            }
        );
        meta.display_rotation_degrees = Some(90);
        assert_eq!(meta.decode_surface(), DecodeSurface::Automatic);
        meta.display_rotation_degrees = None;
        meta.codec = dupesift_core::types::Codec::H264;
        assert_eq!(meta.decode_surface(), DecodeSurface::Nv12);
    }

    #[test]
    fn final_ffprobe_errors_are_not_replaced_by_weak_native_metadata() {
        let timeout = Error::Decode(format!("ffprobe {} 60s", fallback::TIMEOUT_TOKEN));
        let merged = merge_fallback_probe(Some(weak_native()), Err(timeout));
        assert!(
            matches!(&merged, Err(Error::Decode(m)) if m.contains(fallback::TIMEOUT_TOKEN)),
            "{merged:?}"
        );
        assert!(matches!(
            merge_fallback_probe(Some(weak_native()), Err(Error::Cancelled)),
            Err(Error::Cancelled)
        ));
        // Other ffprobe failures still keep the native result.
        assert_eq!(
            merge_fallback_probe(Some(weak_native()), Err(Error::Decode("bad data".into())))
                .unwrap(),
            weak_native()
        );
    }

    /// Frame buffers are sized from the probe, so a header claiming 100000x100000 must not pass.
    #[test]
    fn header_sizes_past_the_cap_are_not_trusted() {
        let mut huge = weak_native();
        assert!(within_dimension_cap(&huge));
        huge.resolution = Resolution::new(100_000, 360);
        assert!(!within_dimension_cap(&huge));
        huge.resolution = Resolution::new(640, fallback::MAX_PROBE_DIMENSION + 1);
        assert!(!within_dimension_cap(&huge));
    }
}
