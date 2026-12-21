//! VCSL 및 FIVR 등 실영상(real dataset) 데이터셋의 정답(ground truth) 정규화와 채점.
//!
//! 제품 DB(dupesift.db)의 `duplicate_groups` 및 옵션 SSCD rescue 후보 쌍을 읽어
//! VCSL / FIVR 정답과 비교하고 동일한 판정·분모 규칙으로 리포트를 생성한다.

#![allow(clippy::doc_markdown)]
#![allow(clippy::too_many_lines)]
#![allow(clippy::cast_precision_loss)]
#![allow(clippy::collapsible_if)]
#![allow(clippy::implicit_hasher)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::{Kind, canonical_pair};

pub const VCSL_CATEGORIES: &[(&str, &str)] = &[
    ("ac92d0ea", "news"),
    ("71b46673", "sports"),
    ("166195ba", "music videos"),
    ("d71408e3", "games"),
    ("78cb6c2d", "sports"),
    ("f2998a31", "variety show (PiP)"),
    ("ff20c83f", "TV series"),
    ("aa2783f1", "animation"),
    ("574f2f0a", "TV series"),
];

#[must_use]
pub fn vcsl_category(query_set: &str) -> &'static str {
    let prefix = if query_set.len() >= 8 {
        &query_set[..8]
    } else {
        query_set
    };
    for &(p, cat) in VCSL_CATEGORIES {
        if p == prefix {
            return cat;
        }
    }
    "other"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DatasetKind {
    Vcsl,
    Fivr,
    Vcdb,
}

impl FromStr for DatasetKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let lower = s.to_ascii_lowercase();
        if lower.starts_with("fivr") {
            Ok(Self::Fivr)
        } else if lower.starts_with("vcsl") {
            Ok(Self::Vcsl)
        } else if lower.starts_with("vcdb") {
            Ok(Self::Vcdb)
        } else {
            Err(format!(
                "알 수 없는 데이터셋: {s} (vcsl, fivr 또는 vcdb 필요)"
            ))
        }
    }
}

