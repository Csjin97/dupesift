//! 쌍 내부 오프-대각선 대조(intra-pair off-diagonal contrast) 오프라인 프로브.
//! 사용법: `pair_contrast_probe <db_path> <pairs.tsv> <out.tsv>`
//!
//! `pairs.tsv`는 `a<TAB>b<TAB>label` 행(파일 이름은 DB 경로의 파일 이름)이다. 각 쌍의 부분 지문
//! (없으면 Tier-2) 장면 pHash로 가장 많은 표를 받은 시차 Δ*를 찾고, 짧은 쪽 장면마다
//! - 정렬 거리 `on`: |Δ-Δ*| <= 1.5 s 안의 최소 거리
//! - 배경 바닥 `offmin`: |Δ-Δ*| > 10 s 의 최소 거리
//!
//! 를 구해 중앙값과 `on < offmin`인 장면 비율을 낸다. 같은 배경만 공유하는 쌍은 어긋난 시차에서도
//! 거리가 정렬 거리만큼 가까워 대조가 작다는 가설을 재기 위한 도구다. 지문·DB는 바꾸지 않는다.
//! 거리는 `full`(정면끼리)과 `views`(크롭·미러 뷰 조합의 최소) 두 가지로 낸다.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;

use dupesift_core::types::FileId;
use dupesift_db::open_file;
use dupesift_db::repo::{FilesRepo, FingerprintsRepo};
use dupesift_fingerprint::format::decode_tier2_with_views;

/// Δ* 투표에 쓰는 장면 거리 상한.
const VOTE_DISTANCE: u32 = 8;
/// 정렬 대각선 허용 폭(ms). 1 fps 표본 위상 차이를 흡수한다.
const ON_WINDOW_MS: i64 = 1_500;
/// 이보다 시차가 벌어진 장면 쌍만 배경 바닥으로 본다(ms).
const OFF_MARGIN_MS: i64 = 10_000;

struct Scene {
    t: i64,
    /// full, crop85, crop70, mirror full, mirror crop85, mirror crop70 (0 = 없음)
    views: [u64; 6],
}

fn load(blob: &[u8]) -> Option<Vec<Scene>> {
    let (fp, crops, mirrors) = decode_tier2_with_views(blob).ok()?;
    Some(
        fp.scenes
            .iter()
            .enumerate()
            .filter(|(_, s)| s.phash != 0)
            .map(|(i, s)| {
                let c = crops.get(i).copied().unwrap_or([0, 0]);
                let m = mirrors.get(i).copied().unwrap_or([0, 0, 0]);
                Scene {
                    t: i64::try_from(s.timestamp_ms).unwrap_or(i64::MAX),
                    views: [s.phash, c[0], c[1], m[0], m[1], m[2]],
                }
            })
            .collect(),
    )
}

fn hd(x: u64, y: u64) -> u32 {
    if x == 0 || y == 0 {
        64
    } else {
        (x ^ y).count_ones()
    }
}

fn dist(a: &Scene, b: &Scene, views: bool) -> u32 {
    let mut d = hd(a.views[0], b.views[0]);
    if views {
        for k in 1..6 {
            d = d
                .min(hd(a.views[0], b.views[k]))
                .min(hd(a.views[k], b.views[0]));
        }
    }
    d
}

