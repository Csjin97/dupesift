mod common;
use common::{clip_of, source_seq, splitmix64};
use dupesift_core::types::FileId;
use dupesift_fingerprint::tier2::Tier2Fingerprint;
use dupesift_matcher::partial::{AnchorParams, plan_partial_clips};

const RECALL_FLOOR: f64 = 0.95;

#[test]
#[allow(
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
)]
fn synthetic_clip_dataset_clears_recall_floor() {
    const SOURCES: usize = 40;
    const SOURCE_LEN: usize = 30;
    const CLIPS_PER_SOURCE: usize = 4;
    const CLIP_LEN: usize = 6;

    let mut corpus: Vec<(FileId, Tier2Fingerprint)> = Vec::new();
    let mut sources: Vec<Tier2Fingerprint> = Vec::with_capacity(SOURCES);
    for s in 0..SOURCES {
        let seq = source_seq(0x00C0_FFEE + s as u64 * 7, SOURCE_LEN);
        corpus.push((FileId(s as i64 + 1), seq.clone()));
        sources.push(seq);
    }

    let mut planted: Vec<(FileId, FileId, usize)> = Vec::new();
    let mut planted_by_id: std::collections::BTreeMap<FileId, (FileId, usize)> =
        std::collections::BTreeMap::new();
    let mut next_clip_id = 10_000i64;
    let mut state = 0x5EED_1234u64;
    for (s, source) in sources.iter().enumerate() {
        let true_source = FileId(s as i64 + 1);
        for _ in 0..CLIPS_PER_SOURCE {
            let start = (splitmix64(&mut state) as usize) % (SOURCE_LEN - CLIP_LEN + 1);
            let perturb = 2 + (splitmix64(&mut state) % 4) as u32;
            let clip = clip_of(source, start, CLIP_LEN, perturb);
            let clip_id = FileId(next_clip_id);
            next_clip_id += 1;
            corpus.push((clip_id, clip));
            planted.push((clip_id, true_source, start));
            planted_by_id.insert(clip_id, (true_source, start));
        }
    }

    let params = AnchorParams::default();
    let min_overlap = (CLIP_LEN * params.min_coverage_x1000() as usize)
        .div_ceil(1000)
        .max(2);
    let plan = plan_partial_clips(corpus, params);

    let mut matched_source: std::collections::BTreeMap<FileId, Vec<FileId>> =
        std::collections::BTreeMap::new();
    let mut unexpected_source_matches = 0usize;
    for m in &plan.matches {
        if !planted_by_id.contains_key(&m.clip) {
            unexpected_source_matches += 1;
        }
        matched_source
            .entry(m.clip)
            .or_default()
            .push(m.alignment.source);
    }

    // Commit 3a166c7 intentionally allows equal-scene-count partial pairs (checked once with the
    // smaller FileId as clip). Sibling clips drawn from overlapping ranges of the same synthetic
    // source therefore share real content. Count as wrong_source any target that is another source,
    // a clip from another source, or a same-source sibling without enough overlapping scenes.
    let shares_true_content = |true_source: FileId, clip_start: usize, target: FileId| -> bool {
        if target == true_source {
            return true;
        }
        let Some(&(target_source, target_start)) = planted_by_id.get(&target) else {
            return false;
        };
        if target_source != true_source {
            return false;
        }
        let overlap_start = clip_start.max(target_start);
        let overlap_end = (clip_start + CLIP_LEN).min(target_start + CLIP_LEN);
        overlap_end.saturating_sub(overlap_start) >= min_overlap
    };

    let mut recalled = 0usize;
    let mut wrong_source = 0usize;
    for &(clip_id, true_source, clip_start) in &planted {
        if let Some(sources_hit) = matched_source.get(&clip_id) {
            if sources_hit.contains(&true_source) {
                recalled += 1;
            }
            if sources_hit
                .iter()
                .any(|&target| !shares_true_content(true_source, clip_start, target))
            {
                wrong_source += 1;
            }
        }
    }

    let total = planted.len();
    let recall = recalled as f64 / total as f64;
    assert!(
        recall >= RECALL_FLOOR,
        "recall {recall:.3} ({recalled}/{total}) below floor {RECALL_FLOOR}",
    );
    assert_eq!(
        unexpected_source_matches, 0,
        "distinct sources must never match each other",
    );
    assert_eq!(
        wrong_source, 0,
        "no clip may be matched to an unrelated source or non-overlapping sibling \
         (false positives are worse)",
    );
}
