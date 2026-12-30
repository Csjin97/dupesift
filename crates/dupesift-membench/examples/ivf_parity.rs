//! Offline diagnostic. Run with `cargo run --release -p dupesift-membench --example ivf_parity`.
//! `IVF_RUN` points at a completed eval run, `IVF_LABELS` at
//! its `manifest.tsv`. Only the private temporary DB copy is opened.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Instant;

use dupesift_core::types::FileId;
use dupesift_daemon::precise::{model::ModelManifest, pca::projection_for};
use dupesift_db::repo::{FilesRepo, FingerprintSignalsRepo, LearnedEmbeddingsRepo};
use dupesift_matcher::audio::{AudioFingerprint, route_candidates_touching};
use dupesift_matcher::candidate::Candidate;
use dupesift_matcher::learned::{Level1Params, Windows, short_windows, window_vectors};
use dupesift_matcher::learned_index::{Backend, WindowSearch, choose_backend, new_index};
use dupesift_matcher::recurrence::changes;
use dupesift_membench::eval::{Entry, parse_manifest, relation};
use rayon::prelude::*;

type Pairs = BTreeSet<(FileId, FileId)>;

fn pairs(rows: Vec<Candidate>) -> Pairs {
    rows.into_iter()
        .filter_map(Candidate::canonical)
        .map(|c| (c.a, c.b))
        .collect()
}

struct Sample {
    id: FileId,
    primary: Windows,
    short: Windows,
    label: Entry,
}

// Reference implementation for the highest-id addition case. Query each
// prior file against just the new target. No top-K truncation on normal.
fn forward(index: &dyn WindowSearch, target: FileId, params: Level1Params) -> Pairs {
    assert!(index.file_count() <= params.per_file_top_k + 1);
    index
        .files()
        .into_par_iter()
        .filter(|&id| id < target)
        .filter_map(|id| {
            let windows = index.windows_of(id)?;
            let hits = index.query(&windows, params.threshold, 1, &|f| f == target);
            (!hits.is_empty()).then_some((id, target))
        })
        .collect()
}

#[derive(Default)]
struct Routes {
    short: Pairs,
    audio: Pairs,
    changes: Pairs,
    phash: Pairs,
}

fn alternatives(
    db: &dupesift_db::Database,
    samples: &[Sample],
    split: usize,
    dims: usize,
    windows: usize,
    tracks: &[(FileId, Vec<f32>)],
) -> Routes {
    let ids: Vec<_> = samples.iter().map(|s| s.id).collect();
    let mut audio: Vec<_> = FingerprintSignalsRepo::new(db.conn())
        .get_by_ids(&ids)
        .unwrap()
        .into_iter()
        .filter_map(|s| {
            Some((
                s.file_id,
                AudioFingerprint::decode(s.audio_fingerprint.as_deref()?)?,
            ))
        })
        .collect();
    audio.sort_by_key(|a| a.0);
    // Evaluate availability before learned verification has written any result.
    let mut stmt = db
        .conn()
        .prepare(
            "SELECT DISTINCT a.file_id, b.file_id FROM duplicate_group_members a
         JOIN duplicate_group_members b ON a.group_id=b.group_id AND a.file_id<b.file_id
         JOIN duplicate_groups g ON a.group_id=g.id
         WHERE g.origin='phash' AND g.trust_level<>'EXACT'",
        )
        .unwrap();
    let mut routes = Routes {
        phash: stmt
            .query_map([], |r| Ok((FileId(r.get(0)?), FileId(r.get(1)?))))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap(),
        ..Routes::default()
    };
    let mut short = new_index(choose_backend(windows * 8), dims);
    let (_, mut hot) = changes::candidates_with_history(
        &tracks[..split],
        &ids[..split].iter().copied().collect(),
        &BTreeSet::new(),
    );
    for (i, s) in samples.iter().enumerate() {
        if !s.short.is_empty() {
            short.insert(s.id, &s.short);
        }
        if i < split {
            continue;
        }
        let dirty = BTreeSet::from([s.id]);
        let end = audio.partition_point(|a| a.0 <= s.id);
        routes
            .audio
            .extend(pairs(route_candidates_touching(&audio[..end], &dirty)));
        routes.short.extend(pairs(short.candidates_for_dirty(
            &dirty,
            &Level1Params::for_library(i + 1),
            &|| false,
        )));
        let (hits, next) = changes::candidates_with_history(&tracks[..=i], &dirty, &hot);
        routes.changes.extend(pairs(hits));
        hot = next;
    }
    println!("short={} {}", short.window_count(), short.params());
    routes
}

