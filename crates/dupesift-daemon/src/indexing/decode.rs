use std::sync::Arc;

use super::split_decode::{LearnedBranchOutcome, decode_split_noref_streaming};
use super::{
    Cancel, CapturedThumbFrame, DecodeConcurrency, Error, FfmpegBinaries, FingerprintArtifacts,
    GrayFrame, LearnedIndexOutcome, Mutex, PARTIAL_MAX_DURATION_MS, PartialBuilder, PoisonError,
    Result, Tier1Builder, Tier2Builder, Tier2Fingerprint, VideoDuration, VideoMetadata,
    base_retry_reason, decode_sparse_strided_with_streaming,
    probe_and_decode_sparse_budgets_streaming_planned_with_hwaccel, probe_fallback_cancellable,
    redact_fs_path, update_captured_thumb,
};
use crate::precise::infer_pool::{LearnedInferencePool, LearnedPrep};
use crate::throttle::ThrottleControl;

fn skip_missing_audio(
    bins: &FfmpegBinaries,
    video_only: bool,
    audio_parent: Option<&std::path::Path>,
    duration_ms: u64,
    pool: &LearnedInferencePool,
    throttle: Option<&Arc<ThrottleControl>>,
) -> bool {
    video_only
        && audio_parent.is_some()
        && crate::precise::audio::mergeable(duration_ms)
        && std::env::var_os("DUPESIFT_TRIAL_KEEP_AUDIO_RETRY").is_none()
        && pool.audio_available(bins, throttle.map(Arc::as_ref))
}

