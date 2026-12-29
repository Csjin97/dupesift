//! 정적 배경 의심 쌍에 대한 조건부 오디오 확인·거부 게이트.
//!
//! 고정 카메라 대담처럼 배경이 거의 변하지 않는 서로 다른 구간(또는 서로 다른 회차)은
//! 시각 지문(pHash·학습 임베딩)의 오프-대각선 거리가 매우 낮아 비겹침 오탐을 만든다.
//! 이 게이트는 오프-대각선 시각 유사도로 정적 배경 의심 쌍만 선별한 뒤, 전역 오디오 정렬로
//! 같은 음성인지 확인한다.
//!
//! 유효 오디오가 부족하면 오디오 불일치 판정을 보류하고 시각적 시간 근거를 별도로 검사한다.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use dupesift_core::Result;
use dupesift_core::types::FileId;
use dupesift_db::Database;
use dupesift_db::repo::{FingerprintSignalsRepo, FingerprintsRepo};
use dupesift_fingerprint::format::decode_tier2_with_views;

use crate::audio::{AudioFingerprint, AudioSidecar, HOP_SAMPLES, SAMPLE_RATE, route_candidates};
use crate::learned_verify::LearnedSequence;

/// 파생 색인·학습 관계 버전에 포함되는 오디오 게이트 규칙 버전.
pub const VERSION: u32 = 17;

mod silent_panel;
pub use silent_panel::SilentPanels;

/// Coverage of unambiguous local soundtrack matches, independent of edit order.
/// Limit the quadratic search to short edits with similar durations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditAudio {
    Insufficient,
    Minority,
    Widespread,
}

fn local_hits(a: &AudioFingerprint, b: &AudioFingerprint) -> (usize, usize) {
    visit_local_hits(a, b, |_, _| {})
}

pub(crate) fn visit_local_hits(
    a: &AudioFingerprint,
    b: &AudioFingerprint,
    mut visit: impl FnMut(usize, usize),
) -> (usize, usize) {
    const WIDTH: usize = 24; // roughly three seconds
    let mut hits = 0;
    let mut windows = 0;
    for i in (0..=a.words.len() - WIDTH).step_by(WIDTH / 2) {
        windows += 1;
        if !a.valid[i..i + WIDTH].iter().all(|v| *v) {
            continue;
        }
        // Require >=87.5% bit agreement and no competing location above 84%.
        let mut first = None;
        let mut best = (97, 0);
        for j in 0..=b.words.len() - WIDTH {
            let mut distance = 0;
            for k in 0..WIDTH {
                if !b.valid[j + k] {
                    distance = 121;
                    break;
                }
                distance += (a.words[i + k] ^ b.words[j + k]).count_ones();
                if distance > 120 {
                    break;
                }
            }
            if distance <= 120 {
                if j - *first.get_or_insert(j) > 8 {
                    best.0 = 97;
                    break;
                }
                best = best.min((distance, j));
            }
        }
        if best.0 <= 96 {
            hits += 1;
            visit(i, best.1);
        }
    }
    (hits, windows)
}

/// When local audio cannot establish a short edit, require support in both
/// visual directions for weak matches with conflicting soundtracks.
#[must_use]
pub fn rejects_one_sided_edit(
    hit: &crate::learned_verify::LearnedMatch,
    a: (FileId, &LearnedSequence, Option<&AudioFingerprint>),
    b: (FileId, &LearnedSequence, Option<&AudioFingerprint>),
) -> bool {
    let (clip, source) = if hit.clip == a.0 { (a, b) } else { (b, a) };
    clip.1.len() == source.1.len()
        && (36..=120).contains(&clip.1.len())
        && hit.alignment.coverage_x1000 < 400
        && discordant_timeline(clip.2, source.2)
        && !crate::learned_verify::reverse_support(hit, clip.1, source.1)
}

/// Enough observations to test a common timeline, but no agreeing window.
fn discordant_timeline(a: Option<&AudioFingerprint>, b: Option<&AudioFingerprint>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    has_usable_audio_pair(Some(a), Some(b))
        && matches!(eval_shift(a, b, 0), ShiftOutcome::NotConfirmed { compared, .. } if compared >= MIN_WORDS)
}

#[must_use]
pub fn edit_audio(a: Option<&AudioFingerprint>, b: Option<&AudioFingerprint>) -> EditAudio {
    let (Some(a), Some(b)) = (a, b) else {
        return EditAudio::Insufficient;
    };
    let usable = |f: &AudioFingerprint| {
        (320..=960).contains(&f.words.len())
            && f.words.len() == f.valid.len()
            && f.valid.iter().filter(|v| **v).count() * 4 >= f.words.len() * 3
    };
    if !usable(a) || !usable(b) || a.duration_ms.abs_diff(b.duration_ms) > 1_000 {
        return EditAudio::Insufficient;
    }
    let (x, nx) = local_hits(a, b);
    let (y, ny) = local_hits(b, a);
    if x * 5 >= nx * 2 && y * 5 >= ny * 2 {
        EditAudio::Widespread
    } else if x.min(y) >= 2 && x.max(y) >= 3 && x * 4 <= nx && y * 4 <= ny {
        EditAudio::Minority
    } else {
        EditAudio::Insufficient
    }
}

/// pHash 오프-대각선 바닥(`views_offmin`) 상한. 이 이하일 때만 정적 배경 의심 쌍으로 본다.
pub(crate) const PHASH_MAX_OFFMIN: f64 = VOTE_DISTANCE as f64;
/// 학습 임베딩 오프-대각선 최대 코사인 중앙값(`learned_offmax`) 하한. 이 이상일 때만 정적 배경
/// 의심 쌍으로 본다.
pub(crate) const LEARNED_MIN_OFFMAX: f32 = 0.70;
/// 전역 최적 오디오 정렬의 전체 겹침 비트 일치율 하한(이상일 때 오디오 확인 → 유지).
pub(crate) const MIN_WHOLE_SIM: f64 = 0.75;
/// 40워드(약 5초) 연속 유효 구간 최대 비트 일치율 하한(부분 복사본 보호; 이상일 때 유지).
pub(crate) const MIN_WIN40_SIM: f64 = 0.80;
/// 비교 가능한 유효 오디오 워드 수 하한(미만이면 기권 → 유지).
pub(crate) const MIN_WORDS: usize = 24;

pub(crate) const OFF_MARGIN_MS: i64 = 10_000;
pub(crate) const SHORT_OFF_MARGIN_MS: i64 = 5_000;
pub(crate) const LEARNED_OFF_MARGIN_S: isize = 10;
pub(crate) const VOTE_DISTANCE: u32 = 10;
pub(crate) const MIN_OFF_SCENES: usize = 3;
pub(crate) const WIN40_WORDS: usize = 40;
/// 이 쌍 곱(워드 수 × 워드 수) 이하이면 모든 시차를 직접 주사한다(약 6.5분 × 6.5분 이하).
pub(crate) const MAX_EXHAUSTIVE_WORD_PAIRS: usize = 10_000_000;
/// 긴 파일에서 후보 시차 주변으로 좁혀 탐색하는 반폭(워드, 약 ±30초).
pub(crate) const LONG_FILE_HALF_WINDOW: i64 = 240;

pub(crate) fn has_min_valid_audio(fp: &AudioFingerprint) -> bool {
    let mut count = 0usize;
    for &valid in &fp.valid {
        if valid {
            count += 1;
            if count >= MIN_WORDS {
                return true;
            }
        }
    }
    false
}

fn has_usable_audio_pair(a: Option<&AudioFingerprint>, b: Option<&AudioFingerprint>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    has_min_valid_audio(a) && has_min_valid_audio(b)
}

/// Short excerpts cannot supply the long continuation used by the series detector.
/// Require two consecutive strong opening windows followed by sustained disagreement.
#[must_use]
pub fn divergent_short_opening(
    a: &AudioFingerprint,
    b: &AudioFingerprint,
    coverage_x1000: u32,
) -> bool {
    let (short, long) = if a.words.len() <= b.words.len() {
        (a, b)
    } else {
        (b, a)
    };
    let n = short.words.len();
    if coverage_x1000 > 900
        || !(88..=160).contains(&n)
        || long.words.len() > 1024
        || short.valid.len() != n
        || long.valid.len() != long.words.len()
        || !short.valid.iter().all(|v| *v)
    {
        return false;
    }
    let mut found = false;
    for (offset, window) in long.words.windows(n).enumerate() {
        let errors = |range: std::ops::Range<usize>| {
            range
                .map(|i| (short.words[i] ^ window[i]).count_ones())
                .sum::<u32>()
        };
        if errors(0..48) > 48 * 4 || errors(48..72) > 24 * 4 {
            continue;
        }
        // Abstain on ambiguous repetitions, missing data or a plausible complete copy.
        if offset > 96
            || !long.valid[offset..offset + n].iter().all(|v| *v)
            || errors(n - 16..n) * 100 <= 35 * 32 * 16
            || errors(n - 8..n) * 100 <= 35 * 32 * 8
        {
            return false;
        }
        found = true;
    }
    found
}

/// pHash 경로(`near`/`whole`/`partial`)에서 공유하는 사전 로드 입력.
pub(crate) struct PhashGateInputs {
    silent: Vec<FileId>,
    panels: SilentPanels,
    view_scenes: HashMap<FileId, Vec<ViewScene>>,
    audio: HashMap<FileId, AudioFingerprint>,
}

impl PhashGateInputs {
    // A sparse montage can accumulate unrelated votes at many offsets.
    // Without audio, require local evidence on the reported diagonal.
    pub(crate) fn scattered_silent(&self, hit: &crate::partial::ClipMatch) -> bool {
        let a = &hit.alignment;
        if a.coverage_x1000 < 400
            && self.silent.binary_search(&hit.clip).is_ok()
            && self.silent.binary_search(&a.source).is_ok()
            && let Some((clip, source)) = self
                .view_scenes
                .get(&hit.clip)
                .zip(self.view_scenes.get(&a.source))
            && fragmented_peers(clip, source, a.source_offset, |_, scene| *scene)
        {
            return true;
        }
        if (8..=20).contains(&a.clip_scenes)
            && a.matched_scenes <= a.clip_scenes / 2
            && self.silent.binary_search(&hit.clip).is_ok()
            && self.silent.binary_search(&a.source).is_ok()
            && let Some((clip, source)) = self
                .view_scenes
                .get(&hit.clip)
                .zip(self.view_scenes.get(&a.source))
        {
            return silent_panel::unsupported_short(clip, source);
        }
        if a.clip_scenes < 40
            || a.matched_scenes.saturating_mul(4) >= a.clip_scenes
            || has_usable_audio_pair(self.audio.get(&hit.clip), self.audio.get(&a.source))
        {
            return false;
        }
        let Some((clip, source)) = self
            .view_scenes
            .get(&hit.clip)
            .zip(self.view_scenes.get(&a.source))
        else {
            return false;
        };
        if clip.last().is_none_or(|v| v.timestamp_ms < 60_000) {
            return false;
        }
        let mut recent = 0_u16;
        for scene in clip {
            let target = scene.timestamp_ms.saturating_add(a.source_offset);
            let start = source.partition_point(|v| v.timestamp_ms < target.saturating_sub(2000));
            let matched = source[start..]
                .iter()
                .take_while(|v| v.timestamp_ms <= target.saturating_add(2000))
                .any(|v| views_dist(scene, v) <= VOTE_DISTANCE);
            recent = ((recent << 1) | u16::from(matched)) & 0x7ff;
            if recent.count_ones() >= 6 {
                return false;
            }
        }
        true
    }

