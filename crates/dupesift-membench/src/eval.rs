//! 합성 평가 코퍼스의 정답(manifest)과 판정 결과 비교.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use serde::{Deserialize, Serialize};

pub mod hard_neg;
pub mod mixed_aspect;
pub mod real;
pub mod series;

use dupesift_db::Database;
use dupesift_db::repo::{
    DuplicateGroup, DuplicateGroupsRepo, FilesRepo, ProgressRepo, ProgressTotals, RegroupQueueRepo,
    SimilarityEdgesRepo, TrustLevel,
};

/// 채점에 필요한 DB 상태: 활성 파일 id→파일명과 중복 그룹이 만든 예측 쌍, 그리고 DB 색인 메타데이터.
pub struct DbSnapshot {
    pub names: HashMap<i64, String>,
    pub predicted: Vec<Prediction>,
    pub metadata: BTreeMap<String, String>,
    pub binary_id: String,
}

fn current_binary_id() -> String {
    if let Ok(exe) = std::env::current_exe()
        && let Ok(hash) = dupesift_fingerprint::hash_file(&exe)
    {
        return format!("exe-blake3:{}", &hash.to_hex()[..16]);
    }
    format!("dupesift-pkg:v{}", env!("CARGO_PKG_VERSION"))
}

fn kind_of(group: &DuplicateGroup) -> Kind {
    match group.trust_level {
        TrustLevel::Exact => Kind::Exact,
        TrustLevel::VeryLikely if group.non_transitive => Kind::Whole,
        TrustLevel::VeryLikely => Kind::Near,
        TrustLevel::Possible => Kind::Partial,
    }
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[must_use]
pub fn file_stem(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn load_db_with_name_fn<F>(db: &Database, name_fn: F) -> Result<DbSnapshot, String>
where
    F: Fn(&str) -> String,
{
    let regroup_rows = RegroupQueueRepo::new(db.conn())
        .len()
        .map_err(|e| e.to_string())?;
    let totals = ProgressRepo::new(db.conn())
        .totals()
        .map_err(|e| e.to_string())?;
    let reasons = incomplete_reasons(regroup_rows, &totals);
    if !reasons.is_empty() {
        return Err(format!(
            "인덱싱·매칭이 끝나지 않은 DB라 채점하지 않음: {}",
            reasons.join(", ")
        ));
    }
    let names: HashMap<i64, String> = FilesRepo::new(db.conn())
        .list_active()
        .map_err(|e| e.to_string())?
        .iter()
        .map(|f| (f.id.0, name_fn(f.path.as_str())))
        .collect();
    let mut predicted = Vec::new();
    let groups = DuplicateGroupsRepo::new(db.conn())
        .list_all_with_members()
        .map_err(|e| e.to_string())?;
    // The UI hides a group by default when every edge carries the intro/outro tag; score it as found
    // but count it so a tag that hides real copies shows up.
    let group_ids: Vec<i64> = groups.iter().map(|(g, _)| g.id).collect();
    let all_tagged = SimilarityEdgesRepo::new(db.conn())
        .all_tagged_intro_outro(&group_ids)
        .map_err(|e| e.to_string())?;
    for (group, members) in &groups {
        let kind = kind_of(group);
        let intro_outro = all_tagged.get(&group.id).copied().unwrap_or(false);
        // 삭제된 파일은 화면에 보이지 않으므로 채점에서도 뺀다.
        let members: Vec<&String> = members.iter().filter_map(|id| names.get(&id.0)).collect();
        for (i, a) in members.iter().enumerate() {
            for b in &members[i + 1..] {
                predicted.push(Prediction {
                    kind,
                    a: (*a).clone(),
                    b: (*b).clone(),
                    intro_outro,
                });
            }
        }
    }
    let mut metadata = BTreeMap::new();
    if let Ok(mut stmt) = db.conn().prepare("SELECT key, value FROM system_metadata")
        && let Ok(rows) = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
    {
        for r in rows.flatten() {
            metadata.insert(r.0, r.1);
        }
    }
    let binary_id = current_binary_id();
    Ok(DbSnapshot {
        names,
        predicted,
        metadata,
        binary_id,
    })
}

/// 인덱싱·매칭이 끝난 DB에서 채점용 상태를 읽는다. 파일명은 basename만 쓰므로 코퍼스는 평면 폴더여야 한다.
///
/// # Errors
///
/// DB 조회가 실패하거나 아직 끝나지 않은 인덱싱·매칭 작업이 남아 있으면 사유를 반환한다.
pub fn load_db(db: &Database) -> Result<DbSnapshot, String> {
    load_db_with_name_fn(db, file_name)
}

/// 인덱싱·매칭이 끝난 DB에서 채점용 상태를 파일 stem 기준으로 읽는다. (VCSL/FIVR 등 실데이터 평가용)
///
/// # Errors
///
/// DB 조회가 실패하거나 아직 끝나지 않은 인덱싱·매칭 작업이 남아 있으면 사유를 반환한다.
pub fn load_db_with_stem(db: &Database) -> Result<DbSnapshot, String> {
    load_db_with_name_fn(db, file_stem)
}

/// 인덱싱·매칭이 끝나지 않은 DB를 채점하지 않도록 남은 작업을 사유로 돌려준다.
#[must_use]
pub fn incomplete_reasons(regroup_rows: u64, totals: &ProgressTotals) -> Vec<String> {
    let mut reasons = Vec::new();
    if regroup_rows > 0 {
        reasons.push(format!("매칭 대기 파일 {regroup_rows}개 (regroup_queue)"));
    }
    let queued = totals.pending + totals.running;
    if queued > 0 {
        reasons.push(format!("인덱싱 대기·실행 작업 {queued}개"));
    }
    let partial = totals.partial_pending + totals.partial_running;
    if partial > 0 {
        reasons.push(format!("부분 클립 대기·실행 작업 {partial}개"));
    }
    reasons
}

/// 원본 영상의 한 구간(ms).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub source: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// 코퍼스 파일 하나가 담은 메타데이터(유형·원본ID)와 원본 구간들.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub file: String,
    pub item_type: String,
    pub source_id: String,
    pub hard: bool,
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Relation {
    Dup,
    Clip,
    None,
    Ignore,
}

const MIN_CLIP_OVERLAP_MS: u64 = 10_000;

impl Entry {
    #[must_use]
    pub fn new(
        file: impl Into<String>,
        item_type: impl Into<String>,
        source_id: impl Into<String>,
        hard: bool,
        segments: Vec<Segment>,
    ) -> Self {
        Self {
            file: file.into(),
            item_type: item_type.into(),
            source_id: source_id.into(),
            hard,
            segments,
        }
    }

    fn len_ms(&self) -> u64 {
        self.segments.iter().map(|s| s.end_ms - s.start_ms).sum()
    }
}

fn overlap_ms(a: &Entry, b: &Entry) -> u64 {
    overlap_ms_where(a, b, |_| true)
}

fn overlap_ms_where(a: &Entry, b: &Entry, keep: impl Fn(&str) -> bool) -> u64 {
    let mut total = 0;
    for x in &a.segments {
        for y in &b.segments {
            if x.source == y.source && keep(&x.source) {
                total += x
                    .end_ms
                    .min(y.end_ms)
                    .saturating_sub(x.start_ms.max(y.start_ms));
            }
        }
    }
    total
}

/// 인트로·아웃트로 소재의 원본 ID 접두사. 생성기는 회차들이 공유하는 오프닝·엔딩 소재를 이 접두사가 붙은
/// 원본 ID로 적는다. 구조(앞·뒤 위치)만으로는 두 영상의 앞부분을 이어 붙인 편집본(실제 부분 사본)과
/// 회차 간 인트로 공유를 가를 수 없어서, 정답은 소재 표시로 정한다.
pub const INTRO_SOURCE_PREFIX: &str = "series_intro_";
/// 인트로·아웃트로 공유로 보려면 양쪽 모두 겹치지 않은 내용이 이만큼(시간·비율 모두) 남아야 한다.
/// 오프닝만 잘라 낸 파일처럼 남는 내용이 없으면 인트로 소재의 사본이다.
const INTRO_MIN_BODY_MS: u64 = 10_000;
const INTRO_MIN_BODY_PCT: u64 = 20;

/// 두 파일의 겹침이 모두 인트로·아웃트로 소재이고 양쪽 모두 겹치지 않은 본편이 충분한지.
fn shares_only_intro_outro(a: &Entry, b: &Entry, overlap: u64) -> bool {
    let non_intro = overlap_ms_where(a, b, |src| !src.starts_with(INTRO_SOURCE_PREFIX));
    if non_intro > 0 {
        return false;
    }
    let body = |len: u64| {
        let rest = len.saturating_sub(overlap);
        rest >= INTRO_MIN_BODY_MS && rest * 100 >= len * INTRO_MIN_BODY_PCT
    };
    body(a.len_ms()) && body(b.len_ms())
}

/// 두 코퍼스 파일의 정답 관계.
///
/// 겹침이 양쪽 길이의 90% 이상이면 `Dup`, 10초 이상이면서 짧은 쪽의 50% 이상이면 `Clip`,
/// 10초 이상 겹치면서 짧은 쪽의 40% 이상 60% 미만인 경계 구간은 `Ignore`로 채점에서 뺀다.
/// 그보다 작은 겹침(짧은 공통 인트로 등)은 `None`이다. `hard` 파일이 끼면 겹침이 있을 때 `Ignore`.
/// 겹침이 모두 인트로·아웃트로 소재(`INTRO_SOURCE_PREFIX`)이고 양쪽에 다른 본편이 남으면 비율과 관계없이 `None`이다.
#[must_use]
pub fn relation(a: &Entry, b: &Entry) -> Relation {
    let ov = overlap_ms(a, b);
    if a.hard || b.hard {
        return if ov == 0 {
            Relation::None
        } else {
            Relation::Ignore
        };
    }
    let (la, lb) = (a.len_ms(), b.len_ms());
    if ov == 0 || shares_only_intro_outro(a, b, ov) {
        Relation::None
    } else if ov * 10 >= la * 9 && ov * 10 >= lb * 9 {
        Relation::Dup
    } else if ov >= MIN_CLIP_OVERLAP_MS && ov * 5 >= la.min(lb) * 2 && ov * 5 < la.min(lb) * 3 {
        Relation::Ignore
    } else if ov >= MIN_CLIP_OVERLAP_MS && ov * 2 >= la.min(lb) {
        Relation::Clip
    } else {
        Relation::None
    }
}

/// manifest 한 줄: `파일명<TAB>유형<TAB>원본ID<TAB>hard|-<TAB>source:start-end[,source:start-end...]`
#[must_use]
pub fn format_entry(entry: &Entry) -> String {
    let segments: Vec<String> = entry
        .segments
        .iter()
        .map(|s| format!("{}:{}-{}", s.source, s.start_ms, s.end_ms))
        .collect();
    let flag = if entry.hard { "hard" } else { "-" };
    let item_type = if entry.item_type.is_empty() {
        "-"
    } else {
        &entry.item_type
    };
    let source_id = if entry.source_id.is_empty() {
        "-"
    } else {
        &entry.source_id
    };
    format!(
        "{}\t{item_type}\t{source_id}\t{flag}\t{}",
        entry.file,
        segments.join(",")
    )
}

/// manifest 전체를 읽는다. 빈 줄은 건너뛴다.
///
/// # Errors
///
/// 형식이 맞지 않는 줄이 있으면 그 줄 번호와 내용을 담은 메시지를 반환한다.
pub fn parse_manifest(text: &str) -> Result<Vec<Entry>, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .enumerate()
        .map(|(i, line)| {
            parse_line(line).ok_or_else(|| format!("manifest {}행 형식 오류: {line}", i + 1))
        })
        .collect()
}

fn parse_segments(s: &str) -> Option<Vec<Segment>> {
    let segments = s
        .split(',')
        .map(|seg_str| {
            let (source, range) = seg_str.rsplit_once(':')?;
            let (start, end) = range.split_once('-')?;
            let (start_ms, end_ms) = (start.parse().ok()?, end.parse().ok()?);
            (start_ms < end_ms).then(|| Segment {
                source: source.to_owned(),
                start_ms,
                end_ms,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    if segments.is_empty() {
        None
    } else {
        Some(segments)
    }
}

fn parse_line(line: &str) -> Option<Entry> {
    let cols: Vec<&str> = line.split('\t').collect();
    if cols.len() == 5 {
        if cols[3] == "hard" || cols[3] == "-" {
            let file = cols[0].to_owned();
            let item_type = cols[1].to_owned();
            let source_id = cols[2].to_owned();
            let hard = cols[3] == "hard";
            let segments = parse_segments(cols[4])?;
            Some(Entry {
                file,
                item_type,
                source_id,
                hard,
                segments,
            })
        } else if cols[1] == "hard" || cols[1] == "-" {
            let file = cols[0].to_owned();
            let hard = cols[1] == "hard";
            let item_type = cols[2].to_owned();
            let source_id = cols[3].to_owned();
            let segments = parse_segments(cols[4])?;
            Some(Entry {
                file,
                item_type,
                source_id,
                hard,
                segments,
            })
        } else {
            None
        }
    } else if cols.len() == 3 {
        let file = cols[0].to_owned();
        let hard = match cols[1] {
            "hard" => true,
            "-" => false,
            _ => return None,
        };
        let segments = parse_segments(cols[2])?;
        let source_id = segments
            .first()
            .map(|s| s.source.clone())
            .unwrap_or_default();
        Some(Entry {
            file,
            item_type: String::new(),
            source_id,
            hard,
            segments,
        })
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Kind {
    Exact,
    Near,
    Whole,
    Partial,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prediction {
    pub kind: Kind,
    pub a: String,
    pub b: String,
    /// The group is hidden by default as a shared intro/outro (every edge tagged).
    pub intro_outro: bool,
}

/// Count repeated material once per source, independent of playback order.
/// Adjacency is independent: another pair of shots may also overlap.
fn shared_footage(a: &Entry, b: &Entry) -> (u64, bool) {
    let mut intersections = Vec::new();
    let mut adjacent = false;
    for x in &a.segments {
        for y in b.segments.iter().filter(|y| y.source == x.source) {
            let start = x.start_ms.max(y.start_ms);
            let end = x.end_ms.min(y.end_ms);
            if start < end {
                intersections.push((x.source.as_str(), start, end));
            } else {
                adjacent |= start - end <= 30_000;
            }
        }
    }
    intersections.sort_unstable();
    let mut previous = None;
    let mut covered = 0;
    let mut total = 0;
    for (source, start, end) in intersections {
        if previous != Some(source) {
            previous = Some(source);
            covered = 0;
        }
        total += end.saturating_sub(start.max(covered));
        covered = covered.max(end);
    }
    (total, adjacent)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegativePair {
    pub kind: Kind,
    pub a: String,
    pub b: String,
    pub shared_ms: u64,
    pub adjacent: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KindStats {
    pub predicted: usize,
    pub true_pos: usize,
    pub ignored: usize,
    pub short_shared: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TypeStats {
    pub recall_found: usize,
    pub recall_direct: usize,
    pub recall_total: usize,
    pub false_pos: usize,
    pub negative_total: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SplitMetrics {
    pub dup_found: usize,
    pub dup_total: usize,
    pub clip_found: usize,
    pub clip_total: usize,
    pub false_pos: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceMetrics {
    pub dup_found: usize,
    pub dup_total: usize,
    pub clip_found: usize,
    pub clip_total: usize,
    pub false_pos: usize,
}

#[derive(Debug, Default)]
pub struct Report {
    pub per_kind: BTreeMap<Kind, KindStats>,
    pub per_type: BTreeMap<String, TypeStats>,
    pub per_split: BTreeMap<String, SplitMetrics>,
    pub per_fold: Vec<SplitMetrics>,
    pub worst_fold: Option<(usize, SplitMetrics)>,
    pub per_source: BTreeMap<String, SourceMetrics>,
    pub db_metadata: BTreeMap<String, String>,
    pub binary_id: String,
    /// Manifest pairs excluded by the overlap boundary band, independent of predictions.
    pub boundary_ignored: usize,
    /// Predicted pairs the UI hides by default as a shared intro/outro: (true copies hidden, false
    /// positives hidden). Recall counts them as found.
    pub intro_outro_hidden: (usize, usize),
    /// (찾은 수, 전체 수)
    pub dup_recall: (usize, usize),
    pub clip_recall: (usize, usize),
    /// 완전 중복(Exact) 묶음을 거치지 않고 그 쌍 자체가 그룹에 있었던 수
    pub dup_recall_direct: usize,
    pub clip_recall_direct: usize,
    /// 놓친 `Dup` 쌍(파일 a, 파일 b), a < b
    pub missed_dups: Vec<(String, String)>,
    /// Negative predictions with no common source interval.
    pub false_positives: Vec<NegativePair>,
    /// Negative predictions with shared material, including intro-only matches.
    pub short_shared: Vec<NegativePair>,
    /// 그룹에 있으나 manifest에 없는 파일
    pub unknown: Vec<String>,
    /// manifest에 있으나 DB에 인덱싱되지 않은 파일
    pub missing: Vec<String>,
}

impl Report {
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.unknown.is_empty()
    }
}

/// Exact 쌍으로 이어진 파일 묶음(union-find). 묶음 대표는 가장 작은 이름이다.
#[derive(Default)]
struct Classes(HashMap<String, String>);

impl Classes {
    fn find(&self, name: &str) -> String {
        let mut cur = name;
        while let Some(parent) = self.0.get(cur) {
            cur = parent;
        }
        cur.to_owned()
    }

    fn union(&mut self, a: &str, b: &str) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            let (root, child) = if ra < rb { (ra, rb) } else { (rb, ra) };
            self.0.insert(child, root);
        }
    }
}

#[must_use]
pub fn ordered(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_owned(), b.to_owned())
    } else {
        (b.to_owned(), a.to_owned())
    }
}

/// 두 식별자를 사전순으로 정렬한 고유 쌍 키.
#[must_use]
pub fn canonical_pair(a: &str, b: &str) -> (String, String) {
    ordered(a, b)
}

/// Predicted relations keyed by file names for real-dataset scoring.
#[must_use]
pub fn prediction_pairs(predicted: &[Prediction]) -> HashMap<(String, String), Kind> {
    let mut exact = Classes::default();
    for p in predicted.iter().filter(|p| p.kind == Kind::Exact) {
        exact.union(&p.a, &p.b);
    }
    let mut members: HashMap<String, BTreeSet<&str>> = HashMap::new();
    for p in predicted {
        for name in [&p.a, &p.b] {
            members.entry(exact.find(name)).or_default().insert(name);
        }
    }
    let mut pairs = HashMap::new();
    for p in predicted {
        for a in &members[&exact.find(&p.a)] {
            for b in &members[&exact.find(&p.b)] {
                if a != b {
                    pairs
                        .entry(ordered(a, b))
                        .and_modify(|kind: &mut Kind| *kind = (*kind).min(p.kind))
                        .or_insert(p.kind);
                }
            }
        }
    }
    pairs
}

const SYNTHETIC_SPLITS_JSON: &str = include_str!("../splits/synthetic_splits.json");

#[derive(Deserialize)]
struct SplitsFile {
    dev_sources: Vec<String>,
    holdout_sources: Vec<String>,
    folds: Vec<FoldEntry>,
}

#[derive(Deserialize)]
struct FoldEntry {
    val_sources: Vec<String>,
}

fn pair_type(ea: &Entry, eb: &Entry) -> String {
    if ea.item_type == eb.item_type && !ea.item_type.is_empty() && ea.item_type != "-" {
        ea.item_type.clone()
    } else if ea.item_type == "source" && !eb.item_type.is_empty() && eb.item_type != "-" {
        eb.item_type.clone()
    } else if !ea.item_type.is_empty()
        && ea.item_type != "-"
        && (eb.item_type == "source" || ea.item_type != "source")
    {
        ea.item_type.clone()
    } else if !eb.item_type.is_empty() && eb.item_type != "-" && eb.item_type != "source" {
        eb.item_type.clone()
    } else if ea.item_type == "source" && eb.item_type == "source" {
        "source".to_string()
    } else {
        "-".to_string()
    }
}

/// 예측 쌍을 정답과 비교한다. 같은 유형 안에서 같은 쌍은 한 번만 센다.
#[must_use]
pub fn score(entries: &[Entry], indexed: &[String], predicted: &[Prediction]) -> Report {
    score_with_snapshot(entries, indexed, predicted, &BTreeMap::new(), "")
}

/// DB 메타데이터 및 바이너리 식별자를 포함하여 정답과 비교 채점한다.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn score_with_snapshot(
    entries: &[Entry],
    indexed: &[String],
    predicted: &[Prediction],
    db_metadata: &BTreeMap<String, String>,
    binary_id: &str,
) -> Report {
    let by_name: HashMap<&str, &Entry> = entries.iter().map(|e| (e.file.as_str(), e)).collect();
    let mut report = Report {
        db_metadata: db_metadata.clone(),
        binary_id: binary_id.to_owned(),
        ..Default::default()
    };

    let splits: Option<SplitsFile> = serde_json::from_str(SYNTHETIC_SPLITS_JSON).ok();
    let dev_set: BTreeSet<String> = splits
        .as_ref()
        .map(|s| s.dev_sources.iter().cloned().collect())
        .unwrap_or_default();
    let holdout_set: BTreeSet<String> = splits
        .as_ref()
        .map(|s| s.holdout_sources.iter().cloned().collect())
        .unwrap_or_default();
    let fold_val_sets: Vec<BTreeSet<String>> = splits
        .as_ref()
        .map(|s| {
            s.folds
                .iter()
                .map(|f| f.val_sources.iter().cloned().collect())
                .collect()
        })
        .unwrap_or_default();
    let mut fold_metrics: Vec<SplitMetrics> = vec![SplitMetrics::default(); fold_val_sets.len()];

    let mut unknown = BTreeSet::new();
    let mut seen: BTreeSet<(Kind, String, String)> = BTreeSet::new();
    let mut detected: BTreeSet<(String, String)> = BTreeSet::new();
    let mut exact = Classes::default();

    for p in predicted {
        let (a, b) = ordered(&p.a, &p.b);
        if a == b || !seen.insert((p.kind, a.clone(), b.clone())) {
            continue;
        }
        let (Some(ea), Some(eb)) = (by_name.get(a.as_str()), by_name.get(b.as_str())) else {
            for name in [&a, &b] {
                if !by_name.contains_key(name.as_str()) {
                    unknown.insert(name.clone());
                }
            }
            continue;
        };
        if p.kind == Kind::Exact {
            exact.union(&a, &b);
        }
        detected.insert((a.clone(), b.clone()));
        let rel = relation(ea, eb);
        let stats = report.per_kind.entry(p.kind).or_default();
        stats.predicted += 1;
        match rel {
            Relation::Dup | Relation::Clip => {
                stats.true_pos += 1;
                report.intro_outro_hidden.0 += usize::from(p.intro_outro);
            }
            Relation::Ignore => stats.ignored += 1,
            Relation::None => {
                let (shared_ms, adjacent) = shared_footage(ea, eb);
                let pair = NegativePair {
                    kind: p.kind,
                    a,
                    b,
                    shared_ms,
                    adjacent,
                };
                if shared_ms > 0 {
                    stats.short_shared += 1;
                    report.short_shared.push(pair);
                    continue;
                }
                report.intro_outro_hidden.1 += usize::from(p.intro_outro);
                report.false_positives.push(pair);
                let t = pair_type(ea, eb);
                if !t.ends_with("_neg") {
                    report.per_type.entry(t).or_default().false_pos += 1;
                }

                if !ea.source_id.is_empty() && ea.source_id != "-" {
                    report
                        .per_source
                        .entry(ea.source_id.clone())
                        .or_default()
                        .false_pos += 1;
                }
                if !eb.source_id.is_empty() && eb.source_id != "-" && eb.source_id != ea.source_id {
                    report
                        .per_source
                        .entry(eb.source_id.clone())
                        .or_default()
                        .false_pos += 1;
                }

                if dev_set.contains(&ea.source_id) && dev_set.contains(&eb.source_id) {
                    report
                        .per_split
                        .entry("Dev".to_string())
                        .or_default()
                        .false_pos += 1;
                } else if holdout_set.contains(&ea.source_id) && holdout_set.contains(&eb.source_id)
                {
                    report
                        .per_split
                        .entry("Holdout".to_string())
                        .or_default()
                        .false_pos += 1;
                }

                for (f_idx, f_val) in fold_val_sets.iter().enumerate() {
                    if f_val.contains(&ea.source_id) || f_val.contains(&eb.source_id) {
                        fold_metrics[f_idx].false_pos += 1;
                    }
                }
            }
        }
    }
    // 바이트가 같은 파일(Exact 그룹)은 한 파일로 본다. 부분 지문은 그중 한 파일만 만들고 UI도 같은
    // 묶음으로 보여 주므로, 원본의 쌍둥이와 클립의 관계는 원본과 클립의 관계로 이미 드러난다.
    let detected_classes: BTreeSet<(String, String)> = detected
        .iter()
        .map(|(a, b)| ordered(&exact.find(a), &exact.find(b)))
        .collect();

    for (i, ea) in entries.iter().enumerate() {
        for eb in &entries[i + 1..] {
            let rel = relation(ea, eb);
            if rel == Relation::None {
                let is_same_neg = ea.item_type == eb.item_type && ea.item_type.ends_with("_neg");
                let is_neg_vs_source = (ea.item_type.ends_with("_neg") && eb.item_type == "source")
                    || (eb.item_type.ends_with("_neg") && ea.item_type == "source");
                if (is_same_neg || is_neg_vs_source) && overlap_ms(ea, eb) == 0 {
                    let neg_type = if ea.item_type.ends_with("_neg") {
                        &ea.item_type
                    } else {
                        &eb.item_type
                    };
                    let row = report.per_type.entry(neg_type.clone()).or_default();
                    row.negative_total += 1;
                    row.false_pos += usize::from(detected.contains(&ordered(&ea.file, &eb.file)));
                }
                continue;
            }
            let (is_dup, is_clip) = match rel {
                Relation::Dup => (true, false),
                Relation::Clip => (false, true),
                Relation::Ignore => {
                    report.boundary_ignored += usize::from(!ea.hard && !eb.hard);
                    continue;
                }
                Relation::None => unreachable!(),
            };

            let (slot, direct) = if is_dup {
                (&mut report.dup_recall, &mut report.dup_recall_direct)
            } else {
                (&mut report.clip_recall, &mut report.clip_recall_direct)
            };
            slot.1 += 1;

            let pair = ordered(&ea.file, &eb.file);
            let direct_hit = detected.contains(&pair);
            *direct += usize::from(direct_hit);
            let hit = direct_hit
                || detected_classes
                    .contains(&ordered(&exact.find(&ea.file), &exact.find(&eb.file)));

            if hit {
                slot.0 += 1;
            } else if is_dup {
                report.missed_dups.push(pair);
            }

            let t = pair_type(ea, eb);
            let t_stat = report.per_type.entry(t).or_default();
            t_stat.recall_total += 1;
            if direct_hit {
                t_stat.recall_direct += 1;
            }
            if hit {
                t_stat.recall_found += 1;
            }

            for src_id in [&ea.source_id, &eb.source_id] {
                if !src_id.is_empty() && *src_id != "-" {
                    let s_stat = report.per_source.entry((*src_id).clone()).or_default();
                    if is_dup {
                        s_stat.dup_total += 1;
                        if hit {
                            s_stat.dup_found += 1;
                        }
                    } else if is_clip {
                        s_stat.clip_total += 1;
                        if hit {
                            s_stat.clip_found += 1;
                        }
                    }
                }
            }

            if dev_set.contains(&ea.source_id) && dev_set.contains(&eb.source_id) {
                let dev_stat = report.per_split.entry("Dev".to_string()).or_default();
                if is_dup {
                    dev_stat.dup_total += 1;
                    if hit {
                        dev_stat.dup_found += 1;
                    }
                } else if is_clip {
                    dev_stat.clip_total += 1;
                    if hit {
                        dev_stat.clip_found += 1;
                    }
                }
            } else if holdout_set.contains(&ea.source_id) && holdout_set.contains(&eb.source_id) {
                let hold_stat = report.per_split.entry("Holdout".to_string()).or_default();
                if is_dup {
                    hold_stat.dup_total += 1;
                    if hit {
                        hold_stat.dup_found += 1;
                    }
                } else if is_clip {
                    hold_stat.clip_total += 1;
                    if hit {
                        hold_stat.clip_found += 1;
                    }
                }
            }

            for (f_idx, f_val) in fold_val_sets.iter().enumerate() {
                if f_val.contains(&ea.source_id) && f_val.contains(&eb.source_id) {
                    if is_dup {
                        fold_metrics[f_idx].dup_total += 1;
                        if hit {
                            fold_metrics[f_idx].dup_found += 1;
                        }
                    } else if is_clip {
                        fold_metrics[f_idx].clip_total += 1;
                        if hit {
                            fold_metrics[f_idx].clip_found += 1;
                        }
                    }
                }
            }
        }
    }

    let mut worst: Option<(usize, SplitMetrics)> = None;
    for (idx, fm) in fold_metrics.iter().enumerate() {
        if let Some((_, ref cur_w)) = worst {
            let cur_total = cur_w.dup_total + cur_w.clip_total;
            let cur_found = cur_w.dup_found + cur_w.clip_found;
            #[allow(clippy::cast_precision_loss)]
            let cur_rec = if cur_total > 0 {
                cur_found as f64 / cur_total as f64
            } else {
                1.0
            };

            let fm_total = fm.dup_total + fm.clip_total;
            let fm_found = fm.dup_found + fm.clip_found;
            #[allow(clippy::cast_precision_loss)]
            let fm_rec = if fm_total > 0 {
                fm_found as f64 / fm_total as f64
            } else {
                1.0
            };

            if fm.false_pos > cur_w.false_pos
                || (fm.false_pos == cur_w.false_pos && fm_rec < cur_rec)
            {
                worst = Some((idx, *fm));
            }
        } else {
            worst = Some((idx, *fm));
        }
    }
    report.per_fold = fold_metrics;
    report.worst_fold = worst;

    let indexed: BTreeSet<&str> = indexed.iter().map(String::as_str).collect();
    report.missing = entries
        .iter()
        .filter(|e| !indexed.contains(e.file.as_str()))
        .map(|e| e.file.clone())
        .collect();
    report.unknown = unknown.into_iter().collect();
    report
}

#[allow(clippy::cast_precision_loss)]
fn pct(num: usize, den: usize) -> String {
    if den == 0 {
        "-".to_owned()
    } else {
        format!("{:.1}%", num as f64 * 100.0 / den as f64)
    }
}

impl fmt::Display for Report {
    #[allow(clippy::too_many_lines)]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.binary_id.is_empty() || !self.db_metadata.is_empty() {
            writeln!(f, "== 측정 바이너리 및 DB 색인 ==")?;
            if !self.binary_id.is_empty() {
                writeln!(f, "바이너리 식별: {}", self.binary_id)?;
            }
            if !self.db_metadata.is_empty() {
                writeln!(f, "DB 색인 파라미터:")?;
                for (k, v) in &self.db_metadata {
                    if k.contains("index")
                        || k.contains("version")
                        || k == "target_os"
                        || k == "fingerprint_profile"
                    {
                        writeln!(f, "  {k} = {v}")?;
                    }
                }
            }
        }

        if !self.per_type.is_empty() {
            writeln!(f, "== 유형별 결과 (Per-Type) ==")?;
            for (t, s) in &self.per_type {
                if t.ends_with("_neg") {
                    writeln!(
                        f,
                        "{t:20}: 음성(Neg) {} FP / {}쌍 ({})",
                        s.false_pos,
                        s.negative_total,
                        pct(s.false_pos, s.negative_total)
                    )?;
                }
                if !t.ends_with("_neg") || s.recall_total > 0 {
                    writeln!(
                        f,
                        "{t:20}: recall {}/{} ({}) (쌍 자체 {}), 오탐 {}건",
                        s.recall_found,
                        s.recall_total,
                        pct(s.recall_found, s.recall_total),
                        s.recall_direct,
                        s.false_pos
                    )?;
                }
            }
        }

        if !self.per_split.is_empty() {
            writeln!(f, "== 분할별 결과 (Per-Split: Dev vs Holdout) ==")?;
            for (split_name, s) in &self.per_split {
                writeln!(
                    f,
                    "{split_name:8}: Dup recall {}/{} ({}), Clip recall {}/{} ({}), 오탐 {}건",
                    s.dup_found,
                    s.dup_total,
                    pct(s.dup_found, s.dup_total),
                    s.clip_found,
                    s.clip_total,
                    pct(s.clip_found, s.clip_total),
                    s.false_pos
                )?;
            }
        }

        if !self.per_fold.is_empty() {
            writeln!(f, "== 5-Fold 교차 검증 (Per-Fold) ==")?;
            for (idx, s) in self.per_fold.iter().enumerate() {
                writeln!(
                    f,
                    "Fold {idx} : Dup recall {}/{} ({}), Clip recall {}/{} ({}), 오탐 {}건",
                    s.dup_found,
                    s.dup_total,
                    pct(s.dup_found, s.dup_total),
                    s.clip_found,
                    s.clip_total,
                    pct(s.clip_found, s.clip_total),
                    s.false_pos
                )?;
            }
            if let Some((w_idx, ws)) = self.worst_fold {
                writeln!(
                    f,
                    "최악 폴드: Fold {w_idx} (Dup recall {}/{} ({}), Clip recall {}/{} ({}), 오탐 {}건)",
                    ws.dup_found,
                    ws.dup_total,
                    pct(ws.dup_found, ws.dup_total),
                    ws.clip_found,
                    ws.clip_total,
                    pct(ws.clip_found, ws.clip_total),
                    ws.false_pos
                )?;
            }
        }

        if !self.per_source.is_empty() {
            writeln!(f, "== 원본별 결과 (Per-Source) ==")?;
            for (src, s) in &self.per_source {
                writeln!(
                    f,
                    "{src}: Dup recall {}/{} ({}), Clip recall {}/{} ({}), 오탐 {}건",
                    s.dup_found,
                    s.dup_total,
                    pct(s.dup_found, s.dup_total),
                    s.clip_found,
                    s.clip_total,
                    pct(s.clip_found, s.clip_total),
                    s.false_pos
                )?;
            }
        }

        writeln!(f, "== 유형별 정밀도 ==")?;
        for (kind, s) in &self.per_kind {
            let judged = s.predicted - s.ignored - s.short_shared;
            writeln!(
                f,
                "{kind:?}: 예측 {} 쌍, 정탐 {}, 진짜 오탐 {}, 짧은 공유 {}, 제외 {}, 정밀도 {}",
                s.predicted,
                s.true_pos,
                judged - s.true_pos,
                s.short_shared,
                s.ignored,
                pct(s.true_pos, judged)
            )?;
        }
        writeln!(f, "경계 구간 채점 제외: {} 쌍", self.boundary_ignored)?;
        writeln!(
            f,
            "인트로·아웃트로로 숨김: 정답 {} 쌍, 오탐 {} 쌍",
            self.intro_outro_hidden.0, self.intro_outro_hidden.1
        )?;
        writeln!(f, "== recall ==")?;
        for (label, (found, total), direct) in [
            ("Dup", self.dup_recall, self.dup_recall_direct),
            ("Clip", self.clip_recall, self.clip_recall_direct),
        ] {
            writeln!(
                f,
                "{label}: {found}/{total} ({}), 쌍 자체 {direct} ({})",
                pct(found, total),
                pct(direct, total)
            )?;
        }
        let fp = self.false_positives.len();
        let shared = self.short_shared.len();
        writeln!(
            f,
            "== 진짜 오탐 {fp}건 / 짧은 공유 {shared}건 / 기존 오탐 {}건 ==",
            fp + shared
        )?;
        for (label, pairs) in [
            ("진짜 오탐", &self.false_positives),
            ("짧은 공유", &self.short_shared),
        ] {
            let adjacent = pairs.iter().filter(|p| p.adjacent).count();
            writeln!(
                f,
                "== {label} {}건 (같은 원본 30초 이내 인접 {adjacent}건) ==",
                pairs.len()
            )?;
            writeln!(f, "유형\t파일 A\t파일 B\t공유(ms)\t인접")?;
            for p in pairs {
                writeln!(
                    f,
                    "{:?}\t{}\t{}\t{}\t{}",
                    p.kind, p.a, p.b, p.shared_ms, p.adjacent
                )?;
            }
        }
        writeln!(f, "== 놓친 Dup {}건 ==", self.missed_dups.len())?;
        for (a, b) in &self.missed_dups {
            writeln!(f, "{a}	{b}")?;
        }
        writeln!(f, "== 인덱싱되지 않은 파일 {}개 ==", self.missing.len())?;
        for name in &self.missing {
            writeln!(f, "{name}")?;
        }
        if !self.unknown.is_empty() {
            writeln!(
                f,
                "== manifest에 없는 파일 {}개 (코퍼스 폴더를 비우고 다시 생성) ==",
                self.unknown.len()
            )?;
            for name in &self.unknown {
                writeln!(f, "{name}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(source: &str, start_ms: u64, end_ms: u64) -> Segment {
        Segment {
            source: source.to_owned(),
            start_ms,
            end_ms,
        }
    }

    fn entry(file: &str, hard: bool, segments: Vec<Segment>) -> Entry {
        let source_id = segments
            .first()
            .map(|s| s.source.clone())
            .unwrap_or_default();
        Entry {
            file: file.to_owned(),
            item_type: "reencode".to_owned(),
            source_id,
            hard,
            segments,
        }
    }

    fn pred(kind: Kind, a: &str, b: &str) -> Prediction {
        Prediction {
            kind,
            a: a.to_owned(),
            b: b.to_owned(),
            intro_outro: false,
        }
    }

    fn sample() -> Vec<Entry> {
        vec![
            entry("src", false, vec![seg("s", 0, 600_000)]),
            entry("dup", false, vec![seg("s", 0, 600_000)]),
            entry("clip", false, vec![seg("s", 60_000, 90_000)]),
            entry("other", false, vec![seg("t", 0, 600_000)]),
            entry("dark", true, vec![seg("s", 0, 600_000)]),
        ]
    }

    fn names(entries: &[Entry]) -> Vec<String> {
        entries.iter().map(|e| e.file.clone()).collect()
    }

    #[test]
    fn real_prediction_pairs_inherit_exact_twins_only() {
        let pairs = prediction_pairs(&[
            pred(Kind::Exact, "a", "a_twin"),
            pred(Kind::Exact, "a_twin", "a_third"),
            pred(Kind::Exact, "b", "b_twin"),
            pred(Kind::Partial, "a", "b"),
            pred(Kind::Near, "a", "c"),
        ]);
        assert_eq!(
            pairs.get(&ordered("a_third", "b_twin")),
            Some(&Kind::Partial)
        );
        assert_eq!(pairs.get(&ordered("a_twin", "c")), Some(&Kind::Near));
        assert!(!pairs.contains_key(&ordered("b", "c")));
    }

    #[test]
    fn negative_rate_counts_unique_pairs_in_the_denominator_population() {
        let mut entries = sample();
        entries[0].item_type = "source".into();
        entries[3].item_type = "audio_neg".into();
        entries[4] = entry("dark", true, vec![seg("third", 0, 600_000)]);
        entries[4].item_type = "background_neg".into();
        let report = score(
            &entries,
            &names(&entries),
            &[
                pred(Kind::Near, "src", "other"),
                pred(Kind::Partial, "src", "other"),
                pred(Kind::Near, "other", "dark"),
            ],
        );
        let row = &report.per_type["audio_neg"];
        assert_eq!((row.false_pos, row.negative_total), (1, 1));
        assert_eq!(report.per_type["background_neg"].false_pos, 0);
    }

    #[test]
    fn shared_footage_merges_repeats_and_tracks_adjacency_independently() {
        let a = entry(
            "a",
            false,
            vec![seg("s", 0, 6000), seg("s", 3000, 8000), seg("t", 0, 1000)],
        );
        let b = entry(
            "b",
            false,
            vec![seg("s", 0, 8000), seg("s", 8000, 9000), seg("t", 0, 1000)],
        );
        assert_eq!(shared_footage(&a, &b), (9000, true));
        assert_eq!(shared_footage(&b, &a), (9000, true));
    }

    #[test]
    fn score_separates_short_shares_and_adjacent_shots_without_changing_recall() {
        let entries = vec![
            entry("a", false, vec![seg("s", 0, 60_000)]),
            entry("b", false, vec![seg("t", 0, 60_000)]),
            entry("c", false, vec![seg("s", 54_000, 104_000)]),
            entry("d", false, vec![seg("s", 10_000, 30_000)]),
            entry("e", false, vec![seg("s", 90_000, 100_000)]),
            entry("f", false, vec![seg("s", 90_001, 100_001)]),
        ];
        let predictions = ["b", "c", "d", "e", "f"].map(|b| pred(Kind::Partial, "a", b));
        let report = score(&entries, &names(&entries), &predictions);
        assert_eq!(report.false_positives.len(), 3);
        assert_eq!(report.clip_recall.0, 1);
        let text = report.to_string();
        assert!(text.contains("진짜 오탐 3건 / 짧은 공유 1건 / 기존 오탐 4건"));
        assert!(text.contains("Partial\ta\tc\t6000\tfalse"));
        assert!(text.contains("Partial\ta\te\t0\ttrue"));
        assert!(text.contains("Partial\ta\tf\t0\tfalse"));
    }

    #[test]
    fn score_counts_true_and_false_positives_per_kind() {
        let entries = sample();
        let report = score(
            &entries,
            &names(&entries),
            &[
                pred(Kind::Near, "src", "dup"),
                pred(Kind::Near, "src", "other"),
            ],
        );
        let near = &report.per_kind[&Kind::Near];
        assert_eq!((near.predicted, near.true_pos, near.ignored), (2, 1, 0));
        assert_eq!(
            report.false_positives,
            vec![NegativePair {
                kind: Kind::Near,
                a: "other".to_owned(),
                b: "src".to_owned(),
                shared_ms: 0,
                adjacent: false
            }]
        );
    }

    #[test]
    fn score_dedupes_pairs_per_kind() {
        let entries = sample();
        let report = score(
            &entries,
            &names(&entries),
            &[
                pred(Kind::Partial, "src", "clip"),
                pred(Kind::Partial, "clip", "src"),
            ],
        );
        assert_eq!(report.per_kind[&Kind::Partial].predicted, 1);
    }

    #[test]
    fn score_ignores_hard_pairs() {
        let entries = sample();
        let report = score(
            &entries,
            &names(&entries),
            &[pred(Kind::Near, "src", "dark")],
        );
        let near = &report.per_kind[&Kind::Near];
        assert_eq!((near.predicted, near.true_pos, near.ignored), (1, 0, 1));
        assert!(report.false_positives.is_empty());
    }

    #[test]
    fn score_reports_boundary_exclusions_separately() {
        let entries = vec![
            entry("a", false, vec![seg("s", 0, 100_000)]),
            entry("b", false, vec![seg("s", 55_000, 155_000)]),
            entry("dark", true, vec![seg("s", 0, 100_000)]),
        ];
        let report = score(
            &entries,
            &names(&entries),
            &[
                pred(Kind::Partial, "a", "b"),
                pred(Kind::Partial, "a", "dark"),
            ],
        );
        assert_eq!(report.per_kind[&Kind::Partial].ignored, 2);
        assert!(report.false_positives.is_empty());
        assert_eq!(report.clip_recall, (0, 0));
        assert!(report.to_string().contains("경계 구간 채점 제외: 1 쌍"));
    }

    #[test]
    fn score_measures_recall_by_relation() {
        let entries = sample();
        let report = score(
            &entries,
            &names(&entries),
            &[pred(Kind::Near, "src", "dup")],
        );
        // Dup 쌍: src-dup 1개. Clip 쌍: src-clip, dup-clip 2개.
        assert_eq!(report.dup_recall, (1, 1));
        assert_eq!(report.clip_recall, (0, 2));
    }

    #[test]
    fn exact_twin_inherits_clip_relation() {
        let entries = sample();
        let report = score(
            &entries,
            &names(&entries),
            &[
                pred(Kind::Exact, "src", "dup"),
                pred(Kind::Partial, "src", "clip"),
            ],
        );
        // dup-clip 쌍은 그룹에 없지만 dup은 src와 바이트가 같으므로 찾은 것으로 센다.
        assert_eq!(report.clip_recall, (2, 2));
        assert_eq!(report.clip_recall_direct, 1);
    }

    #[test]
    fn per_type_report_uses_exact_equivalence() {
        let entries = vec![
            Entry::new(
                "src.mp4",
                "source",
                "s",
                false,
                vec![Segment {
                    source: "s".into(),
                    start_ms: 0,
                    end_ms: 600_000,
                }],
            ),
            Entry::new(
                "exact_twin.mp4",
                "source",
                "s",
                false,
                vec![Segment {
                    source: "s".into(),
                    start_ms: 0,
                    end_ms: 600_000,
                }],
            ),
            Entry::new(
                "clip.mp4",
                "partial_clip",
                "s",
                false,
                vec![Segment {
                    source: "s".into(),
                    start_ms: 10_000,
                    end_ms: 30_000,
                }],
            ),
        ];
        let report = score(
            &entries,
            &["src.mp4".into(), "exact_twin.mp4".into(), "clip.mp4".into()],
            &[
                pred(Kind::Exact, "src.mp4", "exact_twin.mp4"),
                pred(Kind::Partial, "src.mp4", "clip.mp4"),
            ],
        );
        let clip_type_stat = &report.per_type["partial_clip"];
        assert_eq!(clip_type_stat.recall_total, 2);
        assert_eq!(clip_type_stat.recall_found, 2);
        assert_eq!(clip_type_stat.recall_direct, 1);
        assert!(
            report
                .to_string()
                .contains("recall 2/2 (100.0%) (쌍 자체 1), 오탐 0건")
        );
    }

    #[test]
    fn score_reports_unknown_files() {
        let entries = sample();
        let report = score(
            &entries,
            &names(&entries),
            &[pred(Kind::Near, "src", "stale.mp4")],
        );
        assert_eq!(report.unknown, vec!["stale.mp4".to_owned()]);
        assert!(!report.is_clean());
    }

    fn totals(pending: u64, partial_pending: u64) -> ProgressTotals {
        ProgressTotals {
            pending,
            running: 0,
            done: 10,
            partial_pending,
            partial_running: 0,
            partial_done: 0,
            indexed_bytes: 0,
            pending_bytes: 0,
        }
    }

    #[test]
    fn settled_db_has_no_incomplete_reasons() {
        assert!(incomplete_reasons(0, &totals(0, 0)).is_empty());
    }

    #[test]
    fn unsettled_db_reports_each_reason() {
        let reasons = incomplete_reasons(3, &totals(2, 1));
        assert_eq!(reasons.len(), 3, "{reasons:?}");
    }

    #[test]
    fn score_reports_missing_files() {
        let entries = sample();
        let indexed: Vec<String> = vec!["src".into(), "dup".into(), "clip".into(), "other".into()];
        let report = score(&entries, &indexed, &[]);
        assert_eq!(report.missing, vec!["dark".to_owned()]);
    }

    #[test]
    fn same_content_is_dup() {
        let a = entry("a", false, vec![seg("s", 0, 600_000)]);
        let b = entry("b", false, vec![seg("s", 0, 590_000)]);
        assert_eq!(relation(&a, &b), Relation::Dup);
    }

    #[test]
    fn relation_excludes_clip_boundary_band() {
        let a = entry("a", false, vec![seg("s", 0, 100_000)]);
        for (overlap, expected) in [
            (39_000, Relation::None),
            (40_000, Relation::Ignore),
            (45_000, Relation::Ignore),
            (50_000, Relation::Ignore),
            (55_000, Relation::Ignore),
            (59_000, Relation::Ignore),
            (60_000, Relation::Clip),
            (61_000, Relation::Clip),
            (90_000, Relation::Dup),
        ] {
            let b = entry(
                "b",
                false,
                vec![seg("s", 100_000 - overlap, 200_000 - overlap)],
            );
            assert_eq!(relation(&a, &b), expected, "overlap {overlap}");
            assert_eq!(relation(&b, &a), expected, "reversed overlap {overlap}");
        }
    }

    const OP: &str = "series_intro_op";
    const ED: &str = "series_intro_ed";

    #[test]
    fn shared_intro_or_outro_only_is_none_regardless_of_ratio() {
        // 60초 오프닝 + 서로 다른 30초 본편: 겹침이 짧은 쪽의 67%여도 인트로 공유다.
        let ep1 = entry("ep1", false, vec![seg(OP, 0, 60_000), seg("x", 0, 30_000)]);
        let ep2 = entry("ep2", false, vec![seg(OP, 0, 60_000), seg("y", 0, 30_000)]);
        assert_eq!(relation(&ep1, &ep2), Relation::None);
        // 인트로 소재로 표시되지 않으면 같은 구조여도 인트로 규칙을 쓰지 않는다
        // (두 영상의 앞부분을 이어 붙인 편집본은 실제 부분 사본이다).
        let a = entry("a", false, vec![seg("x", 0, 45_000)]);
        let bridge = entry(
            "bridge",
            false,
            vec![seg("x", 0, 18_000), seg("y", 0, 18_000)],
        );
        assert_eq!(relation(&a, &bridge), Relation::Ignore);
        // 오프닝·엔딩을 함께 공유해도 본편이 다르면 None.
        let ep3 = entry(
            "ep3",
            false,
            vec![seg(OP, 0, 40_000), seg("x", 0, 30_000), seg(ED, 0, 30_000)],
        );
        let ep4 = entry(
            "ep4",
            false,
            vec![seg(OP, 0, 40_000), seg("y", 0, 30_000), seg(ED, 0, 30_000)],
        );
        assert_eq!(relation(&ep3, &ep4), Relation::None);
        // 엔딩만 공유.
        let ep5 = entry("ep5", false, vec![seg("x", 0, 20_000), seg(ED, 0, 30_000)]);
        let ep6 = entry("ep6", false, vec![seg("y", 0, 25_000), seg(ED, 0, 30_000)]);
        assert_eq!(relation(&ep5, &ep6), Relation::None);
        // 오프닝과 본편 앞 40초를 담은 클립도 다른 회차와는 오프닝만 공유한다.
        let head_clip = entry("head", false, vec![seg(OP, 0, 60_000), seg("x", 0, 40_000)]);
        let other = entry(
            "other",
            false,
            vec![seg(OP, 0, 60_000), seg("y", 0, 120_000)],
        );
        assert_eq!(relation(&head_clip, &other), Relation::None);
    }

    #[test]
    fn intro_rule_keeps_real_copies() {
        let ep = entry("ep", false, vec![seg(OP, 0, 60_000), seg("x", 0, 120_000)]);
        // 오프닝만 잘라 낸 클립은 오프닝의 사본이다(남는 본편이 없다).
        let op_only = entry("op", false, vec![seg(OP, 0, 60_000)]);
        assert_eq!(relation(&ep, &op_only), Relation::Clip);
        // 오프닝과 본편 앞부분을 담은 클립은 그 회차의 사본이다(본편까지 겹친다).
        let head_clip = entry("head", false, vec![seg(OP, 0, 60_000), seg("x", 0, 20_000)]);
        assert_eq!(relation(&ep, &head_clip), Relation::Clip);
        // 재인코딩 사본.
        let copy = ep.clone();
        assert_eq!(relation(&ep, &copy), Relation::Dup);
        // 본편이 아주 짧은 두 회차(남는 내용 10초 미만)는 인트로 공유로 보지 않는다.
        let short1 = entry("s1", false, vec![seg(OP, 0, 60_000), seg("x", 0, 5_000)]);
        let short2 = entry("s2", false, vec![seg(OP, 0, 60_000), seg("y", 0, 5_000)]);
        assert_eq!(relation(&short1, &short2), Relation::Dup);
    }

    #[test]
    fn relation_boundary_band_preserves_minimum_clip_overlap() {
        let a = entry("a", false, vec![seg("s", 0, 18_000)]);
        let b = entry("b", false, vec![seg("s", 9_000, 27_000)]);
        assert_eq!(relation(&a, &b), Relation::None);
    }

    #[test]
    fn short_clip_of_source_is_clip() {
        let source = entry("src", false, vec![seg("s", 0, 600_000)]);
        let clip = entry("clip", false, vec![seg("s", 60_000, 70_000)]);
        assert_eq!(relation(&source, &clip), Relation::Clip);
    }

    #[test]
    fn highlight_of_three_parts_is_clip() {
        let source = entry("src", false, vec![seg("s", 0, 600_000)]);
        let hl = entry(
            "hl",
            false,
            vec![
                seg("s", 90_000, 110_000),
                seg("s", 270_000, 290_000),
                seg("s", 450_000, 470_000),
            ],
        );
        assert_eq!(relation(&source, &hl), Relation::Clip);
    }

    #[test]
    fn shared_intro_is_not_a_duplicate() {
        let a = entry(
            "a",
            false,
            vec![seg("s1", 0, 10_000), seg("s2", 100_000, 160_000)],
        );
        let b = entry(
            "b",
            false,
            vec![seg("s1", 0, 10_000), seg("s3", 100_000, 160_000)],
        );
        assert_eq!(relation(&a, &b), Relation::None);
    }

    #[test]
    fn disjoint_segments_of_same_movie_are_none() {
        let a = entry("a", false, vec![seg("s", 60_000, 120_000)]);
        let b = entry("b", false, vec![seg("s", 300_000, 360_000)]);
        assert_eq!(relation(&a, &b), Relation::None);
    }

    #[test]
    fn hard_variant_overlap_is_ignored() {
        let source = entry("src", false, vec![seg("s", 0, 600_000)]);
        let dark = entry("dark", true, vec![seg("s", 0, 600_000)]);
        let other_dark = entry("dark2", true, vec![seg("t", 0, 600_000)]);
        assert_eq!(relation(&source, &dark), Relation::Ignore);
        assert_eq!(relation(&dark, &other_dark), Relation::None);
    }

    #[test]
    fn manifest_round_trips() {
        let e = entry("x.mp4", true, vec![seg("s1", 0, 10_000), seg("s2", 5, 9)]);
        let line = format_entry(&e);
        assert_eq!(line, "x.mp4\treencode\ts1\thard\ts1:0-10000,s2:5-9");
        assert_eq!(parse_manifest(&format!("{line}\n")).unwrap(), vec![e]);

        // Legacy 3-column line support
        let legacy = "legacy.mp4\t-\ts1:0-5000\n";
        let parsed = parse_manifest(legacy).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].file, "legacy.mp4");
        assert_eq!(parsed[0].source_id, "s1");
        assert!(!parsed[0].hard);
    }

    #[test]
    fn manifest_rejects_malformed_line() {
        assert!(parse_manifest("x.mp4\t-\n").is_err());
        assert!(parse_manifest("x.mp4\t-\ts:10-5\n").is_err());
        assert!(parse_manifest("x.mp4\ttype\tsrc\t-\ts:10-5\n").is_err());
    }
}
