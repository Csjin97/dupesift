#![allow(missing_docs)]
#![deny(unsafe_code)]

pub(crate) fn check_evidence_cancel(
    cancel: &std::sync::atomic::AtomicBool,
) -> dupesift_core::Result<()> {
    let cancelled = cancel.load(std::sync::atomic::Ordering::Acquire);
    #[cfg(test)]
    evidence_cancel_probe::after_check();
    if cancelled {
        Err(dupesift_core::Error::Cancelled)
    } else {
        Ok(())
    }
}

/// Test hook run after each evidence cancellation check on the current thread, so a test can
/// cancel at a known point (for example while a view combination computes) without sleeping.
#[cfg(test)]
pub(crate) mod evidence_cancel_probe {
    use std::cell::RefCell;

    thread_local! {
        static HOOK: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
    }

    pub(crate) fn with_hook<T>(hook: impl FnMut() + 'static, run: impl FnOnce() -> T) -> T {
        HOOK.set(Some(Box::new(hook)));
        let out = run();
        HOOK.set(None);
        out
    }

    pub(super) fn after_check() {
        HOOK.with_borrow_mut(|hook| {
            if let Some(hook) = hook {
                hook();
            }
        });
    }
}

pub mod audio;
pub mod audio_gate;
pub mod candidate;
pub mod cluster;
mod disjoint_set;
pub mod evidence;
pub mod exact;
pub mod learned;
pub mod learned_index;
pub mod learned_opening;
pub mod learned_verify;
pub mod near;
pub mod partial;
pub mod ranking;
pub mod recurrence;
mod similarity;
pub mod whole;

pub(crate) const PHASH_BITS: u32 = 64;

/// Read-only matched scene timestamp pair produced by reusing an existing matcher verification path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MatchedScenePair {
    pub left_timestamp_ms: u64,
    pub right_timestamp_ms: u64,
}

pub(crate) fn select_earliest_scene_pair(
    mut pairs: Vec<MatchedScenePair>,
) -> Option<MatchedScenePair> {
    pairs.sort_unstable();
    pairs.into_iter().next()
}

/// Splits a 64-bit pHash into `bands` consecutive `band_bits`-wide LSB slices and invokes
/// `f(band_index, band_value)` for each band `0..bands`.
pub(crate) fn for_each_lsh_band(
    bands: u32,
    band_bits: u32,
    phash: u64,
    mut f: impl FnMut(u8, u64),
) {
    let mask = if band_bits >= PHASH_BITS {
        u64::MAX
    } else {
        (1u64 << band_bits) - 1
    };
    for band in 0..bands {
        let shift = band_bits * band;
        let value = (phash >> shift) & mask;
        f(u8::try_from(band).unwrap_or(u8::MAX), value);
    }
}

#[cfg(test)]
mod lsh_tests {
    use super::*;

    fn scalar_reference_bands(bands: u32, phash: u64) -> Vec<(u8, u64)> {
        let bits = PHASH_BITS / bands;
        let mask = if bits >= PHASH_BITS {
            u64::MAX
        } else {
            (1u64 << bits) - 1
        };
        (0..bands)
            .map(|band| {
                let shift = bits * band;
                (
                    u8::try_from(band).unwrap_or(u8::MAX),
                    (phash >> shift) & mask,
                )
            })
            .collect()
    }

    #[test]
    fn shared_lsh_band_helper_matches_reference_across_near_partial_and_whole() {
        let hashes = [
            0u64,
            u64::MAX,
            0x0123_4567_89AB_CDEF,
            0xFEDC_BA98_7654_3210,
            1u64 << 63,
        ];
        for &phash in &hashes {
            for bands in [1u32, 2, 4, 6, 7, 8, 16, 32, 64] {
                let expected = scalar_reference_bands(bands, phash);

                let mut shared = Vec::new();
                for_each_lsh_band(bands, PHASH_BITS / bands, phash, |b, v| shared.push((b, v)));
                assert_eq!(shared, expected, "for_each_lsh_band bands={bands}");

                let near_params = near::LshParams::new(bands as usize, 0).expect("near params");
                let mut near_out = Vec::new();
                near_params.for_each_band(phash, |b, v| near_out.push((b, v)));
                assert_eq!(near_out, expected, "near bands={bands}");

                if PHASH_BITS.is_multiple_of(bands) {
                    let anchor =
                        partial::AnchorParams::new(bands, 0, 100, 1).expect("anchor params");
                    let mut partial_out = Vec::new();
                    anchor.for_each_band(phash, |b, v| partial_out.push((b, v)));
                    assert_eq!(partial_out, expected, "partial bands={bands}");

                    let mut whole_out = Vec::new();
                    whole::for_each_band(anchor, phash, |b, v| whole_out.push((b, v)));
                    assert_eq!(whole_out, expected, "whole bands={bands}");
                }
            }
        }
    }
}