#[allow(clippy::cast_precision_loss)]
fn median(v: &mut [u32]) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_unstable();
    let n = v.len();
    if n % 2 == 1 {
        f64::from(v[n / 2])
    } else {
        f64::from(v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

/// 한 거리 정의로 낸 쌍 지표: (Δ* ms, 표, on 중앙값, offmin 중앙값, on<offmin 비율, 비교 장면 수)
#[allow(clippy::cast_precision_loss)]
fn contrast(a: &[Scene], b: &[Scene], views: bool) -> String {
    let mut votes: HashMap<i64, u32> = HashMap::new();
    let mut d = vec![0u32; a.len() * b.len()];
    for (i, sa) in a.iter().enumerate() {
        for (j, sb) in b.iter().enumerate() {
            let v = dist(sa, sb, views);
            d[i * b.len() + j] = v;
            if v <= VOTE_DISTANCE {
                let bin = (sb.t - sa.t + 500).div_euclid(1_000);
                *votes.entry(bin).or_default() += 1;
            }
        }
    }
    let best = votes
        .keys()
        .map(|&k| {
            let s = (k - 1..=k + 1)
                .map(|x| votes.get(&x).copied().unwrap_or(0))
                .sum::<u32>();
            (s, -k.abs(), k)
        })
        .max();
    let Some((score, _, bin)) = best else {
        return "NA\t0\tNA\tNA\tNA\t0".to_string();
    };
    let delta = bin * 1_000;
    let (mut ons, mut offs) = (Vec::new(), Vec::new());
    let mut wins = 0usize;
    for (i, sa) in a.iter().enumerate() {
        let mut on = u32::MAX;
        let mut off = u32::MAX;
        for (j, sb) in b.iter().enumerate() {
            let gap = (sb.t - sa.t - delta).abs();
            let v = d[i * b.len() + j];
            if gap <= ON_WINDOW_MS {
                on = on.min(v);
            } else if gap > OFF_MARGIN_MS {
                off = off.min(v);
            }
        }
        if on != u32::MAX && off != u32::MAX {
            ons.push(on);
            offs.push(off);
            if on < off {
                wins += 1;
            }
        }
    }
    let n = ons.len();
    let win = if n == 0 {
        f64::NAN
    } else {
        wins as f64 / n as f64
    };
    format!(
        "{delta}\t{score}\t{:.1}\t{:.1}\t{win:.3}\t{n}",
        median(&mut ons),
        median(&mut offs)
    )
}

fn run(db_path: &Path, pairs_path: &Path, out_path: &Path) -> Result<(), String> {
    let db = open_file(db_path).map_err(|e| e.to_string())?;
    let mut names: HashMap<String, FileId> = HashMap::new();
    for f in FilesRepo::new(db.conn())
        .list_active()
        .map_err(|e| e.to_string())?
    {
        let name = Path::new(f.path.as_str())
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if names.insert(name.clone(), f.id).is_some() {
            eprintln!("warning: duplicate file name {name}");
        }
    }
    let repo = FingerprintsRepo::new(db.conn());
    let mut scenes: HashMap<FileId, (Vec<Scene>, &str)> = HashMap::new();
    for (id, blob) in repo.list_active_tier2().map_err(|e| e.to_string())? {
        if let Some(s) = load(&blob) {
            scenes.insert(id, (s, "tier2"));
        }
    }
    for (id, blob) in repo.list_active_partial().map_err(|e| e.to_string())? {
        if let Some(s) = load(&blob) {
            scenes.insert(id, (s, "partial"));
        }
    }

    let text = std::fs::read_to_string(pairs_path).map_err(|e| e.to_string())?;
    let mut out = String::from(
        "a\tb\tlabel\tsrc\tn_a\tn_b\t\
         full_delta_ms\tfull_votes\tfull_on\tfull_offmin\tfull_win\tfull_n\t\
         views_delta_ms\tviews_votes\tviews_on\tviews_offmin\tviews_win\tviews_n\n",
    );
    let mut missing = 0usize;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let cols: Vec<&str> = line.split('\t').collect();
        let [a, b, label, ..] = cols.as_slice() else {
            return Err(format!("bad pairs row: {line}"));
        };
        let (Some(sa), Some(sb)) = (
            names.get(*a).and_then(|id| scenes.get(id)),
            names.get(*b).and_then(|id| scenes.get(id)),
        ) else {
            missing += 1;
            continue;
        };
        // 짧은 쪽(클립)을 기준으로 장면마다 정렬·배경 거리를 잰다.
        let (clip, source) = if sa.0.len() <= sb.0.len() {
            (sa, sb)
        } else {
            (sb, sa)
        };
        let src = if sa.1 == "partial" && sb.1 == "partial" {
            "partial"
        } else {
            "mixed"
        };
        writeln!(
            out,
            "{a}\t{b}\t{label}\t{src}\t{}\t{}\t{}\t{}",
            clip.0.len(),
            source.0.len(),
            contrast(&clip.0, &source.0, false),
            contrast(&clip.0, &source.0, true)
        )
        .map_err(|e| e.to_string())?;
    }
    std::fs::write(out_path, out).map_err(|e| e.to_string())?;
    eprintln!("pairs missing fingerprints: {missing}");
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("usage: pair_contrast_probe <db_path> <pairs.tsv> <out.tsv>");
        return ExitCode::from(2);
    }
    match run(
        Path::new(&args[1]),
        Path::new(&args[2]),
        Path::new(&args[3]),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