fn measure(
    samples: &[Sample],
    split: usize,
    dims: usize,
    backend: Backend,
    stress: bool,
    routes: &Routes,
) {
    let mut index = new_index(backend, dims);
    let mut base: Vec<_> = samples[..split].iter().collect();
    if stress {
        // With normal's id order even forced IVF can retain a single list.
        // Change only the base training schedule, preserving ids and labels.
        base.sort_by_key(|s| s.primary.len());
    }
    for s in base {
        index.insert(s.id, &s.primary);
    }
    let mut incremental = Pairs::new();
    let mut reference = Pairs::new();
    let mut current_time = [0_u128; 5];
    let mut forward_time = [0_u128; 5];
    let params = Level1Params::for_library(samples.len());
    assert!(samples.len() * (samples.len() - 1) / 2 < params.route_cap.min(50_000));
    for s in &samples[split..] {
        index.insert(s.id, &s.primary);
        let p = Level1Params::for_library(index.file_count());
        for round in 0..=5 {
            for use_forward in [round % 2 == 0, round % 2 != 0] {
                let start = Instant::now();
                let hits = if use_forward {
                    forward(index.as_ref(), s.id, p)
                } else {
                    pairs(index.candidates_for_dirty(&BTreeSet::from([s.id]), &p, &|| false))
                };
                let elapsed = start.elapsed().as_micros();
                if round == 0 {
                    if use_forward {
                        reference.extend(hits);
                    } else {
                        incremental.extend(hits);
                    }
                } else if use_forward {
                    forward_time[round - 1] += elapsed;
                } else {
                    current_time[round - 1] += elapsed;
                }
            }
        }
    }
    let mut cold = pairs(index.all_candidates(&params, &|| false));
    cold.retain(|&(_, b)| b >= samples[split].id);
    let labels: BTreeMap<_, _> = samples.iter().map(|s| (s.id, &s.label)).collect();
    println!(
        "backend={backend:?} stress={stress} {} windows={} held={} cold={} incremental={} missed={} extra={} forward_missed={} forward_extra={} current_us={current_time:?} forward_us={forward_time:?}",
        index.params(),
        index.window_count(),
        samples.len() - split,
        cold.len(),
        incremental.len(),
        cold.difference(&incremental).count(),
        incremental.difference(&cold).count(),
        cold.difference(&reference).count(),
        reference.difference(&cold).count()
    );
    for &pair @ (a, b) in cold.symmetric_difference(&incremental) {
        println!(
            "pair={pair:?} cold={} label={:?} short={} audio={} changes={} phash={}",
            cold.contains(&pair),
            relation(labels[&a], labels[&b]),
            routes.short.contains(&pair),
            routes.audio.contains(&pair),
            routes.changes.contains(&pair),
            routes.phash.contains(&pair)
        );
    }
    assert_eq!(reference, cold, "check for retraining during holdout");
    assert_eq!(incremental, cold);
}

// Reproduce 58b68d2a's per-file queries for comparison on the same index.
fn per_file(index: &dyn WindowSearch, file: FileId, p: Level1Params) -> Vec<Candidate> {
    let windows = index.windows_of(file).unwrap();
    let files = index.files();
    let k = p.per_file_top_k;
    let mut result = Vec::new();
    if files.last().is_some_and(|&last| last > file) {
        result.extend(
            index
                .query(&windows, p.threshold, k, &|o| o > file)
                .iter()
                .map(|h| h.candidate(file)),
        );
    }
    let lower = files.partition_point(|&id| id < file);
    result.par_extend(
        files[..lower]
            .par_iter()
            .enumerate()
            .filter_map(|(i, &id)| {
                let peer = index.windows_of(id)?;
                let hit = index.query(&peer, p.threshold, 1, &|o| o == file).pop()?;
                if files.len() - i - 1 > k
                    && !index
                        .query(&peer, p.threshold, k, &|o| o > id)
                        .iter()
                        .any(|h| h.file == file)
                {
                    return None;
                }
                Some(hit.candidate(id))
            }),
    );
    result
}