    // The same show can have identical opening credits followed by unrelated
    // material. Only discount a head alignment if audio confirms the prefix
    // and independently rejects the rest, including rearranged segments.
    #[allow(clippy::many_single_char_names)] // Paired sequence and coordinate notation.
    pub(crate) fn opening_only(&self, m: &crate::partial::ClipMatch) -> bool {
        let a = &m.alignment;
        let Some((x, y)) = self.audio.get(&m.clip).zip(self.audio.get(&a.source)) else {
            return false;
        };
        if rejects_partial_audio(x, y, a, None) {
            return true;
        }
        let end = a.clip_end_ms.max(a.end_ms);
        if a.clip_start_ms.max(a.start_ms) > 8000
            || end.saturating_mul(5) >= x.duration_ms.min(y.duration_ms).saturating_mul(2)
            || ![x, y].iter().all(|f| (320..=960).contains(&f.words.len()))
        {
            return false;
        }
        let cut = usize::try_from(offset_ms_to_delta(i64::try_from(end).unwrap_or_default()))
            .unwrap_or_default();
        if cut < WIN40_WORDS || cut + WIN40_WORDS > x.words.len().min(y.words.len()) {
            return false;
        }
        let section = |f: &AudioFingerprint, start: usize, end: usize| AudioFingerprint {
            duration_ms: f.duration_ms,
            words: f.words[start..end].to_vec(),
            valid: f.valid[start..end].to_vec(),
        };
        let (p, q) = (section(x, 0, cut), section(y, 0, cut));
        if local_hits(&p, &q).0 < 2 {
            return false;
        }
        let (r, s) = (
            section(x, cut, x.words.len()),
            section(y, cut, y.words.len()),
        );
        audio_rejects(Some(&r), Some(&s), Some(0)) && local_hits(&r, &s).0 == 0
    }
    #[must_use]
    pub(crate) fn rejects_voted(&self, a: FileId, b: FileId) -> bool {
        if self.panels.rejects(a, b) {
            return true;
        }
        let (Some(sa), Some(sb)) = (self.view_scenes.get(&a), self.view_scenes.get(&b)) else {
            return false;
        };
        rejects_phash_voted(sa, sb, self.audio.get(&a), self.audio.get(&b))
    }

