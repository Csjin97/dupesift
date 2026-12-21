#![allow(clippy::too_many_lines)]
#![allow(clippy::items_after_statements)]
#![allow(clippy::cast_precision_loss)]

mod common;
use common::{flip_low_bits, splitmix64};

use std::fmt;

use dupesift_core::types::FileId;
use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};
use dupesift_matcher::partial::{ClipAlignment, partial_clip_params, plan_partial_clips};

fn scene(ts: u64, phash: u64) -> SceneHash {
    SceneHash {
        timestamp_ms: ts,
        phash,
    }
}

fn unrelated_seq(seed: u64, n: usize) -> Vec<SceneHash> {
    let mut state = seed;
    (0..n)
        .map(|i| scene(i as u64 * 2500, splitmix64(&mut state) | 1))
        .collect()
}

fn dur_ms(n: usize) -> u64 {
    (n as u64) * 2500
}

fn shared_intro_pair(
    seed_shared: u64,
    seed_a: u64,
    seed_b: u64,
    k: usize,
    a_len: usize,
    b_len: usize,
) -> (Tier2Fingerprint, Tier2Fingerprint) {
    assert!(k <= a_len && k <= b_len);
    let mut state_shared = seed_shared;
    let shared: Vec<u64> = (0..k).map(|_| splitmix64(&mut state_shared) | 1).collect();

    let mut state_a = seed_a;
    let mut a_scenes: Vec<SceneHash> = (0..k).map(|i| scene(i as u64 * 2500, shared[i])).collect();
    a_scenes.extend((k..a_len).map(|i| scene(i as u64 * 2500, splitmix64(&mut state_a) | 1)));

    let mut state_b = seed_b;
    let mut b_scenes: Vec<SceneHash> = (0..k).map(|i| scene(i as u64 * 2500, shared[i])).collect();
    b_scenes.extend((k..b_len).map(|i| scene(i as u64 * 2500, splitmix64(&mut state_b) | 1)));

    (
        Tier2Fingerprint { scenes: a_scenes },
        Tier2Fingerprint { scenes: b_scenes },
    )
}

fn shared_outro_pair(
    seed_shared: u64,
    seed_a: u64,
    seed_b: u64,
    k: usize,
    a_len: usize,
    b_len: usize,
) -> (Tier2Fingerprint, Tier2Fingerprint) {
    assert!(k <= a_len && k <= b_len);
    let mut state_shared = seed_shared;
    let shared: Vec<u64> = (0..k).map(|_| splitmix64(&mut state_shared) | 1).collect();

    let mut state_a = seed_a;
    let mut a_scenes: Vec<SceneHash> = (0..(a_len - k))
        .map(|i| scene(i as u64 * 2500, splitmix64(&mut state_a) | 1))
        .collect();
    a_scenes.extend((0..k).map(|i| scene((a_len - k + i) as u64 * 2500, shared[i])));

    let mut state_b = seed_b;
    let mut b_scenes: Vec<SceneHash> = (0..(b_len - k))
        .map(|i| scene(i as u64 * 2500, splitmix64(&mut state_b) | 1))
        .collect();
    b_scenes.extend((0..k).map(|i| scene((b_len - k + i) as u64 * 2500, shared[i])));

    (
        Tier2Fingerprint { scenes: a_scenes },
        Tier2Fingerprint { scenes: b_scenes },
    )
}

struct IntroOutroSpec {
    seed_head: u64,
    seed_tail: u64,
    seed_a: u64,
    seed_b: u64,
    k_head: usize,
    k_tail: usize,
    a_len: usize,
    b_len: usize,
}

fn shared_intro_and_outro_pair(spec: &IntroOutroSpec) -> (Tier2Fingerprint, Tier2Fingerprint) {
    let &IntroOutroSpec {
        seed_head,
        seed_tail,
        seed_a,
        seed_b,
        k_head,
        k_tail,
        a_len,
        b_len,
    } = spec;
    assert!(k_head + k_tail <= a_len && k_head + k_tail <= b_len);
    let mut state_head = seed_head;
    let head: Vec<u64> = (0..k_head)
        .map(|_| splitmix64(&mut state_head) | 1)
        .collect();
    let mut state_tail = seed_tail;
    let tail: Vec<u64> = (0..k_tail)
        .map(|_| splitmix64(&mut state_tail) | 1)
        .collect();

    let build = |seed_body: u64, len: usize| -> Vec<SceneHash> {
        let mut state_body = seed_body;
        let mut scenes: Vec<SceneHash> = (0..k_head)
            .map(|i| scene(i as u64 * 2500, head[i]))
            .collect();
        scenes.extend(
            (k_head..(len - k_tail))
                .map(|i| scene(i as u64 * 2500, splitmix64(&mut state_body) | 1)),
        );
        scenes.extend((0..k_tail).map(|i| scene((len - k_tail + i) as u64 * 2500, tail[i])));
        scenes
    };

    (
        Tier2Fingerprint {
            scenes: build(seed_a, a_len),
        },
        Tier2Fingerprint {
            scenes: build(seed_b, b_len),
        },
    )
}

