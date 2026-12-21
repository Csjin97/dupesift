//! Regrades pairs in a copied precise-scan `SQLite` DB using the exact Rust product decision engine
//! (`dupesift_matcher::learned_verify::decide_pair_with_thresholds`).
//!
//! Invoked by `scripts/recalibrate-precise-thresholds.py` so threshold sweeps use the exact
//! production aligner, hollow/intro-outro/10 s guards, informative-gap rules, audio boost, and
//! temporal-difference veto without duplicating matcher logic in Python.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use dupesift_core::types::FileId;
use dupesift_db::repo::{FingerprintSignalsRepo, LearnedEmbeddingsRepo};
use dupesift_matcher::audio::{
    AudioEvidence, AudioFingerprint, route_candidates, strong_alignment,
};
use dupesift_matcher::learned_verify::{
    AUDIO_BOOST_SAMPLE_THRESHOLD, DIFF_THRESHOLD, LearnedSequence, SAMPLE_THRESHOLD,
    decide_pair_with_thresholds,
};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

#[derive(Serialize)]
#[allow(clippy::struct_excessive_bools)]
struct PairDecisionOut {
    file_a: i64,
    file_b: i64,
    phash_found: bool,
    matched: bool,
    veto_hit: bool,
    accepted: bool,
    score_x1000: i32,
    explained_x1000: i32,
}

#[derive(Serialize)]
struct ParitySummary {
    compared: usize,
    matched_equal: usize,
    veto_equal: usize,
    exact_both_equal: usize,
    score_equal: usize,
    explained_equal: usize,
}

#[derive(Serialize)]
struct SweepPoint {
    theta: f32,
    audio_boost_theta: f32,
    decisions: Vec<PairDecisionOut>,
}

#[derive(Serialize)]
struct RegradeOutput {
    model_id: String,
    diff_theta: f32,
    sequences_loaded: usize,
    phash_pair_count: usize,
    parity_at_065: Option<ParitySummary>,
    sweeps: Vec<SweepPoint>,
}

fn parse_args() -> (PathBuf, Option<String>, PathBuf, Vec<f32>, f32, f32, bool) {
    let mut args = std::env::args().skip(1);
    let mut db: Option<PathBuf> = None;
    let mut model_id: Option<String> = None;
    let mut pairs_json: Option<PathBuf> = None;
    let mut thetas: Vec<f32> = vec![SAMPLE_THRESHOLD];
    let mut diff_theta: f32 = DIFF_THRESHOLD;
    let mut audio_boost_delta: f32 = SAMPLE_THRESHOLD - AUDIO_BOOST_SAMPLE_THRESHOLD;
    let mut check_parity = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--db" => db = Some(PathBuf::from(args.next().expect("--db requires a path"))),
            "--model-id" => model_id = Some(args.next().expect("--model-id requires a value")),
            "--pairs-json" => {
                pairs_json = Some(PathBuf::from(
                    args.next().expect("--pairs-json requires a path"),
                ));
            }
            "--thetas" => {
                let raw = args
                    .next()
                    .expect("--thetas requires comma-separated floats");
                thetas = raw
                    .split(',')
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.trim().parse::<f32>().expect("invalid theta float"))
                    .collect();
            }
            "--diff-theta" => {
                diff_theta = args
                    .next()
                    .expect("--diff-theta requires float")
                    .parse()
                    .expect("invalid diff_theta");
            }
            "--audio-boost-delta" => {
                audio_boost_delta = args
                    .next()
                    .expect("--audio-boost-delta requires float")
                    .parse()
                    .expect("invalid audio_boost_delta");
            }
            "--check-parity" => check_parity = true,
            other => panic!("unknown argument: {other}"),
        }
    }

    (
        db.expect("missing --db"),
        model_id,
        pairs_json.expect("missing --pairs-json"),
        thetas,
        diff_theta,
        audio_boost_delta,
        check_parity,
    )
}

