use crate::common;
use common::splitmix64;

use dupesift_core::types::FileId;
use dupesift_matcher::near::{LshIndex, LshParams};

#[test]
fn query_against_ten_thousand_corpus_prunes_and_finds_the_planted_match() {
    const CORPUS: i64 = 10_000;
    let params = LshParams::default();

    let mut state = 0xABCD_1234_5678_9F01u64;
    let mut items: Vec<(FileId, u64)> = (1..=CORPUS)
        .map(|i| (FileId(i), splitmix64(&mut state) | 1))
        .collect();

    let query = 0x0123_4567_89AB_CDEFu64;
    let planted = FileId(CORPUS + 1);
    items.push((planted, query ^ 0b111));

    let index = LshIndex::build(items, params);
    assert_eq!(
        index.len(),
        usize::try_from(CORPUS).expect("corpus size fits usize") + 1
    );

    let hits = index.query(query);

    assert!(
        hits.iter().any(|m| m.file_id == planted),
        "planted near-duplicate must be found",
    );
    // 시간 대신 색인이 후보를 실제로 줄이는지 본다(부하에 따라 흔들리지 않는다).
    let candidates = index.candidates(query).len();
    assert!(
        candidates < index.len() / 10,
        "LSH examined {candidates} of {} items — index is not pruning",
        index.len(),
    );
}