fn clip_embedded_at(
    source: &Tier2Fingerprint,
    at: usize,
    len: usize,
    perturb: u32,
) -> Tier2Fingerprint {
    let scenes = source.scenes[at..at + len]
        .iter()
        .enumerate()
        .map(|(i, s)| scene(i as u64 * 2500, flip_low_bits(s.phash, perturb)))
        .collect();
    Tier2Fingerprint { scenes }
}

fn group7_reframe(
    seed_shared: u64,
    seed_clip_body: u64,
    seed_source_body: u64,
    clip_len: usize,
    source_len: usize,
    aligned_at: usize,
    source_offset: usize,
) -> (Tier2Fingerprint, Tier2Fingerprint) {
    assert!(aligned_at + 3 <= clip_len);
    assert!(source_offset + 3 <= source_len);
    let mut state_shared = seed_shared;
    let shared: [u64; 3] = [
        splitmix64(&mut state_shared) | 1,
        splitmix64(&mut state_shared) | 1,
        splitmix64(&mut state_shared) | 1,
    ];

    let mut state_clip = seed_clip_body;
    let mut clip_scenes: Vec<SceneHash> = (0..clip_len)
        .map(|i| scene(i as u64 * 2500, splitmix64(&mut state_clip) | 1))
        .collect();
    for (i, &h) in shared.iter().enumerate() {
        clip_scenes[aligned_at + i] = scene((aligned_at + i) as u64 * 2500, h);
    }

    let mut state_src = seed_source_body;
    let mut src_scenes: Vec<SceneHash> = (0..source_len)
        .map(|i| scene(i as u64 * 2500, splitmix64(&mut state_src) | 1))
        .collect();
    for (i, &h) in shared.iter().enumerate() {
        src_scenes[source_offset + i] = scene((source_offset + i) as u64 * 2500, h);
    }

    (
        Tier2Fingerprint {
            scenes: clip_scenes,
        },
        Tier2Fingerprint { scenes: src_scenes },
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pos {
    Head,
    Mid,
    Tail,
}

impl fmt::Display for Pos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Pos::Head => "head",
            Pos::Mid => "mid",
            Pos::Tail => "tail",
        };
        write!(f, "{s}")
    }
}

fn position_in(mid_ms: u64, dur_ms: u64) -> Pos {
    if dur_ms == 0 {
        return Pos::Mid;
    }
    let third = dur_ms / 3;
    if mid_ms <= third {
        Pos::Head
    } else if mid_ms >= dur_ms - third {
        Pos::Tail
    } else {
        Pos::Mid
    }
}

struct Metrics {
    clip_span_ratio_x1000: u64,
    source_span_ratio_x1000: u64,
    clip_pos: Pos,
    source_pos: Pos,
}

fn compute_metrics(a: &ClipAlignment, clip_dur_ms: u64, source_dur_ms: u64) -> Metrics {
    let clip_span = a.clip_end_ms.saturating_sub(a.clip_start_ms);
    let source_span = a.end_ms.saturating_sub(a.start_ms);
    let clip_mid = a.clip_start_ms + clip_span / 2;
    let source_mid = a.start_ms + source_span / 2;
    Metrics {
        clip_span_ratio_x1000: clip_span
            .saturating_mul(1000)
            .checked_div(clip_dur_ms)
            .unwrap_or(0),
        source_span_ratio_x1000: source_span
            .saturating_mul(1000)
            .checked_div(source_dur_ms)
            .unwrap_or(0),
        clip_pos: position_in(clip_mid, clip_dur_ms),
        source_pos: position_in(source_mid, source_dur_ms),
    }
}

struct Case {
    label: &'static str,
    class: &'static str,
    clip_dur_ms: u64,
    source_dur_ms: u64,
    fp_clip: Tier2Fingerprint,
    fp_source: Tier2Fingerprint,
}

fn run_case(case: &Case) -> Option<(ClipAlignment, Metrics)> {
    let corpus = vec![
        (FileId(1), case.fp_source.clone()),
        (FileId(2), case.fp_clip.clone()),
    ];
    let plan = plan_partial_clips(corpus, partial_clip_params());
    let m = plan
        .matches
        .into_iter()
        .find(|m| m.clip == FileId(2) && m.alignment.source == FileId(1))?;
    let metrics = compute_metrics(&m.alignment, case.clip_dur_ms, case.source_dur_ms);
    Some((m.alignment, metrics))
}