    #[must_use]
    pub(crate) fn rejects_at_offset(&self, clip: FileId, source: FileId, offset_ms: i64) -> bool {
        if self.panels.rejects(clip, source) {
            return true;
        }
        let (Some(sc), Some(ss)) = (self.view_scenes.get(&clip), self.view_scenes.get(&source))
        else {
            return false;
        };
        if !has_usable_audio_pair(self.audio.get(&clip), self.audio.get(&source)) {
            return ambiguous_trace(sc, ss, offset_ms);
        }
        rejects_phash_at_offset(
            sc,
            ss,
            offset_ms,
            self.audio.get(&clip),
            self.audio.get(&source),
        )
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct PhashGateDecisionCache {
    at_offset: HashMap<(FileId, FileId, i64), bool>,
    audio_states: HashMap<FileId, Option<blake3::Hash>>,
}

impl PhashGateDecisionCache {
    #[must_use]
    pub(crate) fn at_offset(&self, clip: FileId, source: FileId, offset_ms: i64) -> Option<bool> {
        self.at_offset.get(&(clip, source, offset_ms)).copied()
    }

    pub(crate) fn insert_at_offset(
        &mut self,
        clip: FileId,
        source: FileId,
        offset_ms: i64,
        rejects: bool,
    ) {
        self.at_offset.insert((clip, source, offset_ms), rejects);
    }

    pub(crate) fn invalidate_files(&mut self, changed: &std::collections::BTreeSet<FileId>) {
        self.at_offset
            .retain(|&(clip, source, _), _| !changed.contains(&clip) && !changed.contains(&source));
    }

    pub(crate) fn invalidate_file(&mut self, file_id: FileId) {
        self.at_offset
            .retain(|&(clip, source, _), _| clip != file_id && source != file_id);
    }

    pub(crate) fn refresh_audio_states(&mut self, db: &Database, ids: &[FileId]) -> Result<()> {
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut states: HashMap<FileId, Option<blake3::Hash>> =
            ids.iter().map(|&id| (id, None)).collect();
        for signal in FingerprintSignalsRepo::new(db.conn()).get_by_ids(&ids)? {
            states.insert(
                signal.file_id,
                signal.audio_fingerprint.as_deref().map(blake3::hash),
            );
        }
        for (file_id, state) in states {
            // Decisions are only inserted after both endpoints have been refreshed.
            if self
                .audio_states
                .insert(file_id, state)
                .is_some_and(|old| old != state)
            {
                self.invalidate_file(file_id);
            }
        }
        Ok(())
    }
}

/// pHash 경로(`near`/`whole`/`partial`) 공통 입력 로더.
///
/// 전체 무음이 확인된 파일만 무음 전용 패널 검사에 추가한다.
/// `prefer_partial`이면 `partial` 블롭을 우선 쓰고, 없는 파일만 `tier2`로 폴백한다.
pub(crate) fn load_phash_inputs(
    db: &Database,
    ids: &[FileId],
    prefer_partial: bool,
) -> Result<Option<PhashGateInputs>> {
    load_gate_inputs(db, ids, prefer_partial, false)
}

pub(crate) fn load_gate_inputs(
    db: &Database,
    ids: &[FileId],
    prefer_partial: bool,
    include_silent: bool,
) -> Result<Option<PhashGateInputs>> {
    if ids.len() < 2 {
        return Ok(None);
    }
    let mut audio = HashMap::new();
    let mut silent = Vec::new();
    let mut short_candidates = Vec::new();
    for sig in FingerprintSignalsRepo::new(db.conn()).get_by_ids(ids)? {
        match sig
            .audio_fingerprint
            .as_deref()
            .and_then(AudioSidecar::decode)
        {
            Some(AudioSidecar::Silent) => silent.push(sig.file_id),
            Some(AudioSidecar::Analyzed(fp)) if has_min_valid_audio(&fp) => {
                audio.insert(sig.file_id, fp);
            }
            Some(AudioSidecar::Unavailable) => short_candidates.push(sig.file_id),
            Some(AudioSidecar::Analyzed(_)) | None => {}
        }
    }
    // Short repetitive clips need visual anchors even when audio cannot be decoded.
    // Keep the silence-only motion and montage checks restricted to confirmed silence.
    short_candidates.extend_from_slice(&silent);
    if !include_silent && audio.len() < 2 && short_candidates.len() < 2 {
        return Ok(None);
    }
    silent.sort_unstable();
    let mut panels = SilentPanels::load(db, &silent)?;
    panels.load_short(db, &short_candidates)?;
    let mut audio_ids: Vec<FileId> = if include_silent {
        ids.to_vec()
    } else {
        audio.keys().copied().collect()
    };
    audio_ids.sort_unstable();
    let fp_repo = FingerprintsRepo::new(db.conn());
    let mut view_scenes = HashMap::with_capacity(audio_ids.len());
    if prefer_partial {
        for (file_id, blob) in fp_repo.get_active_partial_by_ids(&audio_ids)? {
            if let Some(vs) = decode_view_scenes(&blob) {
                view_scenes.insert(file_id, vs);
            }
        }
        let missing: Vec<FileId> = audio_ids
            .iter()
            .copied()
            .filter(|id| !view_scenes.contains_key(id))
            .collect();
        if !missing.is_empty() {
            for (file_id, blob) in fp_repo.get_active_tier2_by_ids(&missing)? {
                if let Some(vs) = decode_view_scenes(&blob) {
                    view_scenes.insert(file_id, vs);
                }
            }
        }
    } else {
        for (file_id, blob) in fp_repo.get_active_tier2_by_ids(&audio_ids)? {
            if let Some(vs) = decode_view_scenes(&blob) {
                view_scenes.insert(file_id, vs);
            }
        }
    }
    Ok(Some(PhashGateInputs {
        silent,
        panels,
        view_scenes,
        audio,
    }))
}

/// 한 장면의 시각(ms)과 6개 뷰(full, crop85, crop70, mirror full, mirror crop85, mirror crop70; 0 = 없음).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewScene {
    pub(crate) timestamp_ms: i64,
    pub(crate) views: [u64; 6],
}

/// 저장된 tier2/partial blob에서 `ViewScene` 목록을 만든다(`phash == 0` 제외).
fn decode_view_scenes(blob: &[u8]) -> Option<Vec<ViewScene>> {
    let (fp, crops, mirrors) = decode_tier2_with_views(blob).ok()?;
    Some(
        fp.scenes
            .iter()
            .enumerate()
            .filter(|(_, s)| s.phash != 0)
            .map(|(i, s)| {
                let c = crops.get(i).copied().unwrap_or([0, 0]);
                let m = mirrors.get(i).copied().unwrap_or([0, 0, 0]);
                ViewScene {
                    timestamp_ms: i64::try_from(s.timestamp_ms).unwrap_or(i64::MAX),
                    views: [s.phash, c[0], c[1], m[0], m[1], m[2]],
                }
            })
            .collect(),
    )
}

// Union coverage can stitch together a series of unrelated static shots.
// Require twelve changes in a 36-second window on one diagonal. A scene
// may vote only once, and both pictures must change before another vote.
fn fragmented_peers<T>(
    clip: &[T],
    source: &[T],
    offset: i64,
    scene: impl Fn(usize, &T) -> ViewScene,
) -> bool {
    let duration = |track: &[T]| {
        track.last().map_or(0, |last| {
            scene(track.len() - 1, last)
                .timestamp_ms
                .saturating_add(1000)
        })
    };
    let (a, b) = (duration(clip), duration(source));
    if a.min(b) < 90_000 || a.min(b).saturating_mul(5) < a.max(b).saturating_mul(4) {
        return false;
    }
    let supported = |lag: i64| {
        let mut next = 0;
        let mut previous = (0, 0);
        let mut times = [0; 12];
        let mut votes = 0;
        for (i, item) in clip.iter().enumerate() {
            let x = scene(i, item);
            if x.views[0] == 0 || hd(previous.0, x.views[0]) < VOTE_DISTANCE {
                continue;
            }
            let target = x.timestamp_ms.saturating_add(lag);
            for (j, other) in source.iter().enumerate().skip(next) {
                let y = scene(j, other);
                if y.timestamp_ms < target.saturating_sub(1000) {
                    next = j + 1;
                    continue;
                }
                if y.timestamp_ms > target.saturating_add(1000) {
                    break;
                }
                if y.views[0] == 0
                    || hd(previous.1, y.views[0]) < VOTE_DISTANCE
                    || views_dist(&x, &y) > 16
                {
                    continue;
                }
                next = j + 1;
                previous = (x.views[0], y.views[0]);
                times[votes % times.len()] = x.timestamp_ms;
                votes += 1;
                if votes >= times.len()
                    && x.timestamp_ms.saturating_sub(times[votes % times.len()]) < 36_000
                {
                    return true;
                }
                break;
            }
        }
        false
    };
    // Re-encodes often preserve the timeline even when a repeated shot wins the offset vote.
    !supported(offset) && (offset == 0 || !supported(0))
}

fn rejects_silent_montage(
    clip: &LearnedSequence,
    source: &LearnedSequence,
    alignment: &crate::partial::ClipAlignment,
) -> bool {
    alignment.coverage_x1000 < 400
        && fragmented_peers(
            clip.sample_phashes(),
            source.sample_phashes(),
            alignment.source_offset,
            |i, &hash| ViewScene {
                timestamp_ms: i64::try_from(i).unwrap_or(i64::MAX).saturating_mul(1000),
                views: [hash, 0, 0, 0, 0, 0],
            },
        )
}

/// Apply audio checks and require coherent visual changes for sparse silent peers.
#[must_use]
pub fn rejects_learned_alignment(
    clip: &LearnedSequence,
    source: &LearnedSequence,
    alignment: &crate::partial::ClipAlignment,
    audio_clip: Option<&AudioFingerprint>,
    audio_source: Option<&AudioFingerprint>,
    both_silent: bool,
) -> bool {
    rejects_learned(
        clip,
        source,
        alignment.source_offset,
        audio_clip,
        audio_source,
    ) || (both_silent && rejects_silent_montage(clip, source, alignment))
}

#[inline]
fn hd(x: u64, y: u64) -> u32 {
    if x == 0 || y == 0 {
        64
    } else {
        (x ^ y).count_ones()
    }
}

#[inline]
pub(crate) fn views_dist(a: &ViewScene, b: &ViewScene) -> u32 {
    let mut d = hd(a.views[0], b.views[0]);
    for k in 1..6 {
        d = d
            .min(hd(a.views[0], b.views[k]))
            .min(hd(a.views[k], b.views[0]));
    }
    d
}

#[allow(clippy::cast_precision_loss)]
pub(crate) fn median_u32(v: &mut [u32]) -> f64 {
    v.sort_unstable();
    let n = v.len();
    if n % 2 == 1 {
        f64::from(v[n / 2])
    } else {
        f64::from(v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

pub(crate) fn median_f32(v: &mut [f32]) -> f32 {
    v.sort_unstable_by(f32::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) * 0.5
    }
}

/// Computes `(step_left, step_right)` so `ceil(left / step_l) * ceil(right / step_r) <= max_pairs`.
/// Returns `(1, 1)` whenever `left_len * right_len <= max_pairs`.
pub(crate) fn stride_for_pair_cap(
    left_len: usize,
    right_len: usize,
    max_pairs: usize,
) -> (usize, usize) {
    let cap = max_pairs.max(1);
    if left_len == 0 || right_len == 0 || left_len.saturating_mul(right_len) <= cap {
        return (1, 1);
    }
    let mut step_l = 1usize;
    let mut step_r = 1usize;
    while left_len
        .div_ceil(step_l)
        .saturating_mul(right_len.div_ceil(step_r))
        > cap
    {
        if left_len.div_ceil(step_l) >= right_len.div_ceil(step_r) {
            step_l += 1;
        } else {
            step_r += 1;
        }
    }
    (step_l, step_r)
}

/// `offset_ms`(clip 시각 + `offset_ms` = source 시각) 기준 오프-대각선 바닥(`views_offmin`) 중앙값.
fn views_offmin_at(clip: &[ViewScene], source: &[ViewScene], offset_ms: i64) -> Option<f64> {
    views_offmin_at_impl(clip, source, offset_ms, (1, 1), None)
        .ok()
        .flatten()
}

/// Cancellable, pair-capped variant of `views_offmin_at` for read-only comparison evidence.
pub(crate) fn views_offmin_at_cancellable(
    clip: &[ViewScene],
    source: &[ViewScene],
    offset_ms: i64,
    max_pairs: usize,
    cancel: &AtomicBool,
) -> Result<Option<f64>> {
    let strides = stride_for_pair_cap(clip.len(), source.len(), max_pairs);
    views_offmin_at_impl(clip, source, offset_ms, strides, Some(cancel))
}

fn views_offmin_at_impl(
    clip: &[ViewScene],
    source: &[ViewScene],
    offset_ms: i64,
    strides: (usize, usize),
    cancel: Option<&AtomicBool>,
) -> Result<Option<f64>> {
    if clip.len() < MIN_OFF_SCENES {
        return Ok(None);
    }
    // A short clip can have too few scenes outside ±10 s. Only then try
    // ±5 s, still requiring three distinct clip scenes as evidence.
    if let Some(v) =
        offmin_with_margin_impl(clip, source, offset_ms, OFF_MARGIN_MS, strides, cancel)?
    {
        return Ok(Some(v));
    }
    offmin_with_margin_impl(
        clip,
        source,
        offset_ms,
        SHORT_OFF_MARGIN_MS,
        strides,
        cancel,
    )
}

fn offmin_with_margin_impl(
    clip: &[ViewScene],
    source: &[ViewScene],
    offset_ms: i64,
    margin_ms: i64,
    (step_c, step_s): (usize, usize),
    cancel: Option<&AtomicBool>,
) -> Result<Option<f64>> {
    let mut offs = Vec::with_capacity(clip.len().div_ceil(step_c));
    for (row, sc) in clip.iter().step_by(step_c).enumerate() {
        if row % 16 == 0
            && let Some(flag) = cancel
        {
            crate::check_evidence_cancel(flag)?;
        }
        let mut off = u32::MAX;
        for ss in source.iter().step_by(step_s) {
            if (ss
                .timestamp_ms
                .saturating_sub(sc.timestamp_ms)
                .saturating_sub(offset_ms))
            .abs()
                > margin_ms
            {
                off = off.min(views_dist(sc, ss));
            }
        }
        if off != u32::MAX {
            offs.push(off);
        }
    }
    if offs.len() < MIN_OFF_SCENES {
        return Ok(None);
    }
    Ok(Some(median_u32(&mut offs)))
}

fn voted_offset_ms(clip: &[ViewScene], source: &[ViewScene]) -> Option<i64> {
    voted_offset_ms_impl(clip, source, VOTE_DISTANCE, (1, 1), None)
        .ok()
        .flatten()
}

/// Cancellable, pair-capped variant of `voted_offset_ms` for read-only comparison evidence.
pub(crate) fn voted_offset_ms_cancellable(
    clip: &[ViewScene],
    source: &[ViewScene],
    max_distance: u32,
    max_pairs: usize,
    cancel: &AtomicBool,
) -> Result<Option<i64>> {
    let strides = stride_for_pair_cap(clip.len(), source.len(), max_pairs);
    voted_offset_ms_impl(clip, source, max_distance, strides, Some(cancel))
}

fn voted_offset_ms_impl(
    clip: &[ViewScene],
    source: &[ViewScene],
    max_distance: u32,
    (step_c, step_s): (usize, usize),
    cancel: Option<&AtomicBool>,
) -> Result<Option<i64>> {
    let mut votes: HashMap<i64, u32> = HashMap::new();
    for (row, sc) in clip.iter().step_by(step_c).enumerate() {
        if row % 16 == 0
            && let Some(flag) = cancel
        {
            crate::check_evidence_cancel(flag)?;
        }
        for ss in source.iter().step_by(step_s) {
            if views_dist(sc, ss) <= max_distance {
                let bin = (ss
                    .timestamp_ms
                    .saturating_sub(sc.timestamp_ms)
                    .saturating_add(500))
                .div_euclid(1_000);
                *votes.entry(bin).or_default() += 1;
            }
        }
    }
    Ok(votes
        .keys()
        .map(|&k| {
            let s: u32 = (k - 1..=k + 1)
                .map(|x| votes.get(&x).copied().unwrap_or(0))
                .sum();
            (s, -k.abs(), k)
        })
        .max()
        .map(|(_, _, bin)| bin.saturating_mul(1_000)))
}

pub(crate) fn offset_ms_to_delta(offset_ms: i64) -> i64 {
    let num = i128::from(offset_ms) * i128::from(SAMPLE_RATE) / 1_000;
    let d = (num + i128::from(HOP_SAMPLES) / 2).div_euclid(i128::from(HOP_SAMPLES));
    i64::try_from(d).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShiftOutcome {
    Confirmed {
        similarity_x1000: u32,
    },
    NotConfirmed {
        compared: usize,
        best_sim_x1000: u32,
    },
}

/// Shared audio confirmation / mismatch outcome used by both `audio_rejects` and UI evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioPairEval {
    Confirmed { similarity_x1000: u32 },
    Mismatch { similarity_x1000: u32 },
    Unavailable,
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn eval_shift(a: &AudioFingerprint, b: &AudioFingerprint, delta: i64) -> ShiftOutcome {
    eval_window::<WIN40_WORDS>(a, b, delta, MIN_WIN40_SIM)
}

/// Shared final audio check for visual and learned partial alignments.
/// Optional sequences are ordered as (clip, source).
#[must_use]
pub fn rejects_partial_audio(
    a: &AudioFingerprint,
    b: &AudioFingerprint,
    hit: &crate::partial::ClipAlignment,
    sequences: Option<(&LearnedSequence, &LearnedSequence)>,
) -> bool {
    if divergent_short_opening(a, b, hit.coverage_x1000) {
        return true;
    }
    let short = a.words.len().min(b.words.len());
    let long = a.words.len().max(b.words.len());
    let votes = hit.matched_scenes;
    let span = hit
        .clip_end_ms
        .saturating_sub(hit.clip_start_ms)
        .min(hit.end_ms.saturating_sub(hit.start_ms));
    if votes < 3 || votes >= hit.clip_scenes || span < 7000 || short < MIN_WORDS || long > 1024 {
        return false;
    }
    // For longer files require sparse votes and a source with room for another
    // copy, or a repeated subject that cannot localize the proposed match.
    let excerpt = long >= 2 * short;
    let sparse = votes <= 7
        && (short <= 320 || excerpt)
        && (short <= 160
            || (hit.clip_scenes >= 3 * votes && span >= 3000 * u64::try_from(votes).unwrap_or(7)));
    let ambiguous = || {
        excerpt
            && hit.coverage_x1000 < 400
            && sequences.is_some_and(|(clip, source)| repeated_span(clip, source, hit))
    };
    (sparse || ambiguous()) && no_shared_audio_window(a, b)
}

// A sample that agrees with most of the source is poor evidence for its
// particular timestamp. Only inspect the alleged overlap, not the entire file.
fn repeated_span(
    clip: &LearnedSequence,
    source: &LearnedSequence,
    hit: &crate::partial::ClipAlignment,
) -> bool {
    let (Ok(start), Ok(end)) = (
        usize::try_from(hit.clip_start_ms / 1000),
        usize::try_from(hit.clip_end_ms / 1000),
    ) else {
        return false;
    };
    if start >= end || end >= clip.len() || source.len() > 128 {
        return false;
    }
    let mut repeated = 0;
    let mut observed = 0;
    for i in start..=end {
        if !clip.is_informative_at(i) {
            continue;
        }
        observed += 1;
        let similar = (0..source.len())
            .filter(|&j| {
                source.is_informative_at(j) && clip.cosine(i, source, j) >= LEARNED_MIN_OFFMAX
            })
            .count();
        repeated += usize::from(similar * 2 > source.len());
    }
    observed >= MIN_OFF_SCENES && repeated * 2 > observed
}

// Preserve even two seconds of shared sound at any offset.
fn no_shared_audio_window(a: &AudioFingerprint, b: &AudioFingerprint) -> bool {
    if [a, b]
        .iter()
        .any(|f| f.words.len() > 1024 || f.valid.len() != f.words.len())
    {
        return false;
    }
    let na = i64::try_from(a.words.len()).unwrap_or_default();
    let nb = i64::try_from(b.words.len()).unwrap_or_default();
    let mut adequate = false;
    for delta in 16 - na..=nb - 16 {
        match eval_window::<16>(a, b, delta, MIN_WHOLE_SIM) {
            ShiftOutcome::Confirmed { .. } => return false,
            ShiftOutcome::NotConfirmed { compared, .. } => adequate |= compared >= MIN_WORDS,
        }
    }
    adequate
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn eval_window<const WIDTH: usize>(
    a: &AudioFingerprint,
    b: &AudioFingerprint,
    delta: i64,
    threshold: f64,
) -> ShiftOutcome {
    let na = i64::try_from(a.words.len()).unwrap_or(i64::MAX);
    let nb = i64::try_from(b.words.len()).unwrap_or(i64::MAX);
    let i0 = 0_i64.max(-delta);
    let i1 = na.min(nb - delta);
    if i1 <= i0 {
        return ShiftOutcome::NotConfirmed {
            compared: 0,
            best_sim_x1000: 0,
        };
    }
    let Ok(i0_u) = usize::try_from(i0) else {
        return ShiftOutcome::NotConfirmed {
            compared: 0,
            best_sim_x1000: 0,
        };
    };
    let Ok(i1_u) = usize::try_from(i1) else {
        return ShiftOutcome::NotConfirmed {
            compared: 0,
            best_sim_x1000: 0,
        };
    };
    let Ok(j0_u) = usize::try_from(i0 + delta) else {
        return ShiftOutcome::NotConfirmed {
            compared: 0,
            best_sim_x1000: 0,
        };
    };

    let mut compared = 0usize;
    let mut equal_bits = 0u64;
    let mut ring = [0u8; WIDTH];
    let mut win_sum = 0u32;
    let mut best_win_sum = 0u32;
    let threshold_bits = (threshold * (WIDTH as f64 * 32.0)).ceil() as u32;

    for offset in 0..(i1_u - i0_u) {
        let i = i0_u + offset;
        let j = j0_u + offset;
        if !(a.valid[i] && b.valid[j]) {
            continue;
        }
        let eq = u8::try_from(32 - (a.words[i] ^ b.words[j]).count_ones()).unwrap_or(0);
        equal_bits += u64::from(eq);
        let slot = compared % WIDTH;
        if compared >= WIDTH {
            win_sum -= u32::from(ring[slot]);
        }
        ring[slot] = eq;
        win_sum += u32::from(eq);
        compared += 1;
        if compared >= WIDTH {
            best_win_sum = best_win_sum.max(win_sum);
            if win_sum >= threshold_bits {
                let win_x1000 =
                    u32::try_from(u64::from(win_sum) * 1_000 / (WIDTH as u64 * 32)).unwrap_or(1000);
                return ShiftOutcome::Confirmed {
                    similarity_x1000: win_x1000,
                };
            }
        }
    }
    if compared >= MIN_WORDS {
        let whole_sim = equal_bits as f64 / (compared as f64 * 32.0);
        let whole_x1000 = u32::try_from(equal_bits * 1_000 / (compared as u64 * 32)).unwrap_or(0);
        let win_x1000 =
            u32::try_from(u64::from(best_win_sum) * 1_000 / (WIDTH as u64 * 32)).unwrap_or(0);
        let best_sim_x1000 = whole_x1000.max(win_x1000);
        if whole_sim >= MIN_WHOLE_SIM {
            return ShiftOutcome::Confirmed {
                similarity_x1000: best_sim_x1000,
            };
        }
        return ShiftOutcome::NotConfirmed {
            compared,
            best_sim_x1000,
        };
    }
    ShiftOutcome::NotConfirmed {
        compared,
        best_sim_x1000: 0,
    }
}

/// Evaluates whether two audio fingerprints confirm or reject each other using the
/// exact same shift search and thresholds as `audio_rejects`.
pub(crate) fn evaluate_audio_pair(
    a: Option<&AudioFingerprint>,
    b: Option<&AudioFingerprint>,
    hint_offset_ms: Option<i64>,
    cancel: Option<&AtomicBool>,
) -> Result<AudioPairEval> {
    if let Some(flag) = cancel {
        crate::check_evidence_cancel(flag)?;
    }
    let (Some(a), Some(b)) = (a, b) else {
        return Ok(AudioPairEval::Unavailable);
    };
    if !has_min_valid_audio(a) || !has_min_valid_audio(b) {
        return Ok(AudioPairEval::Unavailable);
    }
    let na = i64::try_from(a.words.len()).unwrap_or(i64::MAX);
    let nb = i64::try_from(b.words.len()).unwrap_or(i64::MAX);
    let min_w = i64::try_from(MIN_WORDS).unwrap_or(i64::MAX);
    let d_min = -(na - min_w);
    let d_max = nb - min_w;
    if d_min > d_max {
        return Ok(AudioPairEval::Unavailable);
    }

    let mut max_compared = 0usize;
    let mut best_sim_x1000 = 0u32;
    let mut probe = |delta: i64| -> Option<u32> {
        if delta < d_min || delta > d_max {
            return None;
        }
        match eval_shift(a, b, delta) {
            ShiftOutcome::Confirmed { similarity_x1000 } => Some(similarity_x1000),
            ShiftOutcome::NotConfirmed {
                compared,
                best_sim_x1000: sim,
            } => {
                max_compared = max_compared.max(compared);
                if compared >= MIN_WORDS {
                    best_sim_x1000 = best_sim_x1000.max(sim);
                }
                None
            }
        }
    };

    // 1) 빠른 경로: 힌트 주변 ±4초와 시차 0을 먼저 확인해 진짜 복사본을 즉시 통과시킨다.
    if let Some(hint) = hint_offset_ms {
        let d0 = offset_ms_to_delta(hint);
        for s in -32..=32 {
            if let Some(sim) = probe(d0 + s) {
                return Ok(AudioPairEval::Confirmed {
                    similarity_x1000: sim,
                });
            }
        }
    }
    if let Some(sim) = probe(0) {
        return Ok(AudioPairEval::Confirmed {
            similarity_x1000: sim,
        });
    }

    // 2) 전체 시차 탐색(정적 대담은 시각 시차가 5~50초 틀어질 수 있다).
    if a.words.len().saturating_mul(b.words.len()) <= MAX_EXHAUSTIVE_WORD_PAIRS {
        for (idx, delta) in (d_min..=d_max).enumerate() {
            if idx % 64 == 0
                && let Some(flag) = cancel
            {
                crate::check_evidence_cancel(flag)?;
            }
            if let Some(sim) = probe(delta) {
                return Ok(AudioPairEval::Confirmed {
                    similarity_x1000: sim,
                });
            }
        }
    } else {
        // 매우 긴 파일은 Chromaprint 역색인 후보 시차와 힌트·0 주변 ±30초만 탐색한다.
        let mut centers = vec![0i64];
        if let Some(hint) = hint_offset_ms {
            centers.push(offset_ms_to_delta(hint));
        }
        for c in route_candidates(&[(FileId(1), a.clone()), (FileId(2), b.clone())]) {
            if let Some(off) = c.offset_hint_ms {
                centers.push(offset_ms_to_delta(off));
            }
        }
        for center in centers {
            if let Some(flag) = cancel {
                crate::check_evidence_cancel(flag)?;
            }
            for s in -LONG_FILE_HALF_WINDOW..=LONG_FILE_HALF_WINDOW {
                if let Some(sim) = probe(center + s) {
                    return Ok(AudioPairEval::Confirmed {
                        similarity_x1000: sim,
                    });
                }
            }
        }
    }

    // 비교 가능한 동시 유효 오디오가 부족하면 보류(거부하지 않음).
    if max_compared >= MIN_WORDS {
        Ok(AudioPairEval::Mismatch {
            similarity_x1000: best_sim_x1000,
        })
    } else {
        Ok(AudioPairEval::Unavailable)
    }
}

/// 양쪽 오디오 지문이 모두 충분하고(`>= MIN_WORDS`), 어떤 유효 시차에서도 확인 기준(`MIN_WHOLE_SIM`
/// 또는 40워드 창 `MIN_WIN40_SIM`)에 도달하지 못하면 `true`(거부). 근거가 부족하면 `false`(보류).
fn audio_rejects(
    a: Option<&AudioFingerprint>,
    b: Option<&AudioFingerprint>,
    hint_offset_ms: Option<i64>,
) -> bool {
    matches!(
        evaluate_audio_pair(a, b, hint_offset_ms, None),
        Ok(AudioPairEval::Mismatch { .. })
    )
}

// A replacement soundtrack can disagree even with a visually identical clip.
// Count each distinct full-frame hash once (last occurrence), so a single
// repeating background cannot dominate. The visual hint itself may be wrong.
fn same_visual_trace(
    a: impl Iterator<Item = (u64, i64)>,
    b: impl Iterator<Item = (u64, i64)>,
) -> bool {
    let a: HashMap<_, _> = a.filter(|&(h, _)| h != 0).collect();
    let b: HashMap<_, _> = b.filter(|&(h, _)| h != 0).collect();
    let required = (a.len().min(b.len()) * 2).div_ceil(3).max(MIN_OFF_SCENES);
    let mut votes = HashMap::new();
    a.into_iter().any(|(hash, t)| {
        let Some(&other) = b.get(&hash) else {
            return false;
        };
        let count = votes.entry(other - t).or_insert(0usize);
        *count += 1;
        *count >= required
    })
}

// A repeated backdrop also aligns well far away from the proposed offset.
// Require two independent alternatives for each hit; preserve a distinctive
// anchor or an exact visual trace, and abstain on insufficient evidence.
fn ambiguous_trace(clip: &[ViewScene], source: &[ViewScene], offset: i64) -> bool {
    if clip.len() < 6 || source.len() < 6 || same_visual_trace(view_trace(clip), view_trace(source))
    {
        return false;
    }
    let mut aliases = 0;
    for s in clip.iter().step_by(clip.len().div_ceil(64)) {
        let target = s.timestamp_ms.saturating_add(offset);
        let start = source.partition_point(|v| v.timestamp_ms < target.saturating_sub(2000));
        let Some(best) = source[start..]
            .iter()
            .take_while(|v| v.timestamp_ms <= target.saturating_add(2000))
            .map(|v| views_dist(s, v))
            .min()
            .filter(|&d| d <= VOTE_DISTANCE)
        else {
            continue;
        };
        let mut alternatives = source
            .iter()
            .filter(|v| v.timestamp_ms.abs_diff(target) > 5000 && views_dist(s, v) <= best + 2);
        let Some(first) = alternatives.next() else {
            return false;
        };
        if !alternatives.any(|v| v.timestamp_ms.abs_diff(first.timestamp_ms) > 3000) {
            return false;
        }
        aliases += 1;
    }
    if aliases < 3 {
        return false;
    }
    // A long source can contain many lookalikes for a genuine short
    // extract. Require widespread repetition within the extract too.
    let sampled = clip.iter().step_by(clip.len().div_ceil(64));
    let count = sampled.len();
    let repeated = sampled
        .filter(|s| {
            clip.iter()
                .filter(|v| {
                    v.timestamp_ms.abs_diff(s.timestamp_ms) > 5000
                        && views_dist(s, v) <= VOTE_DISTANCE
                })
                .nth(1)
                .is_some()
        })
        .count();
    repeated * 3 > count * 2
}

fn view_trace(scenes: &[ViewScene]) -> impl Iterator<Item = (u64, i64)> + '_ {
    scenes.iter().map(|s| (s.views[0], s.timestamp_ms))
}

fn sample_trace(seq: &LearnedSequence) -> impl Iterator<Item = (u64, i64)> + '_ {
    seq.sample_phashes()
        .iter()
        .enumerate()
        .map(|(i, &hash)| (hash, i64::try_from(i).unwrap_or(i64::MAX)))
}

/// pHash 경로(시차 알려짐: partial): `offset_ms = t_source - t_clip`.
#[must_use]
pub(crate) fn rejects_phash_at_offset(
    clip: &[ViewScene],
    source: &[ViewScene],
    offset_ms: i64,
    audio_clip: Option<&AudioFingerprint>,
    audio_source: Option<&AudioFingerprint>,
) -> bool {
    if !has_usable_audio_pair(audio_clip, audio_source) {
        return false;
    }
    if edit_audio(audio_clip, audio_source) == EditAudio::Minority {
        return !same_visual_trace(view_trace(clip), view_trace(source));
    }
    let Some(offmin) = views_offmin_at(clip, source, offset_ms) else {
        return false;
    };
    if offmin > PHASH_MAX_OFFMIN {
        return false;
    }
    audio_rejects(audio_clip, audio_source, Some(offset_ms))
        && !same_visual_trace(view_trace(clip), view_trace(source))
}

/// pHash 경로(시차 모름: near/whole): 6뷰 거리 `<= 10` 투표로 시차를 정해 정적 배경 의심 여부를 본다.
#[must_use]
pub(crate) fn rejects_phash_voted(
    a: &[ViewScene],
    b: &[ViewScene],
    audio_a: Option<&AudioFingerprint>,
    audio_b: Option<&AudioFingerprint>,
) -> bool {
    if !has_usable_audio_pair(audio_a, audio_b) {
        return false;
    }
    // Short static shots can yield too few hashes for reliable offset voting.
    // A lone scene cannot locate a match among several scenes.
    if a.len().min(b.len()) == 1
        && a.len().max(b.len()) >= MIN_OFF_SCENES
        && audio_a
            .zip(audio_b)
            .is_some_and(|(x, y)| no_shared_audio_window(x, y))
    {
        return true;
    }
    // Require sparse or repetitive scenes on both sides and usable audio.
    let static_shot = |v: &[ViewScene]| {
        !v.is_empty()
            && (v.len() <= MIN_OFF_SCENES
                || views_offmin_at(v, v, 0).is_some_and(|d| d <= PHASH_MAX_OFFMIN))
    };
    if audio_a.zip(audio_b).is_some_and(|(x, y)| {
        [x, y]
            .iter()
            .all(|f| (WIN40_WORDS..=120).contains(&f.words.len()))
    }) && static_shot(a)
        && static_shot(b)
        && audio_rejects(audio_a, audio_b, None)
        && !same_visual_trace(view_trace(a), view_trace(b))
    {
        return true;
    }
    let (clip, source, ac, asrc) = if a.len() <= b.len() {
        (a, b, audio_a, audio_b)
    } else {
        (b, a, audio_b, audio_a)
    };
    let Some(offset_ms) = voted_offset_ms(clip, source) else {
        return false;
    };
    rejects_phash_at_offset(clip, source, offset_ms, ac, asrc)
}

// Without audio, reject a ubiquitous background only when the proposed
// diagonal has no distinctive peaks. Limit this quadratic check to short clips.
fn ambiguous_samples(clip: &LearnedSequence, source: &LearnedSequence, offset: i64) -> bool {
    if clip.len() < 24
        || source.len() > 90
        || clip.len() > source.len()
        || same_visual_trace(sample_trace(clip), sample_trace(source))
    {
        return false;
    }
    let mut aliases = 0;
    let mut distinctive = 0;
    let mut displaced = 0;
    let mut distant_hits = 0;
    let mut strong_peak = false;
    for i in 0..clip.len() {
        if !clip.is_informative_at(i) {
            continue;
        }
        let target = i64::try_from(i)
            .unwrap_or_default()
            .saturating_add(offset.div_euclid(1000));
        let (mut local, mut distant) = (-1.0_f32, -1.0_f32);
        for j in 0..source.len() {
            if !source.is_informative_at(j) {
                continue;
            }
            match target.abs_diff(i64::try_from(j).unwrap_or_default()) {
                0..=1 => local = local.max(clip.cosine(i, source, j)),
                6.. => distant = distant.max(clip.cosine(i, source, j)),
                _ => {}
            }
        }
        if local >= 0.90 || local >= distant + 0.04 && local >= LEARNED_MIN_OFFMAX {
            distinctive += 1;
            if distinctive >= 3 {
                return false;
            }
        }
        aliases += usize::from(local >= LEARNED_MIN_OFFMAX && distant >= LEARNED_MIN_OFFMAX);
        displaced += usize::from(distant > local && local >= 0.0);
        distant_hits += usize::from(distant >= LEARNED_MIN_OFFMAX);
        strong_peak |= local.max(distant) >= 0.90;
    }
    // Common framing can produce sparse votes even when most samples fit
    // another time better. Three distinctive votes already returned above.
    aliases * 5 >= clip.len() * 4
        || (!strong_peak && distant_hits >= MIN_OFF_SCENES && displaced * 3 >= clip.len() * 2)
}

/// Cancellable, pair-capped off-diagonal static-background check for learned embeddings.
pub(crate) fn learned_offdiag_is_static_cancellable(
    clip: &LearnedSequence,
    source: &LearnedSequence,
    source_offset_ms: i64,
    max_pairs: usize,
    cancel: &AtomicBool,
) -> Result<bool> {
    let strides = stride_for_pair_cap(clip.len(), source.len(), max_pairs);
    learned_offdiag_is_static_impl(clip, source, source_offset_ms, strides, Some(cancel))
}

fn learned_offdiag_is_static_impl(
    clip: &LearnedSequence,
    source: &LearnedSequence,
    source_offset_ms: i64,
    (step_c, step_s): (usize, usize),
    cancel: Option<&AtomicBool>,
) -> Result<bool> {
    let off_sec = isize::try_from(source_offset_ms.div_euclid(1_000)).unwrap_or(0);
    // With one sample per second, ±10 s can exclude the entire middle
    // of both short sequences and bias the background check to the ends.
    let margin = if clip.len().max(source.len()) <= 20 {
        5
    } else {
        LEARNED_OFF_MARGIN_S
    };
    // Equal durations have no natural query side. A recurring subject
    // may cover one file but only a fragment of the other. Track both
    // directions in the same cosine pass for short edits.
    let mut columns = if step_c == 1
        && step_s == 1
        && clip.len() == source.len()
        && (36..=120).contains(&clip.len())
    {
        vec![f32::NEG_INFINITY; source.len()]
    } else {
        Vec::new()
    };
    let mut offs = Vec::with_capacity(clip.len().div_ceil(step_c));
    for (row, i) in (0..clip.len()).step_by(step_c).enumerate() {
        if row % 16 == 0
            && let Some(flag) = cancel
        {
            crate::check_evidence_cancel(flag)?;
        }
        if !clip.is_informative_at(i) {
            continue;
        }
        let i_s = isize::try_from(i).unwrap_or(isize::MAX);
        let mut best = f32::NEG_INFINITY;
        for j in (0..source.len()).step_by(step_s) {
            if !source.is_informative_at(j) {
                continue;
            }
            let j_s = isize::try_from(j).unwrap_or(isize::MAX);
            if (j_s - i_s - off_sec).abs() > margin {
                let cosine = clip.cosine(i, source, j);
                best = best.max(cosine);
                if let Some(column) = columns.get_mut(j) {
                    *column = column.max(cosine);
                }
            }
        }
        if best.is_finite() {
            offs.push(best);
        }
    }
    columns.retain(|v| v.is_finite());
    let recurring = |values: &mut [f32]| {
        values.len() >= MIN_OFF_SCENES && median_f32(values) >= LEARNED_MIN_OFFMAX
    };
    Ok(recurring(&mut offs) || recurring(&mut columns))
}

/// 학습 경로(learned-only veto): 오프-대각선 최대 코사인 중앙값이 `LEARNED_MIN_OFFMAX` 이상이면
/// 정적 배경 의심 쌍으로 보고 오디오를 확인한다.
#[must_use]
pub fn rejects_learned(
    clip: &LearnedSequence,
    source: &LearnedSequence,
    source_offset_ms: i64,
    audio_clip: Option<&AudioFingerprint>,
    audio_source: Option<&AudioFingerprint>,
) -> bool {
    if !has_usable_audio_pair(audio_clip, audio_source) {
        return ambiguous_samples(clip, source, source_offset_ms);
    }
    if !learned_offdiag_is_static_impl(clip, source, source_offset_ms, (1, 1), None)
        .unwrap_or(false)
    {
        return false;
    }
    audio_rejects(audio_clip, audio_source, Some(source_offset_ms))
        && !same_visual_trace(sample_trace(clip), sample_trace(source))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::word_ms;

    fn random_words(seed: u64, count: usize) -> Vec<u32> {
        let mut state = seed | 1;
        (0..count)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                u32::try_from(state & u64::from(u32::MAX)).unwrap()
            })
            .collect()
    }

    fn mk_audio(words: Vec<u32>, valid: Option<Vec<bool>>) -> AudioFingerprint {
        let valid = valid.unwrap_or_else(|| vec![true; words.len()]);
        AudioFingerprint {
            duration_ms: word_ms(words.len().saturating_sub(1)) + 124,
            words,
            valid,
        }
    }

    #[test]
    fn single_scene_vote_needs_independent_audio_when_time_is_ambiguous() {
        let a = mk_audio(random_words(9, 220), None);
        let mut b = mk_audio(random_words(31, 220), None);
        let one = static_scenes(1);
        let many = static_scenes(6);
        let long = mk_audio(random_words(17, 700), None);
        assert!(rejects_phash_voted(&one, &many, Some(&a), Some(&long)));
        assert!(rejects_phash_voted(&one, &many, Some(&a), Some(&b)));
        assert!(rejects_phash_voted(&many, &one, Some(&b), Some(&a)));
        assert!(!rejects_phash_voted(&one, &many, Some(&a), None));
        b.words[60..76].copy_from_slice(&a.words[..16]);
        assert!(!rejects_phash_voted(&one, &many, Some(&a), Some(&b)));
    }

    #[test]
    fn sparse_partial_preserves_shifted_shared_audio_and_missing_evidence() {
        let span = crate::partial::ClipAlignment {
            source: FileId(2),
            source_offset: 0,
            matched_scenes: 4,
            clip_scenes: 9,
            coverage_x1000: 444,
            start_ms: 0,
            end_ms: 10000,
            clip_start_ms: 0,
            clip_end_ms: 10000,
            clip_max_gap_ms: 3000,
            clip_dense_ms: 8000,
        };
        let a = mk_audio(random_words(21, 100), None);
        let mut b = mk_audio(random_words(22, 172), None);
        assert!(rejects_partial_audio(&a, &b, &span, None));
        b.valid.fill(false);
        assert!(!rejects_partial_audio(&a, &b, &span, None));
        b.valid.fill(true);
        b.words[156..].copy_from_slice(&a.words[..16]);
        assert!(!rejects_partial_audio(&a, &b, &span, None));
        assert!(!rejects_partial_audio(&b, &a, &span, None));
        let source = mk_audio(random_words(31, 700), None);
        let clip = mk_audio(random_words(32, 220), None);
        let fixed = LearnedSequence::from_f32_rows(&vec![vec![1., 0.]; 30], 2);
        let different = LearnedSequence::from_f32_rows(&vec![vec![0., 1.]; 90], 2);
        let repeated = LearnedSequence::from_f32_rows(&vec![vec![1., 0.]; 90], 2);
        let weak = crate::partial::ClipAlignment {
            matched_scenes: 10,
            clip_scenes: 30,
            coverage_x1000: 333,
            ..span
        };
        assert!(rejects_partial_audio(
            &clip,
            &source,
            &weak,
            Some((&fixed, &repeated))
        ));
        assert!(!rejects_partial_audio(
            &clip,
            &source,
            &weak,
            Some((&fixed, &different))
        ));
        let sparse = crate::partial::ClipAlignment {
            clip_scenes: 24,
            clip_end_ms: 18000,
            end_ms: 18000,
            ..span
        };
        let longer = mk_audio(random_words(33, 340), None);
        assert!(rejects_partial_audio(&longer, &source, &sparse, None));
    }

    #[test]
    fn short_opening_needs_a_valid_divergent_ending_and_incomplete_video() {
        let a = mk_audio(random_words(21, 100), None);
        let mut b = mk_audio(random_words(22, 172), None);
        b.words[72..].copy_from_slice(&a.words);
        assert!(!divergent_short_opening(&a, &b, 700));
        for word in &mut b.words[152..] {
            *word = !*word;
        }
        assert!(divergent_short_opening(&a, &b, 700));
        assert!(divergent_short_opening(&b, &a, 900));
        assert!(!divergent_short_opening(&a, &b, 1000));
        b.valid[163] = false;
        assert!(!divergent_short_opening(&a, &b, 700));
    }

    #[test]
    fn recurring_subject_on_one_side_rejects_in_either_order() {
        let audio = mk_audio(random_words(5, 460), None);
        let other = mk_audio(random_words(6, 460), None);
        assert!(discordant_timeline(Some(&audio), Some(&other)));
        assert!(!discordant_timeline(Some(&audio), Some(&audio)));
        assert!(!discordant_timeline(Some(&audio), None));
        let mut rows = vec![vec![0., 1.]; 60];
        rows[0] = vec![1., 0.];
        rows[59] = vec![1., 0.];
        let varied = LearnedSequence::from_f32_rows(&rows, 2);
        let fixed = LearnedSequence::from_f32_rows(&vec![vec![1., 0.]; 60], 2);
        for (a, b) in [(&varied, &fixed), (&fixed, &varied)] {
            assert!(rejects_learned(a, b, 0, Some(&audio), Some(&other)));
            assert!(!rejects_learned(a, b, 0, Some(&audio), Some(&audio)));
        }
    }

    #[test]
    fn local_audio_distinguishes_short_insert_reorder_and_unrelated_tracks() {
        let original = mk_audio(random_words(7, 456), None);
        let mut edit = mk_audio(random_words(31, 456), None);
        let classify = |other: &AudioFingerprint| edit_audio(Some(&original), Some(other));
        assert_eq!(classify(&edit), EditAudio::Insufficient);
        // Two overlapping windows can both describe one short sound.
        edit.words[60..96].copy_from_slice(&original.words[0..36]);
        assert_eq!(classify(&edit), EditAudio::Insufficient);
        edit.words[60..144].copy_from_slice(&original.words[0..84]);
        assert_eq!(classify(&edit), EditAudio::Minority);
        let mut scenes = static_scenes(60);
        assert!(rejects_phash_at_offset(
            &scenes,
            &scenes,
            0,
            Some(&original),
            Some(&edit)
        ));
        for (i, scene) in scenes.iter_mut().enumerate() {
            scene.views[0] = i as u64 + 1;
        }
        assert!(!rejects_phash_at_offset(
            &scenes,
            &scenes,
            0,
            Some(&original),
            Some(&edit)
        ));
        edit.words.clone_from(&original.words);
        edit.words.rotate_left(228);
        assert_eq!(classify(&edit), EditAudio::Widespread);
        edit.valid.fill(false);
        assert_eq!(classify(&edit), EditAudio::Insufficient);
    }

    fn static_scenes(count: i64) -> Vec<ViewScene> {
        (0..count)
            .map(|i| ViewScene {
                timestamp_ms: i * 1_000,
                views: [0x0123_4567_89AB_CDEF, 0, 0, 0, 0, 0],
            })
            .collect()
    }

    #[test]
    fn abstains_when_audio_missing_silent_or_too_short() {
        let a = mk_audio(random_words(1, 200), None);
        let b = mk_audio(random_words(2, 200), None);
        let scenes = static_scenes(40);
        assert!(!rejects_phash_at_offset(
            &scenes,
            &scenes,
            0,
            None,
            Some(&b)
        ));
        assert!(!rejects_phash_at_offset(
            &scenes,
            &scenes,
            0,
            Some(&a),
            None
        ));
        assert!(!rejects_phash_voted(&scenes, &scenes, None, None));
        let silent = mk_audio(random_words(3, 200), Some(vec![false; 200]));
        assert!(!rejects_phash_at_offset(
            &scenes,
            &scenes,
            0,
            Some(&a),
            Some(&silent)
        ));
        let short = mk_audio(random_words(4, 20), None);
        assert!(!rejects_phash_at_offset(
            &scenes,
            &scenes,
            0,
            Some(&a),
            Some(&short)
        ));
    }

    #[test]
    fn rejects_unrelated_audio_and_confirms_shifted_or_partial_copy() {
        let a_words = random_words(11, 300);
        let a = mk_audio(a_words.clone(), None);
        let unrelated = mk_audio(random_words(99, 300), None);
        let scenes = static_scenes(40);
        assert!(rejects_phash_at_offset(
            &scenes,
            &scenes,
            0,
            Some(&a),
            Some(&unrelated)
        ));
        assert!(rejects_phash_voted(
            &scenes,
            &scenes,
            Some(&a),
            Some(&unrelated)
        ));

        // 150 words (~18.5s) shifted copy: even with wrong visual hint = 0, global search confirms.
        let mut shifted_words = random_words(42, 150);
        shifted_words.extend_from_slice(&a_words[..150]);
        let shifted = mk_audio(shifted_words, None);
        assert!(!rejects_phash_at_offset(
            &scenes,
            &scenes,
            0,
            Some(&a),
            Some(&shifted)
        ));

        // Partial 60-word (~7.4s) audio match embedded in 300-word different audio: win40 confirms.
        let mut partial_words = random_words(77, 300);
        partial_words[120..180].copy_from_slice(&a_words[50..110]);
        let partial = mk_audio(partial_words, None);
        assert!(!rejects_phash_at_offset(
            &scenes,
            &scenes,
            0,
            Some(&a),
            Some(&partial)
        ));
    }

    #[test]
    fn static_background_condition_protects_dynamic_videos_with_different_audio() {
        let a = mk_audio(random_words(1, 200), None);
        let b = mk_audio(random_words(2, 200), None);
        // Dynamic video: each second has a distinct random pHash -> offmin ~ 24 > PHASH_MAX_OFFMIN.
        let dyn_hashes = random_words(55, 60);
        let dyn_scenes: Vec<ViewScene> = dyn_hashes
            .iter()
            .enumerate()
            .map(|(i, &w)| {
                let h = (u64::from(w) << 32) | u64::from(w.rotate_left(11));
                ViewScene {
                    timestamp_ms: i64::try_from(i).unwrap() * 1_000,
                    views: [h, 0, 0, 0, 0, 0],
                }
            })
            .collect();
        let offmin_dyn = views_offmin_at(&dyn_scenes, &dyn_scenes, 0).unwrap();
        assert!(offmin_dyn > PHASH_MAX_OFFMIN, "offmin={offmin_dyn}");
        assert!(!rejects_phash_at_offset(
            &dyn_scenes,
            &dyn_scenes,
            0,
            Some(&a),
            Some(&b)
        ));
        assert!(!rejects_phash_voted(
            &dyn_scenes,
            &dyn_scenes,
            Some(&a),
            Some(&b)
        ));

        // Static talk: identical background pHash across all timestamps -> offmin = 0 -> rejects.
        let st = static_scenes(40);
        let offmin_st = views_offmin_at(&st, &st, 0).unwrap();
        assert!(offmin_st <= PHASH_MAX_OFFMIN, "offmin={offmin_st}");
        assert!(rejects_phash_at_offset(&st, &st, 0, Some(&a), Some(&b)));
    }

    #[test]
    fn min_off_scenes_three_covers_sparse_static_clips_and_bails_early_without_audio() {
        let a = mk_audio(random_words(1, 200), None);
        let b = mk_audio(random_words(2, 200), None);
        // Three informative static scenes against a longer source yield offmin = 0.
        let sparse_clip = static_scenes(3);
        let long_source = static_scenes(30);
        assert_eq!(views_offmin_at(&sparse_clip, &long_source, 0), Some(0.0));
        assert!(rejects_phash_at_offset(
            &sparse_clip,
            &long_source,
            0,
            Some(&a),
            Some(&b)
        ));
        assert_eq!(views_offmin_at(&sparse_clip[..2], &long_source, 0), None);
        assert!(!rejects_phash_at_offset(
            &sparse_clip[..2],
            &long_source,
            0,
            Some(&a),
            Some(&b)
        ));

        // Learned path early-bails without computing cosines when audio is missing or silent.
        let empty = LearnedSequence::default();
        let silent = mk_audio(random_words(7, 200), Some(vec![false; 200]));
        assert!(!rejects_learned(&empty, &empty, 0, None, None));
        assert!(!rejects_learned(
            &empty,
            &empty,
            0,
            Some(&silent),
            Some(&silent),
        ));
    }

    #[test]
    fn short_static_pair_uses_separated_evidence_when_ten_seconds_leave_no_votes() {
        let a = mk_audio(random_words(1, 96), None);
        let b = mk_audio(random_words(2, 96), None);
        let clip = static_scenes(10);
        let mut source = clip.clone();
        for scene in &mut source {
            scene.views[0] ^= 0x3ff;
        }
        assert!(rejects_phash_voted(&clip, &source, Some(&a), Some(&b)));
        assert!(rejects_phash_at_offset(
            &clip,
            &source,
            0,
            Some(&a),
            Some(&b)
        ));
        assert!(!rejects_phash_voted(&clip, &source, Some(&a), Some(&a)));
        assert!(!rejects_phash_voted(&clip, &source, Some(&a), None));
        assert!(!rejects_phash_at_offset(
            &clip[..6],
            &source[..6],
            0,
            Some(&a),
            Some(&b)
        ));
    }

    #[test]
    fn learned_repeated_background_at_match_similarity_needs_audio_support() {
        let a = mk_audio(random_words(1, 200), None);
        let b = mk_audio(random_words(2, 200), None);
        let clip = LearnedSequence::from_f32_rows(&vec![vec![1., 0.]; 30], 2);
        let source = LearnedSequence::from_f32_rows(&vec![vec![0.75, 0.66]; 30], 2);
        assert!(rejects_learned(&clip, &source, 0, Some(&a), Some(&b)));
        assert!(!rejects_learned(&clip, &source, 0, Some(&a), Some(&a)));
    }

    #[test]
    fn changing_visual_trace_survives_music_or_speech_replacement() {
        let a = mk_audio(random_words(10, 180), None);
        let b = mk_audio(random_words(20, 180), None);
        let scenes: Vec<_> = [0, 8, 10, 11, 12, 13, 15, 23]
            .into_iter()
            .enumerate()
            .map(|(i, second)| ViewScene {
                timestamp_ms: second * 1000,
                views: [0xffff ^ (1 << i), 0, 0, 0, 0, 0],
            })
            .collect();
        assert!(!rejects_phash_voted(&scenes, &scenes, Some(&a), Some(&b)));
        assert!(!rejects_phash_at_offset(
            &scenes,
            &scenes,
            0,
            Some(&a),
            Some(&b)
        ));
        let mut shuffled = scenes.clone();
        for (dst, src) in shuffled.iter_mut().zip(scenes.iter().rev()) {
            dst.views = src.views;
        }
        assert!(rejects_phash_at_offset(
            &scenes,
            &shuffled,
            0,
            Some(&a),
            Some(&b)
        ));
    }

    #[test]
    fn learned_visual_trace_survives_a_shifted_dub() {
        let a = mk_audio(random_words(10, 180), None);
        let b = mk_audio(random_words(20, 280), None);
        let clip = LearnedSequence::from_int8(&[1; 25], 1, 1., Some((1..=25).collect()));
        let source =
            LearnedSequence::from_int8(&[1; 35], 1, 1., Some((100..110).chain(1..=25).collect()));
        assert!(!rejects_learned(&clip, &source, 10_000, Some(&a), Some(&b)));
    }

    #[test]
    fn sparse_background_votes_without_audio_need_distinctive_peaks() {
        let clip = LearnedSequence::from_f32_rows(&vec![vec![1., 0.]; 30], 2);
        let mut rows = vec![vec![0.6, 0.8]; 30];
        rows[2] = vec![0.72, 0.69];
        rows[24] = rows[2].clone();
        let source = LearnedSequence::from_f32_rows(&rows, 2);
        assert!(rejects_learned(&clip, &source, 0, None, None));
        assert!(!rejects_learned(&clip, &source, 60_000, None, None));
        rows[12] = vec![0.82, 0.57];
        let localized = LearnedSequence::from_f32_rows(&rows, 2);
        assert!(!rejects_learned(&clip, &localized, 0, None, None));
        rows[12] = vec![0.6, 0.8];
        rows[0] = vec![1., 0.];
        let anchored = LearnedSequence::from_f32_rows(&rows, 2);
        assert!(!rejects_learned(&clip, &anchored, 6_000, None, None));
    }

    #[test]
    fn repeated_background_without_audio_needs_a_distinctive_visual_peak() {
        let a = LearnedSequence::from_f32_rows(&vec![vec![1.0, 0.0]; 30], 2);
        let b = LearnedSequence::from_f32_rows(&vec![vec![0.8, 0.6]; 30], 2);
        assert!(ambiguous_samples(&a, &b, 0));
        assert!(!ambiguous_samples(&a, &a, 0));
    }

    #[test]
    fn shared_head_requires_audio_disagreement_after_the_cut() {
        let a = mk_audio(random_words(1, 460), None);
        let mut b = mk_audio(random_words(2, 460), None);
        b.words[..110].copy_from_slice(&a.words[..110]);
        let mut gate = PhashGateInputs {
            silent: vec![],
            panels: SilentPanels::default(),
            view_scenes: HashMap::new(),
            audio: HashMap::from([(FileId(1), a.clone()), (FileId(2), b)]),
        };
        let hit = crate::partial::ClipMatch {
            clip: FileId(1),
            explained_x1000: 500,
            alignment: crate::partial::ClipAlignment {
                source: FileId(2),
                source_offset: 0,
                matched_scenes: 10,
                clip_scenes: 25,
                coverage_x1000: 400,
                start_ms: 0,
                end_ms: 15_000,
                clip_start_ms: 0,
                clip_end_ms: 15_000,
                clip_max_gap_ms: 2000,
                clip_dense_ms: 15_000,
            },
        };
        assert!(gate.opening_only(&hit));
        gate.audio.insert(FileId(2), a);
        assert!(!gate.opening_only(&hit));
    }

    #[test]
    fn silent_peers_cannot_reuse_a_static_shot_as_a_run() {
        let clip = static_scenes(120);
        let mut gate = PhashGateInputs {
            silent: vec![FileId(1), FileId(2)],
            panels: SilentPanels::default(),
            view_scenes: HashMap::from([(FileId(1), clip.clone()), (FileId(2), clip)]),
            audio: HashMap::new(),
        };
        let hit = crate::partial::ClipMatch {
            clip: FileId(1),
            explained_x1000: 500,
            alignment: crate::partial::ClipAlignment {
                source: FileId(2),
                source_offset: 0,
                matched_scenes: 12,
                clip_scenes: 120,
                coverage_x1000: 100,
                start_ms: 0,
                end_ms: 60_000,
                clip_start_ms: 0,
                clip_end_ms: 60_000,
                clip_max_gap_ms: 10_000,
                clip_dense_ms: 60_000,
            },
        };
        assert!(gate.scattered_silent(&hit));
        let still = LearnedSequence::from_int8(&[1; 120], 1, 1., Some(vec![1; 120]));
        let unknown = LearnedSequence::from_int8(&[1; 120], 1, 1., None);
        assert!(rejects_silent_montage(&still, &still, &hit.alignment));
        assert!(!rejects_silent_montage(&still, &unknown, &hit.alignment));
        let mut dense = hit.alignment;
        dense.coverage_x1000 = 900;
        assert!(!rejects_silent_montage(&still, &still, &dense));
        for scenes in gate.view_scenes.values_mut() {
            for (i, scene) in (1_u64..).zip(scenes) {
                scene.views[0] = i.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            }
        }
        assert!(!gate.scattered_silent(&hit));
        let mut hashes: Vec<_> = gate.view_scenes[&FileId(1)]
            .iter()
            .map(|s| s.views[0])
            .collect();
        let moving = LearnedSequence::from_int8(&[1; 120], 1, 1., Some(hashes.clone()));
        let mut shifted = hashes.clone();
        shifted.rotate_right(30);
        let shifted = LearnedSequence::from_int8(&[1; 120], 1, 1., Some(shifted));
        let mut alignment = hit.alignment;
        alignment.source_offset = 30_000;
        assert!(!rejects_silent_montage(&moving, &shifted, &alignment));
        assert!(!rejects_silent_montage(&moving, &moving, &alignment));
        hashes.reverse();
        let reverse = LearnedSequence::from_int8(&[1; 120], 1, 1., Some(hashes));
        assert!(rejects_silent_montage(&moving, &reverse, &alignment));
    }

    #[test]
    fn sparse_silent_montage_needs_a_local_run_on_its_diagonal() {
        let clip = static_scenes(70);
        let mut source = clip.clone();
        for s in &mut source {
            s.views = [0xaaaa_aaaa_aaaa_aaaa; 6];
        }
        let mut gate = PhashGateInputs {
            silent: vec![],
            panels: SilentPanels::default(),
            view_scenes: HashMap::from([(FileId(1), clip.clone()), (FileId(2), source)]),
            audio: HashMap::new(),
        };
        let hit = crate::partial::ClipMatch {
            clip: FileId(1),
            explained_x1000: 500,
            alignment: crate::partial::ClipAlignment {
                source: FileId(2),
                source_offset: 0,
                matched_scenes: 7,
                clip_scenes: 70,
                coverage_x1000: 100,
                start_ms: 0,
                end_ms: 60_000,
                clip_start_ms: 0,
                clip_end_ms: 60_000,
                clip_max_gap_ms: 10_000,
                clip_dense_ms: 60_000,
            },
        };
        assert!(gate.scattered_silent(&hit));
        gate.view_scenes.insert(FileId(2), clip);
        assert!(!gate.scattered_silent(&hit));
    }

    #[test]
    fn a_repeated_source_alone_does_not_disqualify_a_short_extract() {
        let source = static_scenes(120);
        let mut clip = static_scenes(9);
        for (i, s) in clip.iter_mut().enumerate().skip(3) {
            s.views = [0xffff_u64 << (i * 6); 6];
        }
        assert!(!ambiguous_trace(&clip, &source, 0));
    }

    #[test]
    fn repeated_silent_background_is_ambiguous_but_distinct_anchors_survive() {
        let mut v = static_scenes(24);
        assert!(ambiguous_trace(&v, &v, 0));
        v[7].views = [0xaaaa_aaaa_aaaa_aaaa; 6];
        assert!(!ambiguous_trace(&v, &v, 0));
    }

    #[test]
    fn short_static_shots_check_audio_without_offset_votes() {
        let a = mk_audio(random_words(1, 100), None);
        let b = mk_audio(random_words(2, 100), None);
        let scenes = static_scenes(2);
        assert!(rejects_phash_voted(&scenes, &scenes, Some(&a), Some(&b)));
        assert!(!rejects_phash_voted(&scenes, &scenes, Some(&a), Some(&a)));
        assert!(!rejects_phash_voted(&scenes, &[], Some(&a), Some(&b)));
        assert!(!rejects_phash_voted(&scenes, &scenes, Some(&a), None));
    }

    #[test]
    fn short_learned_shots_check_the_middle_of_the_clip() {
        let a = mk_audio(random_words(1, 100), None);
        let b = mk_audio(random_words(2, 100), None);
        let seq = LearnedSequence::from_f32_rows(&vec![vec![1.0, 0.0]; 11], 2);
        assert!(rejects_learned(&seq, &seq, 0, Some(&a), Some(&b)));
        assert!(!rejects_learned(&seq, &seq, 0, Some(&a), Some(&a)));
    }

    #[test]
    fn learned_path_rejects_static_unrelated_audio_and_keeps_matching_audio() {
        let static_rows = vec![vec![1.0_f32, 0.0, 0.0, 0.0]; 30];
        let seq = LearnedSequence::from_f32_rows(&static_rows, 4);
        let a = mk_audio(random_words(10, 200), None);
        let b = mk_audio(random_words(20, 200), None);
        assert!(rejects_learned(&seq, &seq, 0, Some(&a), Some(&b)));
        assert!(!rejects_learned(&seq, &seq, 0, Some(&a), Some(&a)));
        assert!(!rejects_learned(&seq, &seq, 0, Some(&a), None));
    }

    fn cached_gate_fixture() -> (Database, [FileId; 2], [AudioFingerprint; 2]) {
        use dupesift_core::types::{Codec, NormalizedPath};
        use dupesift_db::open_in_memory;
        use dupesift_db::repo::{
            FilesRepo, Fingerprint, FingerprintSignals, FingerprintSignalsRepo, FingerprintsRepo,
            NewFile,
        };
        use dupesift_fingerprint::format::{self, FORMAT_VERSION};
        use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
        use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};

        let db = open_in_memory().expect("open db");
        let audio = [
            mk_audio(random_words(31, 200), None),
            mk_audio(random_words(47, 200), None),
        ];
        let scenes = Tier2Fingerprint {
            scenes: (0..40)
                .map(|i| SceneHash {
                    timestamp_ms: u64::try_from(i).unwrap() * 1_000,
                    phash: 0x0123_4567_89AB_CDEF,
                })
                .collect(),
        };
        let mut ids = Vec::new();
        for (index, audio) in audio.iter().enumerate() {
            let path = format!("/v/gate-{index}.mp4");
            let file_id = FilesRepo::new(db.conn())
                .insert(&NewFile {
                    path: NormalizedPath::new(&path),
                    size_bytes: 1024,
                    mtime_ns: 1,
                    first_seen_at: 0,
                    last_seen_at: 0,
                    ..Default::default()
                })
                .expect("insert file");
            let tier1 = Tier1Fingerprint {
                duration_ms: 60_000,
                codec: Codec::H264,
                gop: GopSignature::from_durations(&[]),
                global_phash: scenes.scenes[0].phash,
            };
            FingerprintsRepo::new(db.conn())
                .upsert(&Fingerprint {
                    file_id,
                    tier1_global: format::encode_tier1_with_crops(&tier1, None)
                        .expect("encode tier1"),
                    tier2_temporal: Some(format::encode_tier2(&scenes).expect("encode tier2")),
                    format_version: u32::from(FORMAT_VERSION),
                    created_at: 0,
                })
                .expect("upsert fingerprints");
            FingerprintSignalsRepo::new(db.conn())
                .upsert(&FingerprintSignals {
                    file_id,
                    edge_hash: 0,
                    center_crop_phash: 0,
                    audio_fingerprint: Some(audio.encode()),
                })
                .expect("upsert signals");
            ids.push(file_id);
        }
        (db, [ids[0], ids[1]], audio)
    }