fn load_phash_pairs(conn: &Connection) -> HashSet<(i64, i64)> {
    let mut stmt = conn
        .prepare(
            "SELECT gm.group_id, gm.file_id
             FROM duplicate_group_members gm
             JOIN duplicate_groups dg ON dg.id = gm.group_id
             WHERE dg.origin = 'phash'
             ORDER BY gm.group_id, gm.file_id",
        )
        .expect("prepare phash groups query");
    let mut by_group: HashMap<i64, Vec<i64>> = HashMap::new();
    let rows = stmt
        .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))
        .expect("query phash groups");
    for row in rows {
        let (gid, fid) = row.expect("phash group row");
        by_group.entry(gid).or_default().push(fid);
    }
    let mut pairs = HashSet::new();
    for members in by_group.values() {
        for i in 0..members.len() {
            for j in (i + 1)..members.len() {
                let a = members[i].min(members[j]);
                let b = members[i].max(members[j]);
                pairs.insert((a, b));
            }
        }
    }
    pairs
}

fn compute_audio_evidence(
    audio_map: &HashMap<FileId, AudioFingerprint>,
    a: FileId,
    b: FileId,
) -> Option<AudioEvidence> {
    let (Some(fa), Some(fb)) = (audio_map.get(&a), audio_map.get(&b)) else {
        return None;
    };
    let hint = route_candidates(&[(a, fa.clone()), (b, fb.clone())])
        .into_iter()
        .find(|c| (c.a, c.b) == (a, b))
        .and_then(|c| c.offset_hint_ms);
    strong_alignment(fa, fb, hint)
}