fn learned_result(outcome: LearnedBranchOutcome) -> LearnedIndexOutcome {
    match outcome {
        LearnedBranchOutcome::Done {
            model_id,
            sample_count,
            dims,
            scale,
            blob,
            reused,
            phashes,
        } => LearnedIndexOutcome::Done {
            model_id,
            sample_count,
            dims,
            scale,
            blob,
            reused,
            phashes,
        },
        LearnedBranchOutcome::ModelUnavailable | LearnedBranchOutcome::Stalled => {
            LearnedIndexOutcome::Retry
        }
        LearnedBranchOutcome::FileFailed { model_id, error } => {
            LearnedIndexOutcome::Failed { model_id, error }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn try_precise_backfill(
    bins: &FfmpegBinaries,
    path: &std::path::Path,
    file: &super::FileRecord,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
    pool: &Arc<LearnedInferencePool>,
    throttle: Option<&Arc<ThrottleControl>>,
    audio_parent: Option<&std::path::Path>,
) -> Result<Option<(LearnedIndexOutcome, Option<Vec<u8>>)>> {
    let LearnedPrep::Ready(manifest) = pool.prepare(throttle.map(Arc::as_ref)) else {
        return Ok(None);
    };
    let (meta, video_only) =
        dupesift_parser::decode::probe_for_decode_with_audio_hint(bins, path, cancel)?;
    if file.duration != meta.duration
        || file.resolution != Some(meta.resolution)
        || file.codec.as_ref() != Some(&meta.codec)
        || meta.resolution.is_empty()
    {
        return Ok(None);
    }
    let duration_ms = meta.duration.unwrap_or(VideoDuration::ZERO).as_millis();
    let skip_audio =
        skip_missing_audio(bins, video_only, audio_parent, duration_ms, pool, throttle);
    let session = conc.new_session();
    let Some(_permit) = conc.acquire_fair_cancellable(&session, cancel) else {
        return Err(Error::Cancelled);
    };
    let result = decode_split_noref_streaming(
        bins,
        path,
        duration_ms,
        meta.resolution.width,
        meta.resolution.height,
        None,
        cancel,
        crate::thumbnails::hwaccel_enabled(),
        meta.display_rotation_degrees.is_some(),
        &manifest,
        pool,
        throttle,
        audio_parent.filter(|_| !skip_audio),
        &mut |_| {
            Err(Error::Decode(
                "unexpected gray frame during backfill".into(),
            ))
        },
    );
    match result {
        Ok(out)
            if matches!(
                out.learned,
                LearnedBranchOutcome::Done {
                    sample_count: 0,
                    ..
                }
            ) =>
        {
            Ok(None)
        }
        Ok(out) => Ok(Some((
            learned_result(out.learned),
            if skip_audio {
                Some(crate::precise::audio::unavailable())
            } else {
                out.audio_fingerprint
            },
        ))),
        Err(Error::Cancelled) => Err(Error::Cancelled),
        Err(err)
            if err
                .to_string()
                .contains(dupesift_parser::fallback::TIMEOUT_TOKEN) =>
        {
            Err(err)
        }
        Err(_) => {
            tracing::warn!("RGB-only extraction failed; retrying the standard split path");
            Ok(None)
        }
    }
}

pub(super) fn probe_decode_fingerprint_streaming(
    bins: &FfmpegBinaries,
    path: &std::path::Path,
    fallback_budget: usize,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
) -> Result<(VideoMetadata, usize, FingerprintArtifacts)> {
    probe_decode_fingerprint_streaming_full(bins, path, fallback_budget, conc, cancel, false)
        .map(|(metadata, frame_count, artifacts, _thumb)| (metadata, frame_count, artifacts))
}
#[allow(clippy::too_many_arguments)]
pub(super) fn probe_decode_fingerprint_streaming_full(
    bins: &FfmpegBinaries,
    path: &std::path::Path,
    fallback_budget: usize,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
    share_partial: bool,
) -> Result<(
    VideoMetadata,
    usize,
    FingerprintArtifacts,
    Option<CapturedThumbFrame>,
)> {
    match probe_decode_fingerprint_streaming_once(
        bins,
        path,
        fallback_budget,
        conc,
        cancel,
        share_partial,
    ) {
        Ok(ok) => Ok(ok),
        Err(err) => retry_native_decode_on_content_failure("base", &err, path, || {
            retry_via_pure_ffmpeg_fallback(bins, path, fallback_budget, conc, cancel)
        })
        .unwrap_or(Err(err)),
    }
}

/// Combined decode result when learned analysis is enabled inside the indexer.
pub(super) struct LearnedDecodeOutput {
    pub(super) metadata: VideoMetadata,
    pub(super) frame_count: usize,
    pub(super) artifacts: FingerprintArtifacts,
    pub(super) captured_thumb: Option<CapturedThumbFrame>,
    pub(super) learned: Option<LearnedIndexOutcome>,
    pub(super) audio_fingerprint: Option<Vec<u8>>,
}

/// Single-FFmpeg `split-noref` decode + concurrent bounded-queue learned inference.
///
/// If the learned model/runtime is unavailable, falls back seamlessly to the standard pHash decode
/// so pHash indexing continues while the learned phase reports `Unavailable`. If probing or
/// `split-noref` fails before delivering any gray frame (excluding cancel/timeout), falls back to
/// standard pHash decode (including its pure-FFmpeg retry) and records a per-file learned failure
/// without losing pHash.
#[allow(clippy::too_many_arguments)]
pub(super) fn probe_decode_fingerprint_with_learned(
    bins: &FfmpegBinaries,
    path: &std::path::Path,
    fallback_budget: usize,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
    share_partial: bool,
    learned_pool: &Arc<LearnedInferencePool>,
    throttle: Option<&Arc<ThrottleControl>>,
    audio_temp_parent: Option<&std::path::Path>,
) -> Result<LearnedDecodeOutput> {
    probe_decode_fingerprint_with_learned_with(
        bins,
        path,
        fallback_budget,
        conc,
        cancel,
        share_partial,
        learned_pool,
        throttle,
        audio_temp_parent,
        dupesift_parser::decode::probe_for_decode_with_audio_hint,
        probe_decode_fingerprint_streaming_full,
    )
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::type_complexity
)]
fn probe_decode_fingerprint_with_learned_with<P, S>(
    bins: &FfmpegBinaries,
    path: &std::path::Path,
    fallback_budget: usize,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
    share_partial: bool,
    learned_pool: &Arc<LearnedInferencePool>,
    throttle: Option<&Arc<ThrottleControl>>,
    audio_temp_parent: Option<&std::path::Path>,
    probe_fn: P,
    std_fallback: S,
) -> Result<LearnedDecodeOutput>
where
    P: FnOnce(&FfmpegBinaries, &std::path::Path, Cancel<'_>) -> Result<(VideoMetadata, bool)>,
    S: FnOnce(
        &FfmpegBinaries,
        &std::path::Path,
        usize,
        &DecodeConcurrency,
        Cancel<'_>,
        bool,
    ) -> Result<(
        VideoMetadata,
        usize,
        FingerprintArtifacts,
        Option<CapturedThumbFrame>,
    )>,
{
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let manifest = match learned_pool.prepare(throttle.map(Arc::as_ref)) {
        LearnedPrep::Ready(manifest) => *manifest,
        LearnedPrep::Unavailable => {
            let (metadata, frame_count, artifacts, captured_thumb) =
                std_fallback(bins, path, fallback_budget, conc, cancel, share_partial)?;
            return Ok(LearnedDecodeOutput {
                metadata,
                frame_count,
                artifacts,
                captured_thumb,
                learned: Some(LearnedIndexOutcome::Retry),
                audio_fingerprint: None,
            });
        }
    };

    let path_buf = path.to_path_buf();
    let split_attempt = catch_unwind(AssertUnwindSafe(
        || -> Result<(Option<LearnedDecodeOutput>, Option<String>)> {
            let profiling = tracing::enabled!(target: "dupesift_profile", tracing::Level::INFO);
            let profile_started = profiling.then(std::time::Instant::now);
            let mut profile_phases = [std::time::Duration::ZERO; 6];
            let mut profile_pixels = 0_u64;
            if cancel.fired() {
                return Err(Error::Cancelled);
            }
            let probe_started = profiling.then(std::time::Instant::now);
            let (metadata, video_only) = match probe_fn(bins, &path_buf, cancel) {
                Ok(metadata) => metadata,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error)
                    if error
                        .to_string()
                        .contains(dupesift_parser::fallback::TIMEOUT_TOKEN) =>
                {
                    return Err(error);
                }
                Err(error) => {
                    tracing::warn!(
                        path = %redact_fs_path(&path_buf),
                        %error,
                        "split-noref probe failed; falling back to standard pHash decode"
                    );
                    return Ok((None, Some(error.to_string())));
                }
            };
            if let Some(started) = probe_started {
                profile_phases[4] = started.elapsed();
            }
            let Some(duration_ms) = metadata
                .duration
                .map(VideoDuration::as_millis)
                .filter(|ms| *ms > 0)
            else {
                let message = format!(
                    "decode: probe reported no usable duration for {}",
                    redact_fs_path(&path_buf)
                );
                tracing::warn!(
                    path = %redact_fs_path(&path_buf),
                    "{message}; falling back to standard pHash decode"
                );
                return Ok((None, Some(message)));
            };
            let width = metadata.resolution.width;
            let height = metadata.resolution.height;
            if width == 0 || height == 0 {
                let message = "split-noref decode: source has a zero dimension".to_owned();
                tracing::warn!(
                    path = %redact_fs_path(&path_buf),
                    "{message}; falling back to standard pHash decode"
                );
                return Ok((None, Some(message)));
            }

            let mut tier1 = Tier1Builder::new();
            let mut tier2 = Tier2Builder::new();
            let mut partial = (share_partial
                && duration_ms <= PARTIAL_MAX_DURATION_MS
                && shares_partial_frames(&metadata, fallback_budget))
            .then(PartialBuilder::default);
            let mut sum_laplacian = 0.0_f64;
            let mut sum_dct = 0.0_f64;
            let mut frame_count = 0usize;
            let mut captured_thumb: Option<CapturedThumbFrame> = None;
            let mut captured_thumb_done = false;

            let skip_audio = skip_missing_audio(
                bins,
                video_only,
                audio_temp_parent,
                duration_ms,
                learned_pool,
                throttle,
            );
            let split_res = {
                let permit_started = profiling.then(std::time::Instant::now);
                let session = conc.new_session();
                let Some(_permit) = conc.acquire_fair_cancellable(&session, cancel) else {
                    return Err(Error::Cancelled);
                };
                if let Some(started) = permit_started {
                    profile_phases[5] = started.elapsed();
                }
                decode_split_noref_streaming(
                    bins,
                    &path_buf,
                    duration_ms,
                    width,
                    height,
                    fallback_budget,
                    cancel,
                    crate::thumbnails::hwaccel_enabled(),
                    metadata.display_rotation_degrees.is_some(),
                    &manifest,
                    learned_pool,
                    throttle,
                    if skip_audio { None } else { audio_temp_parent },
                    &mut |f: &dupesift_parser::sparse::GrayscaleFrame| {
                        if cancel.fired() {
                            return Err(Error::Cancelled);
                        }
                        let gray = GrayFrame {
                            width: f.width,
                            height: f.height,
                            pixels: &f.pixels,
                        };
                        let phase_started = profiling.then(std::time::Instant::now);
                        let region = partial.as_mut().map(|builder| builder.region(&gray));
                        if let Some(started) = phase_started {
                            profile_phases[2] += started.elapsed();
                        }
                        let phase_started = profiling.then(std::time::Instant::now);
                        let pushed = tier1.push_frame(&gray, region);
                        if let Some((hashes, _)) = &pushed {
                            tier2.push_phash_with_views(
                                f.timestamp_ms,
                                hashes.phash,
                                hashes.crops,
                                hashes.mirrors,
                            );
                            sum_dct += hashes.dct_energy;
                        }
                        if let Some(started) = phase_started {
                            profile_phases[0] += started.elapsed();
                        }
                        let phase_started = profiling.then(std::time::Instant::now);
                        sum_laplacian += dupesift_fingerprint::laplacian_variance(&gray);
                        if let Some(started) = phase_started {
                            profile_phases[1] += started.elapsed();
                        }
                        frame_count += 1;
                        let phase_started = profiling.then(std::time::Instant::now);
                        if let (Some(builder), Some(region), Some((hashes, Some(phash)))) =
                            (&mut partial, region, &pushed)
                        {
                            builder.push_hashes(f.timestamp_ms, &gray, region, *phash, hashes);
                        }
                        if let Some(started) = phase_started {
                            profile_phases[2] += started.elapsed();
                        }
                        let phase_started = profiling.then(std::time::Instant::now);
                        update_captured_thumb(&mut captured_thumb, &mut captured_thumb_done, f);
                        if let Some(started) = phase_started {
                            profile_phases[3] += started.elapsed();
                            profile_pixels = profile_pixels
                                .saturating_add(u64::from(f.width) * u64::from(f.height));
                        }
                        Ok(())
                    },
                )
            };

            match split_res {
                Ok(split_out) if split_out.gray_frames > 0 => {
                    let finish_started = profiling.then(std::time::Instant::now);
                    let mut artifacts = finish_streaming_artifacts(
                        &metadata,
                        tier1,
                        tier2,
                        sum_laplacian,
                        sum_dct,
                        frame_count,
                    )?;
                    if duration_ms <= PARTIAL_MAX_DURATION_MS
                        && shares_partial_frames(&metadata, fallback_budget)
                        && let Some(builder) = partial
                    {
                        artifacts.partial_blob = builder.finish()?;
                    }
                    if let Some(started) = profile_started {
                        let finish_ms =
                            finish_started.map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0);
                        tracing::info!(
                            target: "dupesift_profile",
                            frames = frame_count,
                            pixels = profile_pixels,
                            total_ms = started.elapsed().as_secs_f64() * 1000.0,
                            probe_ms = profile_phases[4].as_secs_f64() * 1000.0,
                            permit_wait_ms = profile_phases[5].as_secs_f64() * 1000.0,
                            base_fingerprint_ms = profile_phases[0].as_secs_f64() * 1000.0,
                            quality_ms = profile_phases[1].as_secs_f64() * 1000.0,
                            partial_fingerprint_ms = profile_phases[2].as_secs_f64() * 1000.0,
                            thumbnail_ms = profile_phases[3].as_secs_f64() * 1000.0,
                            finish_ms,
                            "split-noref fingerprint pipeline profile"
                        );
                    }
                    let learned = Some(learned_result(split_out.learned));
                    Ok((
                        Some(LearnedDecodeOutput {
                            metadata,
                            frame_count,
                            artifacts,
                            captured_thumb,
                            learned,
                            audio_fingerprint: if skip_audio {
                                Some(crate::precise::audio::unavailable())
                            } else {
                                split_out.audio_fingerprint
                            },
                        }),
                        None,
                    ))
                }
                Ok(_) => Ok((None, Some("split-noref emitted no gray frames".to_owned()))),
                Err(Error::Cancelled) => Err(Error::Cancelled),
                Err(error)
                    if frame_count > 0
                        || error
                            .to_string()
                            .contains(dupesift_parser::fallback::TIMEOUT_TOKEN) =>
                {
                    Err(error)
                }
                Err(error) => {
                    tracing::warn!(
                        path = %redact_fs_path(&path_buf),
                        %error,
                        "split-noref decode failed before first frame; falling back to standard pHash decode"
                    );
                    Ok((None, Some(error.to_string())))
                }
            }
        },
    ));

    match split_attempt {
        Ok(Ok((Some(out), _))) => Ok(out),
        Ok(Ok((None, split_err))) => {
            dupesift_parser::fallback::record_decode_fallback(
                dupesift_parser::fallback::DecodeFallback::SplitToStandard,
            );
            let (metadata, frame_count, artifacts, captured_thumb) =
                std_fallback(bins, path, fallback_budget, conc, cancel, share_partial)?;
            let learned = split_err.map(|error| LearnedIndexOutcome::Failed {
                model_id: manifest.model_id,
                error,
            });
            Ok(LearnedDecodeOutput {
                metadata,
                frame_count,
                artifacts,
                captured_thumb,
                learned,
                audio_fingerprint: None,
            })
        }
        Ok(Err(err)) => Err(err),
        Err(payload) => {
            let message = panic_message(payload.as_ref());
            tracing::error!(
                path = %redact_fs_path(path),
                panic = %message,
                "split-noref decode panicked; isolating to this file and continuing",
            );
            Err(Error::Decode(format!(
                "split-noref decode panicked for {}: {message}",
                redact_fs_path(path)
            )))
        }
    }
}

/// 기본 지문 디코드의 프레임으로 부분 클립 지문도 만들 수 있는지. 원본(키프레임) 경로는 같은 표본이고,
/// 균일 시간 표본은 예산 때문에 격자가 넓어지지 않았을 때 부분 클립과 같은 표본이다. 그 밖에는 부분 클립
/// 작업이 따로 디코드한다.
pub(super) fn shares_partial_frames(metadata: &VideoMetadata, fallback_budget: usize) -> bool {
    metadata.duration.is_some_and(|d| {
        usize::try_from(
            d.as_millis()
                .div_ceil(dupesift_core::UNIFORM_SAMPLE_GRID_MS),
        )
        .is_ok_and(|points| points <= fallback_budget)
    })
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(super) fn probe_decode_fingerprint_streaming_once(
    bins: &FfmpegBinaries,
    path: &std::path::Path,
    fallback_budget: usize,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
    share_partial: bool,
) -> Result<(
    VideoMetadata,
    usize,
    FingerprintArtifacts,
    Option<CapturedThumbFrame>,
)> {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let path_buf = path.to_path_buf();

    let result = catch_unwind(AssertUnwindSafe(|| {
        // RUST_LOG=dupesift_profile=info일 때만 프레임 소비자의 실제 비용을 나눈다.
        let profiling = tracing::enabled!(target: "dupesift_profile", tracing::Level::INFO);
        let profile_started = std::time::Instant::now();
        let mut profile_phases = [std::time::Duration::ZERO; 4];
        let mut profile_pixels = 0_u64;
        let mut tier1 = Tier1Builder::new();
        let mut tier2 = Tier2Builder::new();
        let mut partial = None;
        let mut partial_plan_checked = false;
        let mut sum_laplacian = 0.0_f64;
        let mut sum_dct = 0.0_f64;
        let mut frame_count = 0usize;
        let mut captured_thumb: Option<CapturedThumbFrame> = None;
        let mut captured_thumb_done = false;
        let metadata = probe_and_decode_sparse_budgets_streaming_planned_with_hwaccel(
            bins,
            &path_buf,
            fallback_budget,
            conc,
            cancel,
            crate::thumbnails::hwaccel_enabled(),
            |f: &dupesift_parser::sparse::GrayscaleFrame, metadata: &VideoMetadata| {
                if !partial_plan_checked {
                    partial_plan_checked = true;
                    if share_partial
                        && metadata.duration.is_some_and(|duration| {
                            duration.as_millis() > 0
                                && duration.as_millis() <= PARTIAL_MAX_DURATION_MS
                        })
                        && shares_partial_frames(metadata, fallback_budget)
                    {
                        partial = Some(PartialBuilder::default());
                    }
                }
                if cancel.fired() {
                    return Err(dupesift_core::Error::Cancelled);
                }
                let gray = GrayFrame {
                    width: f.width,
                    height: f.height,
                    pixels: &f.pixels,
                };
                // The partial region's full grid comes from the base pass, so the base phase
                // includes it; the partial phase is the border check and its scene views.
                let phase_started = profiling.then(std::time::Instant::now);
                let region = partial.as_mut().map(|builder| builder.region(&gray));
                if let Some(started) = phase_started {
                    profile_phases[2] += started.elapsed();
                }
                let phase_started = profiling.then(std::time::Instant::now);
                let pushed = tier1.push_frame(&gray, region);
                if let Some((hashes, _)) = &pushed {
                    tier2.push_phash_with_views(
                        f.timestamp_ms,
                        hashes.phash,
                        hashes.crops,
                        hashes.mirrors,
                    );
                    sum_dct += hashes.dct_energy;
                }
                if let Some(started) = phase_started {
                    profile_phases[0] += started.elapsed();
                }
                let phase_started = profiling.then(std::time::Instant::now);
                sum_laplacian += dupesift_fingerprint::laplacian_variance(&gray);
                if let Some(started) = phase_started {
                    profile_phases[1] += started.elapsed();
                }
                frame_count += 1;
                let phase_started = profiling.then(std::time::Instant::now);
                if let (Some(builder), Some(region), Some((hashes, Some(phash)))) =
                    (&mut partial, region, &pushed)
                {
                    builder.push_hashes(f.timestamp_ms, &gray, region, *phash, hashes);
                }
                if let Some(started) = phase_started {
                    profile_phases[2] += started.elapsed();
                }
                let phase_started = profiling.then(std::time::Instant::now);
                update_captured_thumb(&mut captured_thumb, &mut captured_thumb_done, f);
                if let Some(started) = phase_started {
                    profile_phases[3] += started.elapsed();
                    profile_pixels =
                        profile_pixels.saturating_add(u64::from(f.width) * u64::from(f.height));
                }
                Ok(())
            },
        )?;

        let mut artifacts = finish_streaming_artifacts(
            &metadata,
            tier1,
            tier2,
            sum_laplacian,
            sum_dct,
            frame_count,
        )?;
        if metadata.duration.is_some_and(|duration| {
            duration.as_millis() > 0 && duration.as_millis() <= PARTIAL_MAX_DURATION_MS
        }) && shares_partial_frames(&metadata, fallback_budget)
            && let Some(builder) = partial
        {
            artifacts.partial_blob = builder.finish()?;
        }
        if profiling {
            tracing::info!(target: "dupesift_profile",
                frames = frame_count,
                pixels = profile_pixels,
                total_ms = profile_started.elapsed().as_secs_f64() * 1000.0,
                base_fingerprint_ms = profile_phases[0].as_secs_f64() * 1000.0,
                quality_ms = profile_phases[1].as_secs_f64() * 1000.0,
                partial_fingerprint_ms = profile_phases[2].as_secs_f64() * 1000.0,
                thumbnail_ms = profile_phases[3].as_secs_f64() * 1000.0,
                "base fingerprint pipeline profile");
        }
        Ok::<_, dupesift_core::Error>((metadata, frame_count, artifacts, captured_thumb))
    }));

    match result {
        Ok(inner) => inner,
        Err(payload) => {
            let message = panic_message(payload.as_ref());
            tracing::error!(
                path = %redact_fs_path(path),
                panic = %message,
                "FFmpeg decode panicked; isolating to this file and continuing",
            );
            Err(Error::Decode(format!(
                "FFmpeg decode panicked for {}: {message}",
                redact_fs_path(path)
            )))
        }
    }
}

/// Runs `retry` (the pure-FFmpeg redecode) once when a native decode failed on content.
/// `stage` names the decode (`"base"` or `"partial"`) in the log line. Cancellation and
/// non-retryable errors return `None` so the caller surfaces the original error.
pub(super) fn retry_native_decode_on_content_failure<T>(
    stage: &'static str,
    err: &dupesift_core::Error,
    path: &std::path::Path,
    retry: impl FnOnce() -> Result<T>,
) -> Option<Result<T>> {
    if matches!(err, dupesift_core::Error::Cancelled) {
        return None;
    }
    let reason = base_retry_reason(err)?;
    tracing::info!(
        path = %redact_fs_path(path),
        reason,
        error = %err,
        "{stage} native decode failed; retrying with ffmpeg",
    );
    dupesift_parser::fallback::record_decode_fallback(
        dupesift_parser::fallback::DecodeFallback::NativeToFfmpeg,
    );
    Some(retry())
}

pub(super) fn retry_via_pure_ffmpeg_fallback(
    bins: &FfmpegBinaries,
    path: &std::path::Path,
    fallback_budget: usize,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
) -> Result<(
    VideoMetadata,
    usize,
    FingerprintArtifacts,
    Option<CapturedThumbFrame>,
)> {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let path_buf = path.to_path_buf();

    let result = catch_unwind(AssertUnwindSafe(|| {
        let metadata = probe_fallback_cancellable(bins, &path_buf, cancel)?;
        let duration_ms = metadata
            .duration
            .map(dupesift_core::VideoDuration::as_millis)
            .filter(|ms| *ms > 0)
            .ok_or_else(|| {
                dupesift_core::Error::Unsupported(format!(
                    "base-index retry: ffmpeg probe reported no usable duration for {}",
                    redact_fs_path(&path_buf)
                ))
            })?;

        let mut tier1 = Tier1Builder::new();
        let mut tier2 = Tier2Builder::new();
        let mut sum_laplacian = 0.0_f64;
        let mut sum_dct = 0.0_f64;
        let mut frame_count = 0usize;
        let mut captured_thumb: Option<CapturedThumbFrame> = None;
        let mut captured_thumb_done = false;

        decode_sparse_strided_with_streaming(
            bins,
            &path_buf,
            duration_ms,
            metadata.resolution.width,
            metadata.resolution.height,
            fallback_budget,
            &metadata.codec,
            metadata.fps_x1000,
            metadata.has_b_frames,
            metadata.display_rotation_degrees,
            conc,
            cancel,
            crate::thumbnails::hwaccel_enabled(),
            |f: &dupesift_parser::sparse::GrayscaleFrame| {
                if cancel.fired() {
                    return Err(dupesift_core::Error::Cancelled);
                }
                let gray = GrayFrame {
                    width: f.width,
                    height: f.height,
                    pixels: &f.pixels,
                };
                if let Some((hashes, _)) = tier1.push_frame(&gray, None) {
                    tier2.push_phash_with_views(
                        f.timestamp_ms,
                        hashes.phash,
                        hashes.crops,
                        hashes.mirrors,
                    );
                    sum_dct += hashes.dct_energy;
                }
                sum_laplacian += dupesift_fingerprint::laplacian_variance(&gray);
                frame_count += 1;
                update_captured_thumb(&mut captured_thumb, &mut captured_thumb_done, f);
                Ok(())
            },
        )?;

        let artifacts = finish_streaming_artifacts(
            &metadata,
            tier1,
            tier2,
            sum_laplacian,
            sum_dct,
            frame_count,
        )?;
        Ok::<_, dupesift_core::Error>((metadata, frame_count, artifacts, captured_thumb))
    }));

    match result {
        Ok(inner) => inner,
        Err(payload) => {
            let message = panic_message(payload.as_ref());
            tracing::error!(
                path = %redact_fs_path(path),
                panic = %message,
                "base-index retry: pure-ffmpeg decode panicked; isolating to this file",
            );
            Err(Error::Decode(format!(
                "base-index retry panicked for {}: {message}",
                redact_fs_path(path)
            )))
        }
    }
}

#[allow(clippy::cast_precision_loss, clippy::cast_lossless)]
pub(super) fn finish_streaming_artifacts(
    metadata: &VideoMetadata,
    tier1: Tier1Builder,
    tier2: Tier2Builder,
    sum_laplacian: f64,
    sum_dct: f64,
    frame_count: usize,
) -> Result<FingerprintArtifacts> {
    let global_crops = tier1.crop_phashes();
    let global_mirrors = tier1.mirror_phashes();
    let (phash, edge_hash, center_crop_phash) = tier1.finish_with_secondary();
    let duration_ms = metadata.duration.unwrap_or(VideoDuration::ZERO).as_millis();
    let tier1_fp = dupesift_fingerprint::tier1::Tier1Fingerprint {
        duration_ms,
        codec: metadata.codec.clone(),
        gop: dupesift_fingerprint::tier1::GopSignature::from_durations(&[]),
        global_phash: phash,
    };
    let (tier2_fp, tier2_crops, tier2_mirrors) = tier2.finish_with_views();

    let (laplacian_variance, dct_energy) = if frame_count > 0 {
        (
            Some(sum_laplacian / frame_count as f64),
            Some(sum_dct / frame_count as f64),
        )
    } else {
        (None, None)
    };

    let bpp = if let (Some(bitrate), Some(fps_x1000), w, h) = (
        metadata.bitrate_bps,
        metadata.fps_x1000,
        metadata.resolution.width,
        metadata.resolution.height,
    ) {
        if w > 0 && h > 0 && fps_x1000 > 0 && bitrate > 0 {
            let fps = fps_x1000 as f64 / 1000.0;
            Some(bitrate as f64 / (w as f64 * h as f64 * fps))
        } else {
            None
        }
    } else {
        None
    };

    let tier2_blob = encode_tier2_observed(&tier2_fp, &tier2_crops, &tier2_mirrors)?;
    Ok(FingerprintArtifacts {
        partial_blob: None,
        tier1_blob: dupesift_fingerprint::format::encode_tier1_with_views(
            &tier1_fp,
            global_crops,
            global_mirrors,
        )?,
        tier2_blob,
        edge_hash,
        center_crop_phash,
        laplacian_variance,
        dct_energy,
        bpp,
    })
}

pub(super) fn encode_tier2_observed(
    tier2: &Tier2Fingerprint,
    crops: &[dupesift_fingerprint::CropHashes],
    mirrors: &[dupesift_fingerprint::MirrorHashes],
) -> Result<Vec<u8>> {
    let original_scenes = tier2.len();
    let (tier2_blob, stored_scenes) =
        dupesift_fingerprint::format::encode_tier2_with_views(tier2, crops, mirrors)?;
    tracing::debug!(
        stage = "tier2_budget",
        original_scenes,
        stored_scenes,
        bytes = tier2_blob.len(),
        compacted = stored_scenes < original_scenes,
        "Tier-2 fingerprint budget result",
    );
    record_tier2_budget_sample(tier2_blob.len(), stored_scenes);
    Ok(tier2_blob)
}

pub(super) fn record_tier2_budget_sample(bytes: usize, scenes: usize) {
    const WINDOW: usize = 100;
    static SAMPLES: std::sync::LazyLock<Mutex<Vec<(usize, usize)>>> =
        std::sync::LazyLock::new(|| Mutex::new(Vec::with_capacity(WINDOW)));
    let mut samples = SAMPLES.lock().unwrap_or_else(PoisonError::into_inner);
    samples.push((bytes, scenes));
    if samples.len() < WINDOW {
        return;
    }
    let mut byte_values: Vec<usize> = samples.iter().map(|sample| sample.0).collect();
    let mut scene_values: Vec<usize> = samples.iter().map(|sample| sample.1).collect();
    byte_values.sort_unstable();
    scene_values.sort_unstable();
    let percentile =
        |values: &[usize], numerator: usize| values[(values.len() - 1) * numerator / 100];
    tracing::info!(
        stage = "tier2_budget_window",
        samples = WINDOW,
        bytes_p50 = percentile(&byte_values, 50),
        bytes_p95 = percentile(&byte_values, 95),
        bytes_p99 = percentile(&byte_values, 99),
        bytes_max = byte_values[WINDOW - 1],
        scenes_p50 = percentile(&scene_values, 50),
        scenes_p95 = percentile(&scene_values, 95),
        scenes_p99 = percentile(&scene_values, 99),
        scenes_max = scene_values[WINDOW - 1],
        "Tier-2 rolling metadata distribution",
    );
    samples.clear();
}

#[cfg(test)]
pub(super) fn isolate_decode_panic(
    path: &std::path::Path,
    decode: impl FnOnce() -> Result<dupesift_parser::DecodedVideo>,
) -> Result<dupesift_parser::DecodedVideo> {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    match catch_unwind(AssertUnwindSafe(decode)) {
        Ok(result) => result,
        Err(payload) => {
            let message = panic_message(payload.as_ref());
            tracing::error!(
                path = %redact_fs_path(path),
                panic = %message,
                "FFmpeg decode panicked; isolating to this file and continuing",
            );
            Err(Error::Decode(format!(
                "FFmpeg decode panicked for {}: {message}",
                redact_fs_path(path)
            )))
        }
    }
}

pub(super) fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic payload".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::precise::infer_pool::FrameQueueLimits;
    use crate::precise::model::ModelManifest;
    use dupesift_core::types::{Codec, Resolution};
    use dupesift_parser::ContainerKind;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn dummy_metadata(duration_ms: Option<u64>, width: u32, height: u32) -> VideoMetadata {
        VideoMetadata {
            container: ContainerKind::Mp4,
            codec: Codec::H264,
            duration: duration_ms.map(VideoDuration::from_millis),
            resolution: Resolution { width, height },
            fps_x1000: Some(25_000),
            bitrate_bps: Some(500_000),
            has_b_frames: Some(false),
            encoder_tags: None,
            display_rotation_degrees: None,
        }
    }

    fn dummy_artifacts() -> FingerprintArtifacts {
        FingerprintArtifacts {
            partial_blob: None,
            tier1_blob: vec![1, 2, 3],
            tier2_blob: vec![4, 5, 6],
            edge_hash: 0,
            center_crop_phash: 0,
            laplacian_variance: Some(1.0),
            dct_energy: Some(1.0),
            bpp: Some(0.1),
        }
    }

    fn dummy_bins() -> FfmpegBinaries {
        FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into())
    }

    fn ready_pool() -> Arc<LearnedInferencePool> {
        Arc::new(LearnedInferencePool::with_test_backend(
            ModelManifest::default_contract(),
            FrameQueueLimits::default(),
            Arc::new(|_, _| Ok(Vec::new())),
        ))
    }

    #[test]
    fn probe_error_no_duration_and_zero_dimension_fall_back_to_standard_phash_with_failed_learned()
    {
        let bins = dummy_bins();
        let conc = DecodeConcurrency::serial();
        let pool = ready_pool();
        let path = Path::new("/synthetic/quirky.mp4");

        let cases: Vec<(&str, Result<VideoMetadata>)> = vec![
            (
                "probe_parse_error",
                Err(Error::Parse("truncated native box".into())),
            ),
            ("no_duration", Ok(dummy_metadata(None, 320, 180))),
            ("zero_duration", Ok(dummy_metadata(Some(0), 320, 180))),
            ("zero_dimension", Ok(dummy_metadata(Some(5_000), 0, 180))),
        ];

        for (label, probe_result) in cases {
            let std_called = AtomicBool::new(false);
            let out = probe_decode_fingerprint_with_learned_with(
                &bins,
                path,
                30,
                &conc,
                Cancel::default(),
                true,
                &pool,
                None,
                None,
                |_, _, _| probe_result.map(|metadata| (metadata, false)),
                |_, _, _, _, _, _| {
                    std_called.store(true, Ordering::Release);
                    Ok((
                        dummy_metadata(Some(5_000), 320, 180),
                        3,
                        dummy_artifacts(),
                        None,
                    ))
                },
            )
            .unwrap_or_else(|e| panic!("{label}: expected standard fallback to succeed, got {e}"));

            assert!(
                std_called.load(Ordering::Acquire),
                "{label}: standard pHash fallback must run"
            );
            assert_eq!(out.frame_count, 3, "{label}");
            assert_eq!(out.artifacts.tier1_blob, vec![1, 2, 3], "{label}");
            match out.learned {
                Some(LearnedIndexOutcome::Failed { model_id, error }) => {
                    assert_eq!(model_id, ModelManifest::default_contract().model_id);
                    assert!(!error.is_empty(), "{label}");
                }
                _ => panic!("{label}: expected LearnedIndexOutcome::Failed"),
            }
        }
    }

    #[test]
    fn probe_cancelled_does_not_fall_back_to_standard_decode() {
        let bins = dummy_bins();
        let conc = DecodeConcurrency::serial();
        let pool = ready_pool();
        let std_called = AtomicBool::new(false);

        let err = probe_decode_fingerprint_with_learned_with(
            &bins,
            Path::new("/synthetic/cancelled.mp4"),
            30,
            &conc,
            Cancel::default(),
            true,
            &pool,
            None,
            None,
            |_, _, _| Err(Error::Cancelled),
            |_, _, _, _, _, _| {
                std_called.store(true, Ordering::Release);
                Ok((
                    dummy_metadata(Some(5_000), 320, 180),
                    3,
                    dummy_artifacts(),
                    None,
                ))
            },
        )
        .err()
        .expect("cancelled probe must propagate Err(Cancelled)");

        assert!(matches!(err, Error::Cancelled));
        assert!(!std_called.load(Ordering::Acquire));
    }
}
