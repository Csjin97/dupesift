use super::{
    BorderTracker, Cancel, DEFAULT_BAR_LIMIT, DEFAULT_DECODE_SLOW_MS, DEFAULT_OVERDECODE_FACTOR,
    DecodeConcurrency, FfmpegBinaries, FrameHashes, GrayFrame, PARTIAL_SKIP_REASON_NO_SCENES,
    PARTIAL_SKIP_REASON_UNPROBEABLE, Region, Result, Tier2Builder, TimedFrame, assess_decode,
    decode_sparse_budgets_streaming_preprobed_with_hwaccel, elapsed_ms, encode_tier2_observed,
    region_views,
};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PartialBuildOutcome {
    Built(Vec<u8>),
    Skipped(&'static str),
}

/// 부분 지문 builder. 막대 범위는 파일 단위로 정한다(`BorderTracker`).
#[derive(Default)]
pub(super) struct PartialBuilder {
    pub(super) builder: Tier2Builder,
    pub(super) borders: BorderTracker,
    pub(super) motion: dupesift_fingerprint::inset::MotionBuilder,
}

impl PartialBuilder {
    pub(super) fn push(&mut self, timestamp_ms: u64, width: u32, height: u32, pixels: &[u8]) {
        self.motion.push(timestamp_ms, width, height, pixels);
        let (width, height, pixels) = self.borders.trim(width, height, pixels, DEFAULT_BAR_LIMIT);
        self.builder.push(&TimedFrame {
            timestamp_ms,
            frame: GrayFrame {
                width,
                height,
                pixels: &pixels,
            },
        });
    }

    pub(super) fn push_frame(&mut self, frame: &dupesift_parser::sparse::GrayscaleFrame) {
        self.push(frame.timestamp_ms, frame.width, frame.height, &frame.pixels);
    }

    /// The trimmed area `push` would cut out of this frame (same tracker update, no copy).
    pub(super) fn region(&mut self, frame: &GrayFrame<'_>) -> Region {
        let (x0, y0, x1, y1) =
            self.borders
                .bounds(frame.width, frame.height, frame.pixels, DEFAULT_BAR_LIMIT);
        Region {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        }
    }

    /// Same scene as `push` on the frame cut to `region`, given that region's pHash
    /// (`Tier1Builder::push_frame`). A frame with no bars reuses the base hashes, which are the
    /// same views of the same pixels.
    pub(super) fn push_hashes(
        &mut self,
        timestamp_ms: u64,
        frame: &GrayFrame<'_>,
        region: Region,
        phash: u64,
        base: &FrameHashes,
    ) {
        self.motion
            .push(timestamp_ms, frame.width, frame.height, frame.pixels);
        self.builder
            .push_phash_with_lazy_views(timestamp_ms, phash, || {
                if region == Region::whole(frame) {
                    (base.crops, base.mirrors)
                } else {
                    region_views(frame, region)
                }
            });
    }

    pub(super) fn finish(self) -> Result<Option<Vec<u8>>> {
        let (fp, crops, mirrors) = self.builder.finish_with_views();
        if fp.is_empty() {
            return Ok(None);
        }
        Ok(Some(
            self.motion
                .append(encode_tier2_observed(&fp, &crops, &mirrors)?),
        ))
    }
}

#[allow(clippy::too_many_lines)]
pub(super) fn build_partial_fingerprint(
    bins: &FfmpegBinaries,
    path: &std::path::Path,
    budget: usize,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
) -> Result<PartialBuildOutcome> {
    let probe_start = std::time::Instant::now();
    let meta = dupesift_parser::fallback::probe_fallback_cancellable(bins, path, cancel)?;
    let probe_ms = elapsed_ms(probe_start);
    let dur = meta
        .duration
        .map_or(0, dupesift_core::VideoDuration::as_millis);
    if dur == 0 || meta.resolution.is_empty() {
        return Ok(PartialBuildOutcome::Skipped(
            PARTIAL_SKIP_REASON_UNPROBEABLE,
        ));
    }
    let frame_px = u64::from(meta.resolution.width) * u64::from(meta.resolution.height);
    let (grid_points, planned_spawns) = dupesift_parser::fallback::fallback_spawn_plan(
        &meta.container,
        dur,
        budget,
        &meta.codec,
        meta.fps_x1000,
        meta.has_b_frames,
        frame_px,
    );
    tracing::debug!(
        stage = "partial_route",
        route = if planned_spawns < grid_points { "batch" } else { "per_frame" },
        container = %meta.container.short_name(),
        codec = ?meta.codec,
        fps_x1000 = ?meta.fps_x1000,
        frame_px,
        grid_points,
        planned_spawns,
        "fallback decode route decided",
    );
    let mut decoded_frames = 0usize;
    let fold_start = std::time::Instant::now();
    let mut builder = PartialBuilder::default();
    decode_sparse_budgets_streaming_preprobed_with_hwaccel(
        bins,
        path,
        &meta,
        budget,
        conc,
        cancel,
        crate::thumbnails::hwaccel_enabled(),
        |frame| {
            if cancel.fired() {
                return Err(dupesift_core::Error::Cancelled);
            }
            builder.push_frame(frame);
            decoded_frames += 1;
            Ok(())
        },
    )?;
    let fold_ms = elapsed_ms(fold_start);

    let slow_ms = DEFAULT_DECODE_SLOW_MS;
    let health = assess_decode(
        decoded_frames,
        grid_points,
        fold_ms,
        slow_ms,
        DEFAULT_OVERDECODE_FACTOR,
    );
    tracing::debug!(
        stage = "partial_fingerprint",
        codec = ?meta.codec,
        container = %meta.container.short_name(),
        width = meta.resolution.width,
        height = meta.resolution.height,
        grid_points,
        decoded_frames,
        probe_ms,
        fold_ms,
        ms_per_decoded_frame = health.ms_per_frame,
        "partial fingerprint decoded",
    );
    if health.is_pathological() {
        tracing::warn!(
            stage = "partial_fingerprint",
            codec = ?meta.codec,
            container = %meta.container.short_name(),
            grid_points,
            decoded_frames,
            ms_per_decoded_frame = health.ms_per_frame,
            slow = health.slow,
            over_decode = health.over_decode,
            slow_threshold_ms = slow_ms,
            "slow or over-decoding partial pass",
        );
    }

    Ok(builder.finish()?.map_or(
        PartialBuildOutcome::Skipped(PARTIAL_SKIP_REASON_NO_SCENES),
        PartialBuildOutcome::Built,
    ))
}