#[allow(clippy::too_many_lines)]
fn main() {
    let (
        db_path,
        model_id_opt,
        pairs_json_path,
        thetas,
        diff_theta,
        audio_boost_delta,
        check_parity,
    ) = parse_args();

    let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open copied DB read-only");

    let model_id = match model_id_opt {
        Some(id) => id,
        None => conn
            .query_row(
                "SELECT model_id FROM learned_embeddings WHERE status = 'DONE' \
                 GROUP BY model_id ORDER BY COUNT(*) DESC LIMIT 1",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("no DONE learned_embeddings in DB"),
    };

    let pairs_raw: Vec<[i64; 2]> =
        serde_json::from_str(&std::fs::read_to_string(&pairs_json_path).expect("read pairs json"))
            .expect("parse pairs json");
    let pairs: Vec<(i64, i64)> = pairs_raw
        .into_iter()
        .map(|[a, b]| (a.min(b), a.max(b)))
        .collect();

    // Load all DONE learned sequences for this model_id.
    let emb_repo = LearnedEmbeddingsRepo::new(&conn);
    let done_ids: Vec<FileId> = emb_repo
        .done_markers(&model_id)
        .expect("done_markers")
        .into_iter()
        .map(|m| m.file_id)
        .collect();
    let mut seqs: HashMap<FileId, LearnedSequence> = HashMap::with_capacity(done_ids.len());
    for fid in &done_ids {
        if let Some(row) = emb_repo.get(*fid, &model_id).expect("get embedding") {
            seqs.insert(
                *fid,
                LearnedSequence::from_int8(&row.blob, row.dims as usize, row.scale, row.phashes),
            );
        }
    }

    // Load audio fingerprints (exact same source as level1.rs::audio_evidence).
    let signals = FingerprintSignalsRepo::new(&conn)
        .get_by_ids(&done_ids)
        .expect("get_by_ids signals");
    let mut audio_map: HashMap<FileId, AudioFingerprint> = HashMap::new();
    for sig in signals {
        if let Some(fp) = sig
            .audio_fingerprint
            .as_deref()
            .and_then(AudioFingerprint::decode)
        {
            audio_map.insert(sig.file_id, fp);
        }
    }

    let phash_pairs = load_phash_pairs(&conn);

    // Precompute audio evidence once per requested pair.
    let mut pair_audio: HashMap<(i64, i64), Option<AudioEvidence>> =
        HashMap::with_capacity(pairs.len());
    for &(a, b) in &pairs {
        pair_audio
            .entry((a, b))
            .or_insert_with(|| compute_audio_evidence(&audio_map, FileId(a), FileId(b)));
    }

    // Optional parity check against stored learned_relations at product defaults (0.70 / 0.63 / 0.40).
    let parity_at_065 = if check_parity {
        let mut stmt = conn
            .prepare(
                "SELECT file_a, file_b, matched, veto_hit, score_x1000, explained_x1000 \
                 FROM learned_relations",
            )
            .expect("prepare learned_relations");
        let mut compared = 0usize;
        let mut matched_equal = 0usize;
        let mut veto_equal = 0usize;
        let mut exact_both_equal = 0usize;
        let mut score_equal = 0usize;
        let mut explained_equal = 0usize;

        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)? != 0,
                    row.get::<_, i64>(3)? != 0,
                    row.get::<_, i32>(4)?,
                    row.get::<_, i32>(5)?,
                ))
            })
            .expect("query learned_relations");
        for row in rows {
            let (a, b, db_matched, db_veto, db_score, db_expl) = row.expect("relation row");
            let (Some(sa), Some(sb)) = (seqs.get(&FileId(a)), seqs.get(&FileId(b))) else {
                continue;
            };
            let audio = pair_audio
                .get(&(a, b))
                .copied()
                .unwrap_or_else(|| compute_audio_evidence(&audio_map, FileId(a), FileId(b)));
            // Exact match to level1.rs::verify_pair (passes phash_found = false so veto_hit is
            // always evaluated; reconcile ignores veto_hit for pHash pairs).
            let decision = decide_pair_with_thresholds(
                FileId(a),
                sa,
                FileId(b),
                sb,
                None,
                false,
                audio.as_ref(),
                SAMPLE_THRESHOLD,
                AUDIO_BOOST_SAMPLE_THRESHOLD,
                DIFF_THRESHOLD,
            );
            let m = decision.matched.is_some();
            let v = decision.vetoed;
            let sc = decision.matched.as_ref().map_or(0, |hit| {
                i32::try_from(hit.alignment.coverage_x1000.min(1000)).unwrap_or(1000)
            });
            let ex = decision
                .matched
                .as_ref()
                .map_or(0, |hit| i32::try_from(hit.explained_x1000).unwrap_or(1000));
            compared += 1;
            if m == db_matched {
                matched_equal += 1;
            }
            if v == db_veto {
                veto_equal += 1;
            }
            if m == db_matched && v == db_veto {
                exact_both_equal += 1;
            }
            if sc == db_score {
                score_equal += 1;
            }
            if ex == db_expl {
                explained_equal += 1;
            }
        }
        Some(ParitySummary {
            compared,
            matched_equal,
            veto_equal,
            exact_both_equal,
            score_equal,
            explained_equal,
        })
    } else {
        None
    };

    let mut sweeps = Vec::with_capacity(thetas.len());
    for &theta in &thetas {
        let audio_boost_theta = (theta - audio_boost_delta).max(0.0);
        let mut decisions = Vec::with_capacity(pairs.len());
        for &(a, b) in &pairs {
            let phash_found = phash_pairs.contains(&(a, b));
            let (Some(sa), Some(sb)) = (seqs.get(&FileId(a)), seqs.get(&FileId(b))) else {
                continue;
            };
            let audio = pair_audio.get(&(a, b)).and_then(Option::as_ref);
            // Evaluate with phash_found=false to record raw veto_hit, matching level1.rs::verify_pair.
            // Effective acceptance mirrors LearnedRelationsRepo::reconcile: pHash-found pairs are
            // not rejected by the learned-only veto.
            let decision = decide_pair_with_thresholds(
                FileId(a),
                sa,
                FileId(b),
                sb,
                None,
                false,
                audio,
                theta,
                audio_boost_theta,
                diff_theta,
            );
            let matched = decision.matched.is_some();
            let veto_hit = decision.vetoed;
            let accepted = matched && (phash_found || !veto_hit);
            let score_x1000 = decision.matched.as_ref().map_or(0, |hit| {
                i32::try_from(hit.alignment.coverage_x1000.min(1000)).unwrap_or(1000)
            });
            let explained_x1000 = decision
                .matched
                .as_ref()
                .map_or(0, |hit| i32::try_from(hit.explained_x1000).unwrap_or(1000));
            decisions.push(PairDecisionOut {
                file_a: a,
                file_b: b,
                phash_found,
                matched,
                veto_hit,
                accepted,
                score_x1000,
                explained_x1000,
            });
        }
        sweeps.push(SweepPoint {
            theta,
            audio_boost_theta,
            decisions,
        });
    }

    let out = RegradeOutput {
        model_id,
        diff_theta,
        sequences_loaded: seqs.len(),
        phash_pair_count: phash_pairs.len(),
        parity_at_065,
        sweeps,
    };
    println!("{}", serde_json::to_string(&out).expect("serialize output"));
}