    #[test]
    fn unavailable_audio_still_checks_short_repetitive_visual_matches() {
        use dupesift_fingerprint::format::encode_tier2_with_views;
        use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};

        let (db, ids, _) = cached_gate_fixture();
        db.conn()
            .execute("UPDATE files SET duration_ms=6000", [])
            .unwrap();
        db.conn()
            .execute(
                "UPDATE fingerprint_signals SET audio_fingerprint=?1",
                [AudioSidecar::Unavailable.encode()],
            )
            .unwrap();
        let set_views = |id: FileId, hash: u64| {
            let fp = Tier2Fingerprint {
                scenes: (0..6)
                    .map(|i| SceneHash {
                        timestamp_ms: i * 1000,
                        phash: hash,
                    })
                    .collect(),
            };
            let (blob, _) = encode_tier2_with_views(&fp, &[[hash; 2]; 6], &[[hash; 3]; 6]).unwrap();
            db.conn()
                .execute(
                    "UPDATE fingerprints SET partial_temporal=?1 WHERE file_id=?2",
                    (blob, id.0),
                )
                .unwrap();
        };
        set_views(ids[0], 0xffff);
        set_views(ids[1], 0xff00);
        assert!(fresh_gate_rejects(&db, &ids));
        let gate = load_gate_inputs(&db, &ids, true, true).unwrap().unwrap();
        assert!(gate.silent.is_empty());
        assert!(gate.rejects_voted(ids[0], ids[1]));
        set_views(ids[1], 0xffff);
        assert!(!fresh_gate_rejects(&db, &ids));
    }

    #[test]
    fn only_explicit_silence_enters_the_silent_set() {
        let (db, ids, _) = cached_gate_fixture();
        assert!(fresh_gate_rejects(&db, &ids));
        for (blob, silent, check_short) in [
            (Some(AudioSidecar::Silent.encode()), true, true),
            (Some(AudioSidecar::Unavailable.encode()), false, true),
            (Some(b"AUD2".to_vec()), false, false),
            (None, false, false),
        ] {
            db.conn()
                .execute(
                    "UPDATE fingerprint_signals SET audio_fingerprint=?1",
                    [blob],
                )
                .unwrap();
            let gate = load_gate_inputs(&db, &ids, true, true).unwrap().unwrap();
            assert_eq!(gate.silent.len(), if silent { 2 } else { 0 });
            assert!(gate.audio.is_empty());
            assert_eq!(
                load_phash_inputs(&db, &ids, true).unwrap().is_some(),
                check_short
            );
        }
    }

    fn fresh_gate_rejects(db: &Database, ids: &[FileId]) -> bool {
        load_phash_inputs(db, ids, true)
            .expect("load gate inputs")
            .is_some_and(|inputs| inputs.rejects_at_offset(ids[0], ids[1], 0))
    }

    #[test]
    fn late_audio_rechecks_partial_edges_in_either_arrival_order() {
        use crate::partial::{
            durable::{PartialClipIndex, rebuild_partial_clip_groups_durable},
            partial_clip_params,
        };
        use dupesift_db::repo::RegroupQueueRepo;
        let count = |db: &Database| {
            db.conn()
                .query_row("SELECT count(*) FROM similarity_edges", [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap()
        };
        for late in [0, 1] {
            use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};
            let (mut db, ids, _) = cached_gate_fixture();
            let audio = [
                mk_audio(random_words(31, 100), None),
                mk_audio(random_words(47, 100), None),
            ];
            for (idx, id) in ids.into_iter().enumerate() {
                let scenes = Tier2Fingerprint {
                    scenes: (0..if idx == 0 { 10 } else { 14 })
                        .map(|i| SceneHash {
                            timestamp_ms: i * 2000,
                            phash: (i + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)
                                ^ if idx == 1 && i >= 7 { u64::MAX } else { 0 },
                        })
                        .collect(),
                };
                FingerprintsRepo::new(db.conn())
                    .set_partial(
                        id,
                        &dupesift_fingerprint::format::encode_tier2(&scenes).unwrap(),
                    )
                    .unwrap();
                FingerprintSignalsRepo::new(db.conn())
                    .upsert(&dupesift_db::repo::FingerprintSignals {
                        file_id: id,
                        edge_hash: 0,
                        center_crop_phash: 0,
                        audio_fingerprint: (idx != late).then(|| audio[idx].encode()),
                    })
                    .unwrap();
            }
            let mut index = PartialClipIndex::new_with_source(
                partial_clip_params(),
                crate::partial::durable::BlobSource::Partial,
            );
            rebuild_partial_clip_groups_durable(&mut index, &mut db, 1, &ids.into_iter().collect())
                .unwrap();
            assert_eq!(count(&db), 1);
            let queue = RegroupQueueRepo::new(db.conn());
            queue.clear(ids).unwrap();
            assert!(
                FingerprintSignalsRepo::new(db.conn())
                    .set_audio_if_current(ids[late], &audio[late].encode(), 1024, 1)
                    .unwrap()
            );
            let changed = queue.load().unwrap();
            assert_eq!(changed, [ids[late]].into_iter().collect());
            rebuild_partial_clip_groups_durable(&mut index, &mut db, 2, &changed).unwrap();
            assert_eq!(count(&db), 0);
            // The same evidence already present at cold start must give the same result.
            let mut cold = PartialClipIndex::new_with_source(
                partial_clip_params(),
                crate::partial::durable::BlobSource::Partial,
            );
            rebuild_partial_clip_groups_durable(&mut cold, &mut db, 3, &ids.into_iter().collect())
                .unwrap();
            assert_eq!(count(&db), 0);
        }
    }

    #[test]
    fn cached_partial_gate_matches_a_fresh_database_load() {
        use dupesift_db::repo::{FingerprintSignals, FingerprintSignalsRepo};

        let (db, ids, audio) = cached_gate_fixture();
        let expected = fresh_gate_rejects(&db, &ids);
        assert!(expected);

        let mut cache = PhashGateDecisionCache::default();
        cache
            .refresh_audio_states(&db, &ids)
            .expect("refresh initial audio states");
        assert_eq!(cache.at_offset(ids[0], ids[1], 0), None);
        cache.insert_at_offset(ids[0], ids[1], 0, expected);
        assert_eq!(cache.at_offset(ids[0], ids[1], 0), Some(expected));

        FingerprintSignalsRepo::new(db.conn())
            .clear_audio()
            .unwrap();
        cache
            .refresh_audio_states(&db, &ids)
            .expect("refresh cleared audio states");
        assert_eq!(cache.at_offset(ids[0], ids[1], 0), None);
        cache.insert_at_offset(ids[0], ids[1], 0, false);
        assert_eq!(
            cache.at_offset(ids[0], ids[1], 0),
            Some(fresh_gate_rejects(&db, &ids))
        );

        for (file_id, audio) in ids.iter().copied().zip(&audio) {
            FingerprintSignalsRepo::new(db.conn())
                .upsert(&FingerprintSignals {
                    file_id,
                    edge_hash: 0,
                    center_crop_phash: 0,
                    audio_fingerprint: Some(audio.encode()),
                })
                .expect("restore audio");
        }
        cache
            .refresh_audio_states(&db, &ids)
            .expect("refresh restored audio states");
        assert_eq!(cache.at_offset(ids[0], ids[1], 0), None);
        let restored = fresh_gate_rejects(&db, &ids);
        cache.insert_at_offset(ids[0], ids[1], 0, restored);
        assert_eq!(cache.at_offset(ids[0], ids[1], 0), Some(restored));
    }
}
