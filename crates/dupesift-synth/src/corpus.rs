use std::path::{Path, PathBuf};

use dupesift_core::Result;
use dupesift_core::types::Codec;

use crate::plan::{RenderPlan, plan};
use crate::rng::SplitMix64;
use crate::transform::{Filter, Recipe};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipVariant {
    pub label: &'static str,
    pub plan: RenderPlan,
}

pub fn plan_clip_corpus(
    source: &Path,
    source_duration_ms: u64,
    source_width: u32,
    source_height: u32,
    seed: u64,
    out_dir: &Path,
) -> Result<Vec<ClipVariant>> {
    let start_ms = source_duration_ms / 3;
    let duration_ms = source_duration_ms / 3;

    let base = || Recipe::reencode(source, Codec::H264).with_clip(start_ms, duration_ms);

    let recipes: [(&'static str, Recipe); 3] = [
        ("clip_plain", base()),
        (
            "clip_resized",
            base().with_filter(Filter::Resize {
                width: (source_width / 2).max(2),
                height: (source_height / 2).max(2),
            }),
        ),
        ("clip_watermarked", base().with_filter(Filter::Watermark)),
    ];

    recipes
        .into_iter()
        .enumerate()
        .map(|(idx, (label, recipe))| {
            let sub_seed = sub_seed(seed, idx);
            Ok(ClipVariant {
                label,
                plan: plan(&recipe, sub_seed, out_dir)?,
            })
        })
        .collect()
}

pub(crate) fn sub_seed(seed: u64, idx: usize) -> u64 {
    let mut rng = SplitMix64::new(seed);
    let idx = u64::try_from(idx).unwrap_or(u64::MAX);
    let mut value = 0;
    for _ in 0..=idx {
        value = rng.next_u64();
    }
    value
}

#[must_use]
pub fn variant_outputs(variants: &[ClipVariant]) -> Vec<PathBuf> {
    variants.iter().map(|v| v.plan.output.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_seed_is_stable_and_index_dependent() {
        assert_eq!(sub_seed(99, 0), sub_seed(99, 0));
        assert_ne!(sub_seed(99, 0), sub_seed(99, 1));
        assert_ne!(sub_seed(99, 1), sub_seed(99, 2));
    }
}
