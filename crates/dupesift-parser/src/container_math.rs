//! 컨테이너 파서들이 공유하는 계산 헬퍼.
//! `mkv`/`mkv_index`, `mkv`/`mp4`에 같은 구현이 두 벌씩 있던 것을 합쳤다.

use crate::mkv::MAX_REPRESENTABLE_MS_F64;

pub(crate) fn ticks_to_ms(ticks: f64, timestamp_scale_ns: u64) -> Option<u64> {
    if !ticks.is_finite() || ticks < 0.0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let ns = ticks * timestamp_scale_ns as f64;
    let ms = (ns / 1_000_000.0).round();
    if !(0.0..MAX_REPRESENTABLE_MS_F64).contains(&ms) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(ms as u64)
}

pub(crate) fn compute_bitrate_bps(duration_ms: Option<u64>, file_size: u64) -> Option<u64> {
    let ms = duration_ms?;
    if ms == 0 {
        return None;
    }
    let bits = u128::from(file_size).saturating_mul(8);
    let bps = bits.saturating_mul(1000) / u128::from(ms);
    u64::try_from(bps).ok()
}