#[test]
fn gate2_intro_outro_vs_reframe_separation() {
    let mut cases: Vec<Case> = Vec::new();

    for (k, a_len, b_len) in [(3usize, 400usize, 24usize), (6, 800, 60), (12, 40, 30)] {
        let (fp_a, fp_b) =
            shared_intro_pair(0xA000_0001, 0xA100_0001, 0xA200_0001, k, a_len, b_len);
        cases.push(Case {
            label: "A-shared-intro",
            class: "A",
            clip_dur_ms: dur_ms(b_len),
            source_dur_ms: dur_ms(a_len),
            fp_clip: fp_b,
            fp_source: fp_a,
        });
    }

    for (k, a_len, b_len) in [(3usize, 400usize, 24usize), (6, 800, 60), (12, 40, 30)] {
        let (fp_a, fp_b) =
            shared_outro_pair(0xB000_0001, 0xB100_0001, 0xB200_0001, k, a_len, b_len);
        cases.push(Case {
            label: "A-shared-outro",
            class: "A",
            clip_dur_ms: dur_ms(b_len),
            source_dur_ms: dur_ms(a_len),
            fp_clip: fp_b,
            fp_source: fp_a,
        });
    }

    for (k_head, k_tail, a_len, b_len) in [(3usize, 3usize, 400usize, 24usize), (5, 5, 60, 40)] {
        let (fp_a, fp_b) = shared_intro_and_outro_pair(&IntroOutroSpec {
            seed_head: 0xC000_0001,
            seed_tail: 0xC100_0001,
            seed_a: 0xC200_0001,
            seed_b: 0xC300_0001,
            k_head,
            k_tail,
            a_len,
            b_len,
        });
        cases.push(Case {
            label: "A-shared-intro-and-outro",
            class: "A",
            clip_dur_ms: dur_ms(b_len),
            source_dur_ms: dur_ms(a_len),
            fp_clip: fp_b,
            fp_source: fp_a,
        });
    }

    {
        let source = Tier2Fingerprint {
            scenes: unrelated_seq(0xD000_0001, 200),
        };
        for (label, at) in [
            ("B-embedded-head", 2usize),
            ("B-embedded-mid", 95),
            ("B-embedded-tail", 190),
        ] {
            let clip = clip_embedded_at(&source, at, 8, 3);
            cases.push(Case {
                label,
                class: "B",
                clip_dur_ms: dur_ms(8),
                source_dur_ms: dur_ms(200),
                fp_clip: clip,
                fp_source: source.clone(),
            });
        }
    }

    {
        let source = Tier2Fingerprint {
            scenes: unrelated_seq(0xE000_0001, 300),
        };
        for (label, clip_len, at) in [
            ("B-short-clip-whole-at-head", 24usize, 4usize),
            ("B-short-clip-whole-at-head-2", 40, 0),
        ] {
            let clip = clip_embedded_at(&source, at, clip_len, 3);
            cases.push(Case {
                label,
                class: "B",
                clip_dur_ms: dur_ms(clip_len),
                source_dur_ms: dur_ms(300),
                fp_clip: clip,
                fp_source: source.clone(),
            });
        }
    }

    {
        let (clip, source) = group7_reframe(0xF000_0001, 0xF100_0001, 0xF200_0001, 46, 300, 2, 150);
        cases.push(Case {
            label: "R-group7-localized-head",
            // 46 scene 중 연속 3 scene만 겹치면 공통 인트로와 모양이 같다. 부분 클립으로 보지 않는다.
            class: "R",
            clip_dur_ms: dur_ms(46),
            source_dur_ms: dur_ms(300),
            fp_clip: clip,
            fp_source: source,
        });
    }
    {
        let (clip, source) = group7_reframe(0xF600_0001, 0xF700_0001, 0xF800_0001, 46, 300, 1, 3);
        cases.push(Case {
            label: "R-group7-both-heads-worst-case",
            class: "R",
            clip_dur_ms: dur_ms(46),
            source_dur_ms: dur_ms(300),
            fp_clip: clip,
            fp_source: source,
        });
    }
    {
        let mut state = 0xF300_0001u64;
        let shared: [u64; 3] = [
            splitmix64(&mut state) | 1,
            splitmix64(&mut state) | 1,
            splitmix64(&mut state) | 1,
        ];
        let clip_len = 46;
        let source_len = 300;
        let mut state_clip = 0xF400_0001u64;
        let mut clip_scenes: Vec<SceneHash> = (0..clip_len)
            .map(|i| scene(i as u64 * 2500, splitmix64(&mut state_clip) | 1))
            .collect();
        let dispersed_at = [2usize, 23, 43];
        let offset_d = 255usize;
        for (i, &at) in dispersed_at.iter().enumerate() {
            clip_scenes[at] = scene(at as u64 * 2500, shared[i]);
        }
        let mut state_src = 0xF500_0001u64;
        let mut src_scenes: Vec<SceneHash> = (0..source_len)
            .map(|i| scene(i as u64 * 2500, splitmix64(&mut state_src) | 1))
            .collect();
        for (i, &at) in dispersed_at.iter().enumerate() {
            let src_at = at + offset_d;
            src_scenes[src_at] = scene(src_at as u64 * 2500, shared[i]);
        }
        cases.push(Case {
            // 46 scene 중 [2, 23, 43] 세 장면만 흩어져 겹치면 사이 빈 구간이 연속 20·19 장면이다.
            // Commit 06d2c74(missed-scene guard=5, 우연한 분산 일치 오탐 제거)와 3b03ae7(일치 장면 합집합
            // 재보정: min_explained=380, max_missed_scenes=12)은 이처럼 연속 미일치가 상한을 넘는
            // 분산 일치를 의도적으로 거부한다(clip_dense_ms=0).
            label: "R-group7-dispersed-source-tail",
            class: "R",
            clip_dur_ms: dur_ms(clip_len),
            source_dur_ms: dur_ms(source_len),
            fp_clip: Tier2Fingerprint {
                scenes: clip_scenes,
            },
            fp_source: Tier2Fingerprint { scenes: src_scenes },
        });
    }

    println!(
        "\n{:<32} {:>5} {:>10} {:>10} {:>10} {:>6} {:>6} {:>9} {:>9}",
        "label",
        "class",
        "clip_span%",
        "src_span%",
        "matched",
        "clip_sc",
        "src_sc",
        "clip_pos",
        "src_pos"
    );
    struct Result_ {
        label: &'static str,
        class: &'static str,
        m: Metrics,
        matched: usize,
        clip_scenes: usize,
    }
    let mut results: Vec<Result_> = Vec::new();
    for case in &cases {
        match run_case(case) {
            Some((a, m)) => {
                println!(
                    "{:<32} {:>5} {:>9.1}% {:>9.1}% {:>10} {:>6} {:>6} {:>9} {:>9}",
                    case.label,
                    case.class,
                    m.clip_span_ratio_x1000 as f64 / 10.0,
                    m.source_span_ratio_x1000 as f64 / 10.0,
                    a.matched_scenes,
                    a.clip_scenes,
                    "-",
                    m.clip_pos,
                    m.source_pos,
                );
                results.push(Result_ {
                    label: case.label,
                    class: case.class,
                    m,
                    matched: a.matched_scenes,
                    clip_scenes: a.clip_scenes,
                });
            }
            None => {
                println!(
                    "{:<32} {:>5} {:>10} (NO ALIGNMENT VERIFIED)",
                    case.label, case.class, ""
                );
            }
        }
    }
    println!();

    for r in &results {
        eprintln!(
            "[gate2] {} class={} clip_span={:.1}% src_span={:.1}% clip_pos={} src_pos={} \
             matched={}/{}",
            r.label,
            r.class,
            r.m.clip_span_ratio_x1000 as f64 / 10.0,
            r.m.source_span_ratio_x1000 as f64 / 10.0,
            r.m.clip_pos,
            r.m.source_pos,
            r.matched,
            r.clip_scenes,
        );
    }

    // 공통 인트로·아웃트로(class A)와 짧은 국소 겹침·연속 미일치가 max_missed_scenes를 넘는
    // 분산 3장면 일치(class R; d51e989, 06d2c74, 3b03ae7)는 쌍 판정에서 거부돼 정렬이 남지 않아야 한다.
    for class in ["A", "R"] {
        let verified: Vec<&str> = results
            .iter()
            .filter(|r| r.class == class)
            .map(|r| r.label)
            .collect();
        assert!(
            verified.is_empty(),
            "class-{class} cases must not survive pair acceptance: {verified:?}"
        );
    }
    let b_count = cases.iter().filter(|c| c.class == "B").count();
    let b_verified = results.iter().filter(|r| r.class == "B").count();
    assert_eq!(
        b_verified, b_count,
        "every class-B (genuine containment) case must verify an alignment — \
         {b_verified}/{b_count} did"
    );
}