fn scaling() {
    const FILES: usize = 5000;
    const DIMS: usize = 128;
    let mut index = new_index(choose_backend(FILES * 15), DIMS);
    // Two halves contain the same files so each addition has a real hit.
    for id in 0..FILES {
        let mut seed = (id % (FILES / 2)) as u64;
        let rows: Vec<Vec<f32>> = (0..15)
            .map(|_| {
                let mut row: Vec<_> = (0..DIMS)
                    .map(|_| {
                        f32::from(dupesift_core::splitmix64(&mut seed).to_le_bytes()[0]) - 127.5
                    })
                    .collect();
                let norm = row.iter().map(|x| x * x).sum::<f32>().sqrt();
                for v in &mut row {
                    *v /= norm;
                }
                row
            })
            .collect();
        index.insert(
            FileId(i64::try_from(id).unwrap()),
            &Windows::quantize(&rows),
        );
    }
    assert!(index.probes_subset());
    println!(
        "scale files={FILES} windows={} {}",
        index.window_count(),
        index.params()
    );
    let p = Level1Params::for_library(FILES);
    let ids = index.files();
    for n in [FILES / 100, FILES * 30 / 100] {
        let dirty: BTreeSet<_> = ids[FILES - n..].iter().copied().collect();
        let started = Instant::now();
        let old: Vec<_> = dirty
            .par_iter()
            .flat_map_iter(|&f| index.candidates_for(f, &p))
            .collect();
        let old_ms = started.elapsed().as_millis();
        let started = Instant::now();
        let pass = index.candidates_for_dirty(&dirty, &p, &|| false);
        let pass_ms = started.elapsed().as_millis();
        let started = Instant::now();
        let previous: Vec<_> = dirty
            .par_iter()
            .flat_map_iter(|&f| per_file(index.as_ref(), f, p))
            .collect();
        let previous_ms = started.elapsed().as_millis();
        let got = pairs(pass);
        println!(
            "dirty={n} old_ms={old_ms} per_file_ms={previous_ms} pass_ms={pass_ms} old_pairs={} pass_pairs={}",
            pairs(old).len(),
            got.len()
        );
        assert_eq!(got, pairs(previous));
        assert!(got.len() >= n);
    }
}

fn main() {
    let run = PathBuf::from(std::env::var_os("IVF_RUN").unwrap());
    let manifest = std::fs::read_to_string(std::env::var_os("IVF_LABELS").unwrap()).unwrap();
    let labels = parse_manifest(&manifest).unwrap();
    let tmp = tempfile::tempdir_in(std::env::var_os("IVF_TMP").unwrap()).unwrap();
    let path = tmp.path().join("copy.db");
    let wal = run.join("dupesift.db-wal");
    assert!(!wal.try_exists().unwrap() || wal.metadata().unwrap().len() == 0);
    std::fs::copy(run.join("dupesift.db"), &path).unwrap();
    let db = dupesift_db::open_file(&path).unwrap();
    let model = ModelManifest::resolve_in_dir(&run.join("precise-models")).unwrap();
    let projection = projection_for(&model).unwrap();
    let dims = model.manifest.output.dims;
    let model_id = &model.manifest.model_id;
    let repo = LearnedEmbeddingsRepo::new(db.conn());
    let ids: Vec<_> = repo
        .done_markers(model_id)
        .unwrap()
        .into_iter()
        .map(|m| m.file_id)
        .collect();
    let files = FilesRepo::new(db.conn()).list_active().unwrap();
    let mut samples = Vec::new();
    let mut tracks = Vec::new();
    for row in repo.get_vectors_by_ids(&ids, model_id).unwrap() {
        assert_eq!(row.dims as usize, dims);
        let file = files.iter().find(|f| f.id == row.file_id).unwrap();
        let name = std::path::Path::new(file.path.as_str())
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        let label = labels.iter().find(|l| l.file == name).unwrap().clone();
        tracks.push((row.file_id, changes::energy(&row.blob, dims, row.scale)));
        samples.push(Sample {
            id: row.file_id,
            primary: window_vectors(&row.blob, dims, row.scale, &projection),
            short: short_windows(&row.blob, dims, row.scale, &projection),
            label,
        });
    }
    assert_eq!(samples.len(), ids.len());
    assert!(samples.windows(2).all(|w| w[0].id < w[1].id));
    let split = samples.len() * 85 / 100;
    let windows = repo.window_count(model_id).unwrap();
    let out = projection.out_dims(dims);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(6)
        .build()
        .unwrap();
    pool.install(move || {
        let routes = alternatives(&db, &samples, split, out, windows, &tracks);
        measure(
            &samples,
            split,
            out,
            choose_backend(windows),
            false,
            &routes,
        );
        measure(&samples, split, out, Backend::Ivf, false, &routes);
        measure(&samples, split, out, Backend::Ivf, true, &routes);
        if std::env::var_os("IVF_SCALE").is_some() {
            scaling();
        }
    });
}