impl fmt::Display for DatasetKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Vcsl => write!(f, "VCSL"),
            Self::Fivr => write!(f, "FIVR-200K"),
            Self::Vcdb => write!(f, "VCDB"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawGtRow {
    pub query_id: String,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub reference_id: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub query_set: Option<String>,
    #[serde(default)]
    pub boxes: Option<Vec<serde_json::Value>>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl RawGtRow {
    /// # Errors
    ///
    /// 필요한 대상 ID 필드가 없으면 에러를 반환한다.
    pub fn target_or_ref(&self, fivr: bool) -> Result<&str, String> {
        if fivr {
            self.target_id
                .as_deref()
                .or(self.reference_id.as_deref())
                .ok_or_else(|| "FIVR 행에 target_id가 없음".to_string())
        } else {
            self.reference_id
                .as_deref()
                .or(self.target_id.as_deref())
                .ok_or_else(|| "VCSL 행에 reference_id가 없음".to_string())
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NormalizedGt {
    pub dataset: DatasetKind,
    pub excluded_self_pairs: usize,
    pub positive_pairs: Vec<RawGtRow>,
    pub negative_pairs: Vec<RawGtRow>,
    pub total_positives: usize,
    pub total_negatives: usize,
    // FIVR 전용 분모 집계
    pub total_nd: usize,
    pub total_ds: usize,
    pub total_true_neg: usize,
}

/// JSON 형태의 Ground Truth를 파싱하고 unique unordered pair 및 레이블 충돌 규칙을 적용하여 정규화한다.
///
/// - FIVR: ND는 양성(positive), DS는 클립 양성(duplicate scene), CS/IS는 하드 음성(hard negative).
///   동일 쌍에 DS+CS 충돌이 있으면 DS로 해결하며 그 외 충돌은 에러를 반환한다.
/// - VCSL: query_id == reference_id인 self-pair는 제외하고 카운트(excluded_self_pairs)를 증가시킨다.
///   동일 쌍에 positive/negative 충돌이 있으면 에러를 반환한다.
///
/// # Errors
///
/// 레이블 충돌, 잘못된 FIVR 배치, 또는 필수 필드 누락 시 에러 메시지를 반환한다.
pub fn normalize_ground_truth(
    gt_val: &serde_json::Value,
    dataset_hint: Option<DatasetKind>,
) -> Result<NormalizedGt, String> {
    let dataset = if let Some(hint) = dataset_hint {
        hint
    } else if let Some(ds_str) = gt_val.get("dataset").and_then(|v| v.as_str()) {
        DatasetKind::from_str(ds_str)?
    } else {
        DatasetKind::Vcsl
    };

    let fivr = dataset == DatasetKind::Fivr;
    let negative_key = if fivr {
        "hard_negative_pairs"
    } else {
        "negative_pairs"
    };

    let original = gt_val.get("original_annotations").unwrap_or(gt_val);
    let pos_raw_arr = original
        .get("positive_pairs")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "positive_pairs 필드가 없음".to_string())?;
    let neg_raw_arr = original
        .get(negative_key)
        .and_then(|v| v.as_array())
        .ok_or_else(|| format!("{negative_key} 필드가 없음"))?;

    let mut grouped: HashMap<(String, String), Vec<(String, RawGtRow)>> = HashMap::new();
    let mut excluded_self_pairs = 0;

    let keys = [("positive_pairs", pos_raw_arr), (negative_key, neg_raw_arr)];

    for (key_name, arr) in keys {
        for row_val in arr {
            let row: RawGtRow = serde_json::from_value(row_val.clone())
                .map_err(|e| format!("Ground truth 행 파싱 실패: {e}"))?;
            let other_id = row.target_or_ref(fivr)?;
            let pair = canonical_pair(&row.query_id, other_id);

            if !fivr && pair.0 == pair.1 {
                excluded_self_pairs += 1;
                continue;
            }

            let label = if fivr {
                row.label.clone().unwrap_or_else(|| "ND".to_string())
            } else if key_name == "positive_pairs" {
                "positive".to_string()
            } else {
                "negative".to_string()
            };

            if fivr {
                let valid_fivr_label = matches!(label.as_str(), "ND" | "DS" | "CS" | "IS");
                let is_pos_key = key_name == "positive_pairs";
                let is_nd = label == "ND";
                if !valid_fivr_label || (is_pos_key != is_nd) {
                    return Err(format!(
                        "Invalid FIVR label placement for ({}, {}): {label}",
                        pair.0, pair.1
                    ));
                }
            }

            grouped.entry(pair).or_default().push((label, row));
        }
    }

    let mut normalized_pos = Vec::new();
    let mut normalized_neg = Vec::new();

    // 일관된 순서를 위해 키를 정렬
    let mut sorted_pairs: Vec<(String, String)> = grouped.keys().cloned().collect();
    sorted_pairs.sort();

    for pair in sorted_pairs {
        let annotations = &grouped[&pair];
        let mut labels_set: BTreeSet<&str> = annotations.iter().map(|(l, _)| l.as_str()).collect();

        let resolved_label = if fivr && labels_set == BTreeSet::from(["CS", "DS"]) {
            "DS"
        } else if labels_set.len() == 1 {
            labels_set.pop_first().unwrap()
        } else {
            let mut labels_vec: Vec<&str> = labels_set.into_iter().collect();
            labels_vec.sort_unstable();
            return Err(format!(
                "Conflicting {} labels for ({}, {}): {:?}",
                match dataset {
                    DatasetKind::Fivr => "fivr",
                    DatasetKind::Vcsl => "vcsl",
                    DatasetKind::Vcdb => "vcdb",
                },
                pair.0,
                pair.1,
                labels_vec
            ));
        };

        // 선택된 레이블의 첫 번째 행 보존
        let row = annotations
            .iter()
            .find(|(candidate, _)| candidate == resolved_label)
            .map(|(_, r)| r.clone())
            .unwrap();

        if resolved_label == "ND" || resolved_label == "positive" {
            normalized_pos.push(row);
        } else {
            normalized_neg.push(row);
        }
    }

    let total_positives = normalized_pos.len();
    let total_negatives = normalized_neg.len();

    let total_nd = if fivr { total_positives } else { 0 };
    let total_ds = if fivr {
        normalized_neg
            .iter()
            .filter(|r| r.label.as_deref() == Some("DS"))
            .count()
    } else {
        0
    };
    let total_true_neg = if fivr {
        normalized_neg
            .iter()
            .filter(|r| matches!(r.label.as_deref(), Some("CS" | "IS")))
            .count()
    } else {
        0
    };

    Ok(NormalizedGt {
        dataset,
        excluded_self_pairs,
        positive_pairs: normalized_pos,
        negative_pairs: normalized_neg,
        total_positives,
        total_negatives,
        total_nd,
        total_ds,
        total_true_neg,
    })
}

/// 정답에 언급된 모든 영상 소스가 활성 영상(active_videos)에 존재하는지 확인한다.
///
/// # Errors
///
/// 누락된 영상이 있으면 정렬된 리스트와 함께 에러를 반환한다.
pub fn require_ground_truth_sources(
    gt: &NormalizedGt,
    active_videos: &BTreeSet<String>,
) -> Result<(), String> {
    let fivr = gt.dataset == DatasetKind::Fivr;
    let mut missing = BTreeSet::new();

    for row in gt.positive_pairs.iter().chain(gt.negative_pairs.iter()) {
        let other = row.target_or_ref(fivr)?;
        if !active_videos.contains(&row.query_id) {
            missing.insert(row.query_id.clone());
        }
        if !active_videos.contains(other) {
            missing.insert(other.to_string());
        }
    }

    if !missing.is_empty() {
        let missing_list: Vec<String> = missing.into_iter().collect();
        return Err(format!(
            "Missing ground-truth source files: {missing_list:?}"
        ));
    }

    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VcslDetectedPair {
    pub pair: (String, String),
    pub cat: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VcslMissedPair {
    pub pair: (String, String),
    pub cat: String,
    #[serde(default)]
    pub boxes: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VcslFp {
    pub pair: (String, String),
    pub kind: Kind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnlabeledDetection {
    pub pair: (String, String),
    pub kind: Kind,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CategoryStat {
    pub total: usize,
    pub detected: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VcslReport {
    pub dataset: String,
    pub excluded_self_pairs: usize,
    pub total_positives: usize,
    pub detected_positives: usize,
    pub recall: f64,
    pub total_negatives: usize,
    pub false_positives: usize,
    pub fp_list: Vec<VcslFp>,
    pub category_stats: BTreeMap<String, CategoryStat>,
    pub unlabeled_count: usize,
    pub unlabeled_examples: Vec<UnlabeledDetection>,
    pub pos_detected_pairs: Vec<VcslDetectedPair>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FivrDetectedPair {
    pub pair: (String, String),
    pub kind: Kind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FivrFp {
    pub pair: (String, String),
    pub label: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FivrReport {
    pub dataset: String,
    pub total_nd: usize,
    pub detected_nd: usize,
    pub nd_recall: f64,
    pub total_ds: usize,
    pub detected_ds: usize,
    pub ds_recall: f64,
    pub total_true_neg: usize,
    pub false_positives: usize,
    pub fp_list: Vec<FivrFp>,
    pub unlabeled_count: usize,
    pub unlabeled_examples: Vec<UnlabeledDetection>,
}

#[must_use]
pub fn evaluate_vcsl(
    pairs: &HashMap<(String, String), Kind>,
    active_videos: &BTreeSet<String>,
    gt: &NormalizedGt,
) -> VcslReport {
    let mut pos_detected = Vec::new();
    let mut pos_missed = Vec::new();
    let mut category_stats: BTreeMap<String, CategoryStat> = BTreeMap::new();

    for row in &gt.positive_pairs {
        let other = row.target_or_ref(false).unwrap_or_default();
        let pair = canonical_pair(&row.query_id, other);
        let cat = vcsl_category(row.query_set.as_deref().unwrap_or_default()).to_string();

        let stat = category_stats.entry(cat.clone()).or_default();
        stat.total += 1;

        if let Some(&kind) = pairs.get(&pair) {
            stat.detected += 1;
            pos_detected.push(VcslDetectedPair { pair, cat, kind });
        } else {
            pos_missed.push(VcslMissedPair {
                pair,
                cat,
                boxes: row.boxes.clone().unwrap_or_default(),
            });
        }
    }

    let mut neg_fps = Vec::new();
    for row in &gt.negative_pairs {
        let other = row.target_or_ref(false).unwrap_or_default();
        let pair = canonical_pair(&row.query_id, other);
        if let Some(&kind) = pairs.get(&pair) {
            neg_fps.push(VcslFp { pair, kind });
        }
    }

    let mut gt_pairs = BTreeSet::new();
    for row in gt.positive_pairs.iter().chain(gt.negative_pairs.iter()) {
        let other = row.target_or_ref(false).unwrap_or_default();
        gt_pairs.insert(canonical_pair(&row.query_id, other));
    }

    let mut unlabeled_detections = Vec::new();
    let mut sorted_pred: Vec<_> = pairs.iter().collect();
    sorted_pred.sort_by_key(|&(p, _)| p);

    for (pair, &kind) in sorted_pred {
        if pair.0 != pair.1
            && !gt_pairs.contains(pair)
            && active_videos.contains(&pair.0)
            && active_videos.contains(&pair.1)
        {
            unlabeled_detections.push(UnlabeledDetection {
                pair: pair.clone(),
                kind,
            });
        }
    }

    let detected_positives = pos_detected.len();
    let total_positives = gt.positive_pairs.len();
    let recall = if total_positives > 0 {
        detected_positives as f64 / total_positives as f64
    } else {
        0.0
    };

    let unlabeled_count = unlabeled_detections.len();
    let unlabeled_examples = unlabeled_detections.iter().take(5).cloned().collect();

    VcslReport {
        dataset: "VCSL".to_string(),
        excluded_self_pairs: gt.excluded_self_pairs,
        total_positives,
        detected_positives,
        recall,
        total_negatives: gt.negative_pairs.len(),
        false_positives: neg_fps.len(),
        fp_list: neg_fps,
        category_stats,
        unlabeled_count,
        unlabeled_examples,
        pos_detected_pairs: pos_detected,
    }
}

#[must_use]
pub fn evaluate_fivr(
    pairs: &HashMap<(String, String), Kind>,
    active_videos: &BTreeSet<String>,
    gt: &NormalizedGt,
) -> FivrReport {
    let mut nd_detected = Vec::new();
    for row in &gt.positive_pairs {
        let other = row.target_or_ref(true).unwrap_or_default();
        let pair = canonical_pair(&row.query_id, other);
        if let Some(&kind) = pairs.get(&pair) {
            nd_detected.push(FivrDetectedPair { pair, kind });
        }
    }

    let mut ds_detected = Vec::new();
    let mut true_neg_fps = Vec::new();

    for row in &gt.negative_pairs {
        let other = row.target_or_ref(true).unwrap_or_default();
        let pair = canonical_pair(&row.query_id, other);
        let lbl = row.label.as_deref().unwrap_or_default();

        if lbl == "DS" {
            if let Some(&kind) = pairs.get(&pair) {
                ds_detected.push(FivrDetectedPair { pair, kind });
            }
        } else if matches!(lbl, "CS" | "IS") {
            if let Some(&kind) = pairs.get(&pair) {
                true_neg_fps.push(FivrFp {
                    pair,
                    label: lbl.to_string(),
                    kind,
                });
            }
        }
    }

    let mut gt_pairs = BTreeSet::new();
    for row in gt.positive_pairs.iter().chain(gt.negative_pairs.iter()) {
        let other = row.target_or_ref(true).unwrap_or_default();
        gt_pairs.insert(canonical_pair(&row.query_id, other));
    }

    let mut unlabeled_detections = Vec::new();
    let mut sorted_pred: Vec<_> = pairs.iter().collect();
    sorted_pred.sort_by_key(|&(p, _)| p);

    for (pair, &kind) in sorted_pred {
        if pair.0 != pair.1
            && !gt_pairs.contains(pair)
            && active_videos.contains(&pair.0)
            && active_videos.contains(&pair.1)
        {
            unlabeled_detections.push(UnlabeledDetection {
                pair: pair.clone(),
                kind,
            });
        }
    }

    let total_nd = gt.total_nd;
    let total_ds = gt.total_ds;
    let total_true_neg = gt.total_true_neg;

    let detected_nd = nd_detected.len();
    let nd_recall = if total_nd > 0 {
        detected_nd as f64 / total_nd as f64
    } else {
        0.0
    };

    let detected_ds = ds_detected.len();
    let ds_recall = if total_ds > 0 {
        detected_ds as f64 / total_ds as f64
    } else {
        0.0
    };

    let unlabeled_count = unlabeled_detections.len();
    let unlabeled_examples = unlabeled_detections.iter().take(5).cloned().collect();

    FivrReport {
        dataset: "FIVR-200K".to_string(),
        total_nd,
        detected_nd,
        nd_recall,
        total_ds,
        detected_ds,
        ds_recall,
        total_true_neg,
        false_positives: true_neg_fps.len(),
        fp_list: true_neg_fps,
        unlabeled_count,
        unlabeled_examples,
    }
}

/// SSCD rescue JSON(배열 형태 또는 { vcsl/fivr: { c3_rescued_pairs: ... } } 객체)에서 rescue 쌍을 파싱한다.
///
/// # Errors
///
/// 형식이 올바르지 않으면 에러 메시지를 반환한다.
pub fn parse_rescue_json(
    val: &serde_json::Value,
    dataset: DatasetKind,
) -> Result<Vec<(String, String)>, String> {
    let ds_key = match dataset {
        DatasetKind::Vcsl => "vcsl",
        DatasetKind::Fivr => "fivr",
        DatasetKind::Vcdb => "vcdb",
    };

    let target = if let Some(sub) = val.get(ds_key) {
        sub
    } else {
        val
    };

    let arr = if let Some(arr) = target.as_array() {
        arr
    } else if let Some(arr) = target.get("c3_rescued_pairs").and_then(|v| v.as_array()) {
        arr
    } else if let Some(arr) = target.get("rescues").and_then(|v| v.as_array()) {
        arr
    } else if let Some(arr) = target.get("pairs").and_then(|v| v.as_array()) {
        arr
    } else {
        return Err(
            "Rescue JSON에서 쌍 목록(c3_rescued_pairs / rescues / 배열)을 찾을 수 없음".to_string(),
        );
    };

    let mut pairs = Vec::new();
    for item in arr {
        if let Some(outer) = item.as_array() {
            if let Some(inner) = outer.first().and_then(|v| v.as_array()) {
                if inner.len() >= 2 {
                    if let (Some(a), Some(b)) = (inner[0].as_str(), inner[1].as_str()) {
                        pairs.push(canonical_pair(a, b));
                        continue;
                    }
                }
            }
            if outer.len() == 2 {
                if let (Some(a), Some(b)) = (outer[0].as_str(), outer[1].as_str()) {
                    pairs.push(canonical_pair(a, b));
                    continue;
                }
            }
        }
        if let Some(obj) = item.as_object() {
            if let Some(p) = obj.get("pair").and_then(|v| v.as_array()) {
                if p.len() >= 2 {
                    if let (Some(a), Some(b)) = (p[0].as_str(), p[1].as_str()) {
                        pairs.push(canonical_pair(a, b));
                        continue;
                    }
                }
            }
            if let (Some(a), Some(b)) = (
                obj.get("a").and_then(|v| v.as_str()),
                obj.get("b").and_then(|v| v.as_str()),
            ) {
                pairs.push(canonical_pair(a, b));
            }
        }
    }

    Ok(pairs)
}

/// rescue JSON 파일을 읽어 파싱한다.
///
/// # Errors
///
/// 파일 읽기 또는 파싱 실패 시 에러 메시지를 반환한다.
pub fn load_rescue_file(
    path: &Path,
    dataset: DatasetKind,
) -> Result<Vec<(String, String)>, String> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("Rescue 파일 읽기 실패 ({}): {e}", path.display()))?;
    let val: serde_json::Value = serde_json::from_str(&content)
        .map_err(|e| format!("Rescue JSON 파싱 실패 ({}): {e}", path.display()))?;
    parse_rescue_json(&val, dataset)
}

fn pct(num: usize, den: usize) -> String {
    if den == 0 {
        "-".to_string()
    } else {
        format!("{:.1}%", num as f64 * 100.0 / den as f64)
    }
}

impl fmt::Display for VcslReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "== VCSL Evaluation ==")?;
        writeln!(
            f,
            "Positives: {} / {} ({})",
            self.detected_positives,
            self.total_positives,
            pct(self.detected_positives, self.total_positives)
        )?;
        writeln!(
            f,
            "Negatives: {} FP / {}",
            self.false_positives, self.total_negatives
        )?;
        writeln!(f, "Excluded self-pairs: {}", self.excluded_self_pairs)?;
        writeln!(f, "Unlabeled detections: {}", self.unlabeled_count)?;
        writeln!(f, "\nCategory breakdown:")?;
        for (cat, stat) in &self.category_stats {
            writeln!(
                f,
                "  {cat}: {} / {} ({})",
                stat.detected,
                stat.total,
                pct(stat.detected, stat.total)
            )?;
        }
        if !self.fp_list.is_empty() {
            writeln!(f, "\n== False Positives ({}건) ==", self.fp_list.len())?;
            for fp in &self.fp_list {
                writeln!(f, "{:?}\t{}\t{}", fp.kind, fp.pair.0, fp.pair.1)?;
            }
        }
        Ok(())
    }
}

impl fmt::Display for FivrReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "== FIVR-200K Evaluation ==")?;
        writeln!(
            f,
            "ND (Near-Duplicate): {} / {} ({})",
            self.detected_nd,
            self.total_nd,
            pct(self.detected_nd, self.total_nd)
        )?;
        writeln!(
            f,
            "DS (Duplicate Scene): {} / {} ({})",
            self.detected_ds,
            self.total_ds,
            pct(self.detected_ds, self.total_ds)
        )?;
        writeln!(
            f,
            "CS/IS Hard Negatives: {} FP / {}",
            self.false_positives, self.total_true_neg
        )?;
        writeln!(f, "Unlabeled detections: {}", self.unlabeled_count)?;
        if !self.fp_list.is_empty() {
            writeln!(f, "\n== False Positives ({}건) ==", self.fp_list.len())?;
            for fp in &self.fp_list {
                writeln!(
                    f,
                    "{}\t{:?}\t{}\t{}",
                    fp.label, fp.kind, fp.pair.0, fp.pair.1
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fivr_row(a: &str, b: &str, label: &str) -> serde_json::Value {
        serde_json::json!({
            "query_id": a,
            "target_id": b,
            "label": label,
        })
    }

    fn vcsl_row(a: &str, b: &str) -> serde_json::Value {
        serde_json::json!({
            "query_id": a,
            "reference_id": b,
            "query_set": "ac92d0ea",
        })
    }

    fn score_fivr(
        gt_json: &serde_json::Value,
        pairs: &HashMap<(String, String), Kind>,
    ) -> Result<FivrReport, String> {
        let active = ["a", "b", "c", "d", "e", "f"]
            .iter()
            .map(|&s| s.to_string())
            .collect();
        let gt = normalize_ground_truth(gt_json, Some(DatasetKind::Fivr))?;
        require_ground_truth_sources(&gt, &active)?;
        Ok(evaluate_fivr(pairs, &active, &gt))
    }

    fn score_vcsl(
        gt_json: &serde_json::Value,
        pairs: &HashMap<(String, String), Kind>,
    ) -> Result<VcslReport, String> {
        let active = ["a", "b", "c", "d", "e", "f"]
            .iter()
            .map(|&s| s.to_string())
            .collect();
        let gt = normalize_ground_truth(gt_json, Some(DatasetKind::Vcsl))?;
        require_ground_truth_sources(&gt, &active)?;
        Ok(evaluate_vcsl(pairs, &active, &gt))
    }

    #[test]
    fn test_fivr_unique_denominators_and_ds_cs_resolution() {
        let gt_json = serde_json::json!({
            "dataset": "FIVR-200K",
            "positive_pairs": [
                fivr_row("a", "b", "ND"),
                fivr_row("b", "a", "ND"),
            ],
            "hard_negative_pairs": [
                fivr_row("c", "d", "CS"),
                fivr_row("d", "c", "DS"),
                fivr_row("c", "d", "DS"),
                fivr_row("e", "f", "IS"),
                fivr_row("f", "e", "IS"),
            ]
        });

        let mut pairs = HashMap::new();
        pairs.insert(canonical_pair("a", "b"), Kind::Near);
        pairs.insert(canonical_pair("c", "d"), Kind::Partial);
        pairs.insert(canonical_pair("e", "f"), Kind::Near);

        let report = score_fivr(&gt_json, &pairs).unwrap();
        assert_eq!(
            (report.total_nd, report.total_ds, report.total_true_neg),
            (1, 1, 1)
        );
        assert_eq!(
            (
                report.detected_nd,
                report.detected_ds,
                report.false_positives
            ),
            (1, 1, 1)
        );
    }

    #[test]
    fn test_fivr_other_conflicts_rejected() {
        for (first, second) in [
            ("ND", "DS"),
            ("ND", "CS"),
            ("ND", "IS"),
            ("DS", "IS"),
            ("CS", "IS"),
        ] {
            let mut pos = Vec::new();
            let mut neg = Vec::new();
            for (label, a, b) in [(first, "a", "b"), (second, "b", "a")] {
                if label == "ND" {
                    pos.push(fivr_row(a, b, label));
                } else {
                    neg.push(fivr_row(a, b, label));
                }
            }
            let gt_json = serde_json::json!({
                "dataset": "FIVR-200K",
                "positive_pairs": pos,
                "hard_negative_pairs": neg,
            });
            let res = normalize_ground_truth(&gt_json, Some(DatasetKind::Fivr));
            assert!(
                res.is_err(),
                "Expected conflict error for ({first}, {second})"
            );
            assert!(
                res.unwrap_err().contains("Conflicting"),
                "Error should contain 'Conflicting'"
            );
        }
    }

    #[test]
    fn test_vcsl_unique_pairs_self_exclusions_and_axes() {
        let mut row = vcsl_row("b", "a");
        row["boxes"] = serde_json::json!([[1, 2, 3, 4]]);

        let gt_json = serde_json::json!({
            "dataset": "VCSL",
            "positive_pairs": [
                row,
                vcsl_row("a", "b"),
                vcsl_row("a", "a"),
            ],
            "negative_pairs": [
                vcsl_row("c", "d"),
                vcsl_row("d", "c"),
                vcsl_row("b", "b"),
            ]
        });

        let mut pairs = HashMap::new();
        pairs.insert(canonical_pair("a", "b"), Kind::Near);
        pairs.insert(canonical_pair("a", "a"), Kind::Exact);
        pairs.insert(canonical_pair("c", "d"), Kind::Partial);

        let report = score_vcsl(&gt_json, &pairs).unwrap();
        assert_eq!(
            (
                report.total_positives,
                report.total_negatives,
                report.excluded_self_pairs
            ),
            (1, 1, 2)
        );
        assert_eq!(report.category_stats["news"].total, 1);
        assert_eq!((report.detected_positives, report.unlabeled_count), (1, 0));
        assert_eq!(report.false_positives, 1);
    }

    #[test]
    fn test_vcsl_conflicting_labels_rejected() {
        let gt_json = serde_json::json!({
            "dataset": "VCSL",
            "positive_pairs": [vcsl_row("a", "b")],
            "negative_pairs": [vcsl_row("b", "a")],
        });
        let res = normalize_ground_truth(&gt_json, Some(DatasetKind::Vcsl));
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("Conflicting"));
    }

    #[test]
    fn test_missing_ground_truth_source_is_error() {
        let vcsl_gt = serde_json::json!({
            "dataset": "VCSL",
            "positive_pairs": [vcsl_row("a", "missing")],
            "negative_pairs": [],
        });
        let res = score_vcsl(&vcsl_gt, &HashMap::new());
        assert!(res.is_err());
        assert!(
            res.unwrap_err()
                .contains("Missing ground-truth source files")
        );

        let fivr_gt = serde_json::json!({
            "dataset": "FIVR-200K",
            "positive_pairs": [fivr_row("a", "missing", "ND")],
            "hard_negative_pairs": [],
        });
        let res = score_fivr(&fivr_gt, &HashMap::new());
        assert!(res.is_err());
        assert!(
            res.unwrap_err()
                .contains("Missing ground-truth source files")
        );
    }

    #[test]
    fn test_unlabeled_handling() {
        let gt_json = serde_json::json!({
            "dataset": "VCSL",
            "positive_pairs": [vcsl_row("a", "b")],
            "negative_pairs": [vcsl_row("c", "d")],
        });
        let mut pairs = HashMap::new();
        pairs.insert(canonical_pair("a", "b"), Kind::Near);
        // e, f are both in active_videos, but not in GT
        pairs.insert(canonical_pair("e", "f"), Kind::Partial);

        let report = score_vcsl(&gt_json, &pairs).unwrap();
        assert_eq!(report.unlabeled_count, 1);
        assert_eq!(report.unlabeled_examples[0].pair, canonical_pair("e", "f"));
    }

    #[test]
    fn test_rescue_union_parser() {
        let rescue_json = serde_json::json!({
            "vcsl": {
                "c3_rescued_pairs": [
                    [["vid1", "vid2"], 0.85],
                    [["vid3", "vid4"], 0.72],
                ]
            }
        });
        let pairs = parse_rescue_json(&rescue_json, DatasetKind::Vcsl).unwrap();
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0], canonical_pair("vid1", "vid2"));
        assert_eq!(pairs[1], canonical_pair("vid3", "vid4"));
    }
}
