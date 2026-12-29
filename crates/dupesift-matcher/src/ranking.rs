use std::cmp::Ordering;
use std::collections::BTreeSet;

use dupesift_core::Result;
use dupesift_core::types::{BestCopyMode, Codec, FileId, Resolution};
use dupesift_db::Database;
#[cfg(test)]
use dupesift_db::repo::FilesRepo;
use dupesift_db::repo::{
    DaemonSettingsRepo, DuplicateGroup, DuplicateGroupsRepo, GroupMemberRecord, TrustLevel,
};
use dupesift_ipc::{BestCopyReason, GroupBest, ModeBestIds, ModeBestReasons};

#[must_use]
pub(crate) fn codec_efficiency_x100(codec: Option<&Codec>, mode: BestCopyMode) -> u64 {
    match mode {
        BestCopyMode::Archival
        | BestCopyMode::MinSize
        | BestCopyMode::Compatible
        | BestCopyMode::MaxResolution => 100,
        BestCopyMode::SpaceSaving | BestCopyMode::MaxQuality => match codec {
            Some(Codec::Av1) => 350,
            Some(Codec::H265) => 300,
            Some(Codec::Vp9) => 260,
            Some(Codec::H264) => 200,
            Some(Codec::Mpeg2 | Codec::Other(_)) | None => 100,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct QualityScore {
    pub pixels: u64,
    pub encoder_score: u32,
    pub laplacian_variance: u64,
    pub dct_energy: u64,
    pub bpp_scaled: u64,
    pub effective_bitrate: u64,
    pub size_bytes: u64,
}

#[must_use]
#[allow(
    clippy::too_many_arguments,
    clippy::bool_to_int_with_if,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub fn score_quality(
    resolution: Option<Resolution>,
    bitrate_bps: Option<i64>,
    codec: Option<&Codec>,
    container: Option<&str>,
    size_bytes: i64,
    laplacian_variance: Option<f64>,
    dct_energy: Option<f64>,
    bpp: Option<f64>,
    encoder_tags: Option<&str>,
    mode: BestCopyMode,
) -> QualityScore {
    let pixels = if mode == BestCopyMode::MinSize {
        0
    } else {
        resolution
            .filter(|r| !r.is_empty())
            .map_or(0, Resolution::pixels)
    };

    let encoder_score = if mode == BestCopyMode::MinSize {
        0
    } else if mode == BestCopyMode::MaxQuality || mode == BestCopyMode::MaxResolution {
        1
    } else if mode == BestCopyMode::Compatible {
        let mut score = 0;
        if let Some(Codec::H264) = codec {
            score += 5;
        }
        if let Some(cont) = container
            && cont.to_lowercase().contains("mp4")
        {
            score += 5;
        }
        score
    } else if let Some(tags) = encoder_tags {
        let tags_lc = tags.to_lowercase();
        let re_encode_keywords = [
            "handbrake",
            "svt-av1",
            "svtav1",
            "x264",
            "x265",
            "xvid",
            "divx",
            "lavc",
            "ffmpeg",
        ];
        if re_encode_keywords.iter().any(|&k| tags_lc.contains(k)) {
            0
        } else {
            1
        }
    } else {
        1
    };

    let laplacian_variance = if mode == BestCopyMode::MinSize {
        0
    } else {
        laplacian_variance.map_or(0, |v| (v * 1000.0).max(0.0) as u64)
    };

    let dct_energy = if mode == BestCopyMode::MinSize {
        0
    } else {
        dct_energy.map_or(0, |v| (v * 1000.0).max(0.0) as u64)
    };

    let bpp_scaled = if mode == BestCopyMode::MinSize {
        0
    } else {
        bpp.map_or(0, |v| (v * 1_000_000.0).max(0.0) as u64)
    };

    let effective_bitrate = if mode == BestCopyMode::MinSize {
        0
    } else {
        let raw_bitrate = bitrate_bps.and_then(|b| u64::try_from(b).ok()).unwrap_or(0);
        raw_bitrate.saturating_mul(codec_efficiency_x100(codec, mode))
    };

    let raw_size = u64::try_from(size_bytes).unwrap_or(0);
    let size_bytes = if mode == BestCopyMode::MinSize {
        u64::MAX.saturating_sub(raw_size)
    } else {
        raw_size
    };

    QualityScore {
        pixels,
        encoder_score,
        laplacian_variance,
        dct_energy,
        bpp_scaled,
        effective_bitrate,
        size_bytes,
    }
}

#[must_use]
pub fn select_best<I>(candidates: I) -> Option<FileId>
where
    I: IntoIterator<Item = (FileId, QualityScore)>,
{
    candidates
        .into_iter()
        .reduce(|best, cur| match cur.1.cmp(&best.1) {
            Ordering::Greater => cur,
            Ordering::Less => best,
            Ordering::Equal => {
                if cur.0 < best.0 {
                    cur
                } else {
                    best
                }
            }
        })
        .map(|(id, _)| id)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BestCopyOutcome {
    pub groups_updated: usize,
    pub groups_unchanged: usize,
    pub groups_without_active_members: usize,
}

/// Re-picks every group with the mode saved in the settings row.
pub fn assign_best_copies(db: &mut Database, now_unix_s: i64) -> Result<BestCopyOutcome> {
    assign_all(db, now_unix_s, None)
}

/// Re-picks every group with `mode`. The daemon passes the mode it is applying, so a newer
/// saved mode that has not reached its task boundary yet does not leak in.
pub fn assign_best_copies_with_mode(
    db: &mut Database,
    now_unix_s: i64,
    mode: BestCopyMode,
) -> Result<BestCopyOutcome> {
    assign_all(db, now_unix_s, Some(mode))
}

fn assign_all(
    db: &mut Database,
    now_unix_s: i64,
    mode: Option<BestCopyMode>,
) -> Result<BestCopyOutcome> {
    db.transaction(|conn| {
        let groups = DuplicateGroupsRepo::new(conn);
        let mode = match mode {
            Some(mode) => mode,
            None => load_best_copy_mode(&DaemonSettingsRepo::new(conn))?,
        };

        #[cfg(test)]
        bump_read_query_count();
        let rows = groups.list_groups_with_member_records()?;
        assign_best_copy_rows(&groups, rows, mode, now_unix_s)
    })
}

pub fn assign_best_copies_for_changes(
    db: &mut Database,
    now_unix_s: i64,
    changed: &BTreeSet<FileId>,
) -> Result<BestCopyOutcome> {
    assign_best_copies_seeded(db, now_unix_s, changed, &BTreeSet::new(), None)
}

/// [`assign_best_copies_for_changes`] with the matching job's snapshot mode.
pub fn assign_best_copies_for_changes_with_mode(
    db: &mut Database,
    now_unix_s: i64,
    changed: &BTreeSet<FileId>,
    mode: BestCopyMode,
) -> Result<BestCopyOutcome> {
    assign_best_copies_seeded(db, now_unix_s, changed, &BTreeSet::new(), Some(mode))
}

/// 구성원이 바뀐 그룹 ID를 이미 아는 경로(삭제)용. 나머지 그룹은 구성원·파일 기록이
/// 그대로라 전체 재선정과 결과가 같다. 보관 추천이 빈 그룹은 `for_changes`처럼 함께 다룬다.
pub fn assign_best_copies_for_groups(
    db: &mut Database,
    now_unix_s: i64,
    group_ids: &BTreeSet<i64>,
) -> Result<BestCopyOutcome> {
    assign_best_copies_seeded(db, now_unix_s, &BTreeSet::new(), group_ids, None)
}

fn assign_best_copies_seeded(
    db: &mut Database,
    now_unix_s: i64,
    changed: &BTreeSet<FileId>,
    seed_groups: &BTreeSet<i64>,
    mode: Option<BestCopyMode>,
) -> Result<BestCopyOutcome> {
    db.transaction(|conn| {
        let groups = DuplicateGroupsRepo::new(conn);
        let mode = match mode {
            Some(mode) => mode,
            None => load_best_copy_mode(&DaemonSettingsRepo::new(conn))?,
        };
        let mut group_ids: BTreeSet<i64> = groups
            .list_group_ids_without_best_with_active_members()?
            .into_iter()
            .collect();
        group_ids.extend(seed_groups.iter().copied());
        let changed: Vec<FileId> = changed.iter().copied().collect();
        group_ids.extend(
            groups
                .find_groups_containing_many(&changed)?
                .into_iter()
                .map(|(_, group)| group.id),
        );

        #[cfg(test)]
        bump_read_query_count();
        let ids: Vec<_> = group_ids.into_iter().collect();
        let rows = groups.list_groups_with_member_records_by_ids(&ids)?;
        assign_best_copy_rows(&groups, rows, mode, now_unix_s)
    })
}

#[cfg(test)]
thread_local! {
    static READ_QUERY_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn bump_read_query_count() {
    READ_QUERY_COUNT.with(|c| c.set(c.get() + 1));
}

fn load_best_copy_mode(settings_repo: &DaemonSettingsRepo<'_>) -> Result<BestCopyMode> {
    #[cfg(test)]
    bump_read_query_count();
    Ok(settings_repo
        .load()?
        .and_then(|bytes| dupesift_ipc::DaemonSettings::from_blob(&bytes))
        .map(|s| s.best_copy_mode)
        .unwrap_or_default())
}

// Only compare whole copies. Native-grid Laplacian variance responds to
// interpolation and halos, while DCT energy uses the same grid at every
// resolution. Require similar coarse content before overriding metadata.
fn comparable(pick: QualityScore, other: QualityScore) -> bool {
    let complete = |s: QualityScore| {
        [
            s.pixels,
            s.laplacian_variance,
            s.dct_energy,
            s.bpp_scaled,
            s.effective_bitrate,
        ]
        .into_iter()
        .all(|v| v != 0 && v != u64::MAX)
    };
    if !complete(pick) || !complete(other) || other.encoder_score < pick.encoder_score {
        return false;
    }
    let energy = u128::from(pick.dct_energy);
    let reference = u128::from(other.dct_energy);
    energy * 4 >= reference * 3 && reference * 4 >= energy * 3
}

fn better_reference(pick: QualityScore, other: QualityScore) -> bool {
    if !comparable(pick, other) {
        return false;
    }
    let lap = u128::from(pick.laplacian_variance);
    let base = u128::from(other.laplacian_variance);
    let bits = u128::from(pick.bpp_scaled);
    let native = u128::from(other.bpp_scaled);
    if pick.pixels != other.pixels {
        // A large raster with very weak edges and less information per pixel.
        return u128::from(pick.pixels) >= 2 * u128::from(other.pixels)
            && 5 * lap <= base
            && 5 * bits <= 4 * native;
    }
    // Strong sharpening can inflate both edge strength and encoded size.
    // Beyond a fourfold difference in edge amplitude (16x variance),
    // the low-detail alternative can itself be a blurred derivative.
    let halos = lap >= 4 * base && lap <= 16 * base && bits >= native && bits <= 3 * native;
    // A small variance increase alone can be compression noise.
    let compressed = lap >= base
        && 10 * lap <= 11 * base
        && bits * 2 <= native
        && pick.effective_bitrate < other.effective_bitrate;
    halos || compressed
}

// For less extreme halos require two distinct measurements at this raster.
// Both must show a similar DCT profile, much weaker edges and substantially
// fewer bits per pixel. Identical copies cannot corroborate each other.
fn corroborated_reference(pick: QualityScore, scored: &[(FileId, QualityScore)]) -> Option<FileId> {
    let lap = u128::from(pick.laplacian_variance);
    let bits = u128::from(pick.bpp_scaled);
    let mut peers = scored.iter().copied().filter(|(_, s)| {
        let base = u128::from(s.laplacian_variance);
        let native = u128::from(s.bpp_scaled);
        pick.pixels == s.pixels
            && comparable(pick, *s)
            && lap >= 3 * base
            && lap < 4 * base
            && bits >= 2 * native
            && bits <= 3 * native
            && u128::from(pick.dct_energy.abs_diff(s.dct_energy)) * 10 <= u128::from(s.dct_energy)
    });
    let winner = select_best(peers.clone())?;
    let (_, reference) = scored.iter().find(|(id, _)| *id == winner)?;
    if scored.len() == 2 {
        // Without another peer, halve the allowed change in coarse energy.
        return (u128::from(pick.dct_energy.abs_diff(reference.dct_energy)) * 20
            <= u128::from(reference.dct_energy))
        .then_some(winner);
    }
    peers
        .any(|(_, s)| {
            (s.laplacian_variance, s.dct_energy)
                != (reference.laplacian_variance, reference.dct_energy)
                && u128::from(s.laplacian_variance.abs_diff(reference.laplacian_variance)) * 5
                    <= u128::from(reference.laplacian_variance)
        })
        .then_some(winner)
}

fn archival_best(scored: &[(FileId, QualityScore)]) -> Option<FileId> {
    // Each pass compares against a fixed winner, avoiding order-dependent
    // pairwise sorting. Check the selected raster for halos after an upscale.
    let mut winner = select_best(scored.iter().copied())?;
    for same_resolution in [false, true] {
        let (_, pick) = scored.iter().find(|(id, _)| *id == winner)?;
        let alternatives = scored.iter().copied().filter(|(_, s)| {
            (pick.pixels == s.pixels) == same_resolution && better_reference(*pick, *s)
        });
        if let Some(next) = select_best(alternatives) {
            winner = next;
        } else if same_resolution && let Some(next) = corroborated_reference(*pick, scored) {
            winner = next;
        }
    }
    Some(winner)
}

// Two otherwise equivalent encodes can differ only in the color description.
// Do not let tiny decoder-dependent sharpness differences discard it.
fn prefer_color_description(
    scored: &mut [(FileId, QualityScore)],
    tagged: &[FileId],
    mode: BestCopyMode,
) {
    let ([(a, left), (b, right)], [tag]) = (scored, tagged) else {
        return;
    };
    let close = |x: u64, y: u64| x.min(y) > 0 && x.abs_diff(y) <= x.min(y) / 20;
    if mode != BestCopyMode::Archival
        || left.pixels != right.pixels
        || left.encoder_score != right.encoder_score
        || left.size_bytes.abs_diff(right.size_bytes) > 256
        || !close(left.effective_bitrate, right.effective_bitrate)
        || !close(left.laplacian_variance, right.laplacian_variance)
        || !close(left.dct_energy, right.dct_energy)
    {
        return;
    }
    if a == tag {
        left.encoder_score += 1;
    } else if b == tag {
        right.encoder_score += 1;
    }
}

fn finalize_group(
    groups: &DuplicateGroupsRepo<'_>,
    outcome: &mut BestCopyOutcome,
    group: &DuplicateGroup,
    scored: Vec<(FileId, QualityScore)>,
    mode: BestCopyMode,
    now_unix_s: i64,
) -> Result<()> {
    let best = if mode == BestCopyMode::Archival
        && group.trust_level == dupesift_db::repo::TrustLevel::VeryLikely
    {
        archival_best(&scored)
    } else {
        select_best(scored)
    };
    if best.is_none() {
        outcome.groups_without_active_members += 1;
    }
    if best == group.best_file_id {
        outcome.groups_unchanged += 1;
    } else {
        groups.set_best(group.id, best, now_unix_s)?;
        outcome.groups_updated += 1;
    }
    Ok(())
}

#[cfg(test)]
fn assign_best_copies_legacy(db: &mut Database, now_unix_s: i64) -> Result<BestCopyOutcome> {
    db.transaction(|conn| {
        let groups = DuplicateGroupsRepo::new(conn);
        let files = FilesRepo::new(conn);
        let settings_repo = DaemonSettingsRepo::new(conn);
        let mode = load_best_copy_mode(&settings_repo)?;

        let mut outcome = BestCopyOutcome::default();
        for group in groups.list_all()? {
            let mut scored: Vec<(FileId, QualityScore)> = Vec::new();
            let mut tagged = Vec::new();
            for member in groups.list_members(group.id)? {
                let Some(record) = files.get(member)? else {
                    continue;
                };
                if record.deleted_at.is_some() {
                    continue;
                }
                if record.encoder_tags.as_deref() == Some("colr:explicit") {
                    tagged.push(member);
                }
                scored.push((
                    member,
                    score_quality(
                        record.resolution,
                        record.bitrate_bps,
                        record.codec.as_ref(),
                        record.container.as_deref(),
                        record.size_bytes,
                        record.laplacian_variance,
                        record.dct_energy,
                        record.bpp,
                        record.encoder_tags.as_deref(),
                        mode,
                    ),
                ));
            }
            prefer_color_description(&mut scored, &tagged, mode);
            finalize_group(&groups, &mut outcome, &group, scored, mode, now_unix_s)?;
        }
        Ok(outcome)
    })
}

fn score_group_members(
    members: &[GroupMemberRecord],
    mode: BestCopyMode,
) -> Vec<(FileId, QualityScore)> {
    let tagged: Vec<FileId> = members
        .iter()
        .filter(|r| r.encoder_tags.as_deref() == Some("colr:explicit"))
        .map(|r| r.file_id)
        .collect();
    let mut scored: Vec<(FileId, QualityScore)> = members
        .iter()
        .map(|record| {
            let score = score_quality(
                record.resolution,
                record.bitrate_bps,
                record.codec.as_ref(),
                record.container.as_deref(),
                record.size_bytes,
                record.laplacian_variance,
                record.dct_energy,
                record.bpp,
                record.encoder_tags.as_deref(),
                mode,
            );
            (record.file_id, score)
        })
        .collect();
    prefer_color_description(&mut scored, &tagged, mode);
    scored
}

fn first_separating_criterion(best: QualityScore, runner_up: QualityScore) -> BestCopyReason {
    if best.pixels != runner_up.pixels {
        BestCopyReason::Pixels
    } else if best.encoder_score != runner_up.encoder_score {
        BestCopyReason::Encoder
    } else if best.laplacian_variance != runner_up.laplacian_variance {
        BestCopyReason::Sharpness
    } else if best.dct_energy != runner_up.dct_energy {
        BestCopyReason::Dct
    } else if best.bpp_scaled != runner_up.bpp_scaled {
        BestCopyReason::Bpp
    } else if best.effective_bitrate != runner_up.effective_bitrate {
        BestCopyReason::Bitrate
    } else if best.size_bytes != runner_up.size_bytes {
        BestCopyReason::Size
    } else {
        BestCopyReason::Id
    }
}

/// Rank a group's active member records under a single `BestCopyMode`, returning
/// `(best_file_id, first_separating_reason)`.
///
/// Reuses `score_quality`, `prefer_color_description`, `archival_best`, and `select_best`
/// so the returned `FileId` is identical to what `assign_best_copies` stores in the DB.
#[must_use]
pub fn rank_group_mode(
    members: &[GroupMemberRecord],
    trust_level: TrustLevel,
    mode: BestCopyMode,
) -> (Option<FileId>, Option<BestCopyReason>) {
    if members.is_empty() {
        return (None, None);
    }
    let scored = score_group_members(members, mode);
    if scored.len() == 1 {
        return (Some(scored[0].0), Some(BestCopyReason::SingleCopy));
    }

    let raw_best = select_best(scored.iter().copied());
    let best = if mode == BestCopyMode::Archival && trust_level == TrustLevel::VeryLikely {
        archival_best(&scored)
    } else {
        raw_best
    };

    let Some(best_id) = best else {
        return (None, None);
    };

    if Some(best_id) != raw_best {
        return (Some(best_id), Some(BestCopyReason::LikelyOriginal));
    }

    let best_score = scored
        .iter()
        .find(|(id, _)| *id == best_id)
        .map(|(_, s)| *s)
        .expect("best_id came from scored");
    let runner_up_id = select_best(scored.iter().copied().filter(|(id, _)| *id != best_id));
    let reason = runner_up_id
        .and_then(|rid| scored.iter().find(|(id, _)| *id == rid).map(|(_, s)| *s))
        .map_or(BestCopyReason::SingleCopy, |runner_up_score| {
            first_separating_criterion(best_score, runner_up_score)
        });
    (Some(best_id), Some(reason))
}

/// Compute the best file id and first separating criterion for all six `BestCopyMode`s in one call.
#[must_use]
pub fn rank_group_all_modes(
    group_id: i64,
    members: &[GroupMemberRecord],
    trust_level: TrustLevel,
) -> GroupBest {
    let (archival, r_archival) = rank_group_mode(members, trust_level, BestCopyMode::Archival);
    let (space_saving, r_space) = rank_group_mode(members, trust_level, BestCopyMode::SpaceSaving);
    let (max_quality, r_max_q) = rank_group_mode(members, trust_level, BestCopyMode::MaxQuality);
    let (min_size, r_min_s) = rank_group_mode(members, trust_level, BestCopyMode::MinSize);
    let (compatible, r_compat) = rank_group_mode(members, trust_level, BestCopyMode::Compatible);
    let (max_resolution, r_max_r) =
        rank_group_mode(members, trust_level, BestCopyMode::MaxResolution);
    GroupBest {
        group_id,
        by_mode: ModeBestIds {
            archival: archival.map(|id| id.0),
            space_saving: space_saving.map(|id| id.0),
            max_quality: max_quality.map(|id| id.0),
            min_size: min_size.map(|id| id.0),
            compatible: compatible.map(|id| id.0),
            max_resolution: max_resolution.map(|id| id.0),
        },
        reason_by_mode: ModeBestReasons {
            archival: r_archival,
            space_saving: r_space,
            max_quality: r_max_q,
            min_size: r_min_s,
            compatible: r_compat,
            max_resolution: r_max_r,
        },
    }
}

fn assign_best_copy_rows(
    groups: &DuplicateGroupsRepo<'_>,
    rows: Vec<(DuplicateGroup, Vec<GroupMemberRecord>)>,
    mode: BestCopyMode,
    now_unix_s: i64,
) -> Result<BestCopyOutcome> {
    let mut outcome = BestCopyOutcome::default();
    for (group, members) in rows {
        let scored = score_group_members(&members, mode);
        finalize_group(groups, &mut outcome, &group, scored, mode, now_unix_s)?;
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use dupesift_core::types::NormalizedPath;
    use dupesift_db::open_in_memory;
    use dupesift_db::repo::{NewFile, TrustLevel};

    use super::*;

    #[test]
    fn color_breaks_only_close_archival_ties() {
        let score = |lap, size| {
            score_quality(
                res(640, 360),
                Some(899_392),
                Some(&Codec::H264),
                Some("mp4"),
                size,
                Some(lap),
                Some(123_548_309.0),
                Some(0.16),
                None,
                BestCopyMode::Archival,
            )
        };
        let mut pair = [
            (FileId(1), score(277.4, 1_798_784)),
            (FileId(2), score(276.4, 1_798_803)),
        ];
        prefer_color_description(&mut pair, &[FileId(2)], BestCopyMode::Compatible);
        assert_eq!(archival_best(&pair), Some(FileId(1)));
        prefer_color_description(&mut pair, &[FileId(2)], BestCopyMode::Archival);
        assert_eq!(archival_best(&pair), Some(FileId(2)));
        pair[1].1 = score(276.4, 1_700_000);
        prefer_color_description(&mut pair, &[FileId(2)], BestCopyMode::Archival);
        assert_eq!(archival_best(&pair), Some(FileId(1)));
    }

    #[expect(clippy::unnecessary_wraps, reason = "ergonomic test constructor")]
    fn res(w: u32, h: u32) -> Option<Resolution> {
        Some(Resolution::new(w, h))
    }

    #[test]
    fn codec_efficiency_ranks_modern_codecs_higher() {
        assert!(
            codec_efficiency_x100(Some(&Codec::Av1), BestCopyMode::SpaceSaving)
                > codec_efficiency_x100(Some(&Codec::H265), BestCopyMode::SpaceSaving)
        );
        assert!(
            codec_efficiency_x100(Some(&Codec::H265), BestCopyMode::SpaceSaving)
                > codec_efficiency_x100(Some(&Codec::H264), BestCopyMode::SpaceSaving)
        );
        assert!(
            codec_efficiency_x100(Some(&Codec::H264), BestCopyMode::SpaceSaving)
                > codec_efficiency_x100(Some(&Codec::Mpeg2), BestCopyMode::SpaceSaving)
        );
    }

    #[test]
    fn unknown_codec_gets_conservative_baseline() {
        let baseline = codec_efficiency_x100(Some(&Codec::Mpeg2), BestCopyMode::SpaceSaving);
        assert_eq!(
            codec_efficiency_x100(None, BestCopyMode::SpaceSaving),
            baseline
        );
        assert_eq!(
            codec_efficiency_x100(
                Some(&Codec::Other("prores".into())),
                BestCopyMode::SpaceSaving
            ),
            baseline,
        );
    }

    fn score_test(
        resolution: Option<Resolution>,
        bitrate_bps: Option<i64>,
        codec: Option<&Codec>,
        size_bytes: i64,
    ) -> QualityScore {
        score_quality(
            resolution,
            bitrate_bps,
            codec,
            None,
            size_bytes,
            None,
            None,
            None,
            None,
            BestCopyMode::SpaceSaving,
        )
    }

    #[test]
    fn higher_resolution_dominates_bitrate() {
        let uhd = score_test(res(3840, 2160), Some(1_000_000), Some(&Codec::H264), 10);
        let sd = score_test(res(640, 480), Some(99_000_000), Some(&Codec::H264), 10);
        assert!(uhd > sd);
    }

    #[test]
    fn at_equal_resolution_effective_bitrate_decides() {
        let h264 = score_test(res(1920, 1080), Some(8_000_000), Some(&Codec::H264), 100);
        let h265_low = score_test(res(1920, 1080), Some(3_000_000), Some(&Codec::H265), 100);
        let h265_high = score_test(res(1920, 1080), Some(6_000_000), Some(&Codec::H265), 100);
        assert!(h264 > h265_low);
        assert!(h265_high > h264);
    }

    #[test]
    fn known_metadata_outranks_missing() {
        let known = score_test(res(1280, 720), Some(2_000_000), Some(&Codec::H264), 500);
        let no_res = score_test(None, Some(2_000_000), Some(&Codec::H264), 500);
        let no_bitrate = score_test(res(1280, 720), None, Some(&Codec::H264), 500);
        assert!(known > no_res, "known resolution beats unknown");
        assert!(known > no_bitrate, "known bitrate beats unknown");
    }

    #[test]
    fn empty_resolution_scores_zero_pixels() {
        let zero = score_test(
            Some(Resolution::new(0, 1080)),
            Some(1),
            Some(&Codec::H264),
            1,
        );
        assert_eq!(zero.pixels, 0);
    }

    #[test]
    fn filesize_breaks_ties_when_res_and_bitrate_match() {
        let big = score_test(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            2_000_000,
        );
        let small = score_test(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            1_000_000,
        );
        assert!(big > small);
    }

    #[test]
    fn select_best_picks_highest_score() {
        let best = select_best([
            (
                FileId(1),
                score_test(res(640, 480), Some(1_000_000), Some(&Codec::H264), 10),
            ),
            (
                FileId(2),
                score_test(res(1920, 1080), Some(1_000_000), Some(&Codec::H264), 10),
            ),
            (
                FileId(3),
                score_test(res(1280, 720), Some(1_000_000), Some(&Codec::H264), 10),
            ),
        ]);
        assert_eq!(best, Some(FileId(2)));
    }

    #[test]
    fn select_best_breaks_exact_ties_on_smallest_id() {
        let s = score_test(res(1920, 1080), Some(5_000_000), Some(&Codec::H264), 100);
        let best = select_best([(FileId(9), s), (FileId(4), s), (FileId(7), s)]);
        assert_eq!(best, Some(FileId(4)));
    }

    #[test]
    fn select_best_on_empty_is_none() {
        assert_eq!(select_best(std::iter::empty()), None);
    }

    #[test]
    fn original_tags_outrank_reencoded() {
        let clean = score_quality(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            None,
            100,
            None,
            None,
            None,
            None,
            BestCopyMode::SpaceSaving,
        );
        let reencoded = score_quality(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            None,
            100,
            None,
            None,
            None,
            Some("encoder:handbrake"),
            BestCopyMode::SpaceSaving,
        );
        assert!(clean > reencoded);
    }

    #[test]
    fn detail_metrics_rank_sharper_first() {
        let sharp = score_quality(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            None,
            100,
            Some(120.0),
            Some(45.0),
            None,
            None,
            BestCopyMode::SpaceSaving,
        );
        let blur = score_quality(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            None,
            100,
            Some(20.0),
            Some(45.0),
            None,
            None,
            BestCopyMode::SpaceSaving,
        );
        assert!(sharp > blur);

        let high_dct = score_quality(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            None,
            100,
            Some(50.0),
            Some(300.0),
            None,
            None,
            BestCopyMode::SpaceSaving,
        );
        let low_dct = score_quality(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            None,
            100,
            Some(50.0),
            Some(50.0),
            None,
            None,
            BestCopyMode::SpaceSaving,
        );
        assert!(high_dct > low_dct);
    }

    #[test]
    fn bpp_penalizes_over_compression() {
        let normal_bpp = score_quality(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            None,
            100,
            Some(50.0),
            Some(50.0),
            Some(0.12),
            None,
            BestCopyMode::SpaceSaving,
        );
        let low_bpp = score_quality(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            None,
            100,
            Some(50.0),
            Some(50.0),
            Some(0.02),
            None,
            BestCopyMode::SpaceSaving,
        );
        assert!(normal_bpp > low_bpp);
    }

    #[test]
    fn archival_mode_ignores_codec_efficiency_boost() {
        let h264 = score_quality(
            res(1920, 1080),
            Some(8_000_000),
            Some(&Codec::H264),
            None,
            100,
            None,
            None,
            None,
            None,
            BestCopyMode::Archival,
        );
        let h265 = score_quality(
            res(1920, 1080),
            Some(6_000_000),
            Some(&Codec::H265),
            None,
            100,
            None,
            None,
            None,
            None,
            BestCopyMode::Archival,
        );
        assert!(h264 > h265);
    }

    #[test]
    fn max_quality_mode_ignores_encoder_tags_penalty() {
        let clean = score_quality(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            None,
            100,
            None,
            None,
            None,
            None,
            BestCopyMode::MaxQuality,
        );
        let reencoded = score_quality(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            None,
            100,
            None,
            None,
            None,
            Some("encoder:handbrake"),
            BestCopyMode::MaxQuality,
        );
        assert_eq!(clean, reencoded);
    }

    #[test]
    fn min_size_mode_picks_smallest_file() {
        let big = score_quality(
            res(3840, 2160),
            Some(15_000_000),
            Some(&Codec::H265),
            None,
            2_000_000,
            Some(100.0),
            Some(100.0),
            None,
            None,
            BestCopyMode::MinSize,
        );
        let small = score_quality(
            res(640, 480),
            Some(500_000),
            Some(&Codec::H264),
            None,
            100_000,
            Some(10.0),
            Some(10.0),
            None,
            None,
            BestCopyMode::MinSize,
        );
        assert!(small > big);
    }

    #[test]
    fn compatible_mode_prefers_h264_and_mp4() {
        let h264_mp4 = score_quality(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            Some("mp4"),
            100,
            None,
            None,
            None,
            None,
            BestCopyMode::Compatible,
        );
        let h264_mkv = score_quality(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H264),
            Some("mkv"),
            100,
            None,
            None,
            None,
            None,
            BestCopyMode::Compatible,
        );
        let h265_mp4 = score_quality(
            res(1920, 1080),
            Some(5_000_000),
            Some(&Codec::H265),
            Some("mp4"),
            100,
            None,
            None,
            None,
            None,
            BestCopyMode::Compatible,
        );
        assert!(h264_mp4 > h264_mkv);
        assert!(h264_mp4 > h265_mp4);
    }

    fn seed_file(
        db: &Database,
        path: &str,
        resolution: Option<Resolution>,
        bitrate_bps: Option<i64>,
        codec: Option<Codec>,
        size_bytes: i64,
    ) -> FileId {
        let new_file = NewFile {
            path: NormalizedPath::new(path),
            size_bytes,
            mtime_ns: 0,
            codec,
            bitrate_bps,
            resolution,
            first_seen_at: 0,
            last_seen_at: 0,
            ..Default::default()
        };
        FilesRepo::new(db.conn()).insert(&new_file).unwrap()
    }

    fn insert_orphan_member(db: &Database, group_id: i64, file_id: i64) {
        db.conn()
            .execute_batch("PRAGMA foreign_keys = OFF;")
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO duplicate_group_members (group_id, file_id) VALUES (?1, ?2)",
                [group_id, file_id],
            )
            .unwrap();
        db.conn()
            .execute_batch("PRAGMA foreign_keys = ON;")
            .unwrap();
    }

    fn force_best_file_id(db: &Database, group_id: i64, file_id: i64) {
        db.conn()
            .execute_batch("PRAGMA foreign_keys = OFF;")
            .unwrap();
        db.conn()
            .execute(
                "UPDATE duplicate_groups SET best_file_id = ?1 WHERE id = ?2",
                [file_id, group_id],
            )
            .unwrap();
        db.conn()
            .execute_batch("PRAGMA foreign_keys = ON;")
            .unwrap();
    }

    struct FixtureIds {
        all_orphan: i64,
        all_deleted: i64,
        memberless: i64,
        mixed: i64,
        mixed_live: FileId,
        healthy: i64,
        healthy_best: FileId,
    }

    fn seed_equivalence_fixture(db: &Database) -> FixtureIds {
        let groups = DuplicateGroupsRepo::new(db.conn());

        let all_orphan = groups.create(TrustLevel::Exact, 0).unwrap();
        insert_orphan_member(db, all_orphan, 9_201);
        insert_orphan_member(db, all_orphan, 9_202);
        force_best_file_id(db, all_orphan, 9_201);

        let all_deleted = groups.create(TrustLevel::Exact, 0).unwrap();
        let d1 = seed_file(
            db,
            "eq_deleted1.mp4",
            res(1920, 1080),
            Some(5_000_000),
            Some(Codec::H264),
            100,
        );
        let d2 = seed_file(
            db,
            "eq_deleted2.mp4",
            res(1280, 720),
            Some(2_000_000),
            Some(Codec::H264),
            60,
        );
        groups.add_member(all_deleted, d1).unwrap();
        groups.add_member(all_deleted, d2).unwrap();
        groups.set_best(all_deleted, Some(d1), 0).unwrap();
        FilesRepo::new(db.conn()).mark_deleted(d1, 1).unwrap();
        FilesRepo::new(db.conn()).mark_deleted(d2, 1).unwrap();

        let memberless = groups.create(TrustLevel::Possible, 0).unwrap();

        let mixed = groups.create(TrustLevel::VeryLikely, 0).unwrap();
        let mixed_live = seed_file(
            db,
            "eq_mixed_live.mp4",
            res(1280, 720),
            Some(3_000_000),
            Some(Codec::H264),
            40,
        );
        let mixed_gone = seed_file(
            db,
            "eq_mixed_gone.mp4",
            res(3840, 2160),
            Some(9_000_000),
            Some(Codec::H265),
            80,
        );
        groups.add_member(mixed, mixed_live).unwrap();
        groups.add_member(mixed, mixed_gone).unwrap();
        FilesRepo::new(db.conn())
            .mark_deleted(mixed_gone, 1)
            .unwrap();
        insert_orphan_member(db, mixed, 9_203);

        let healthy = groups.create(TrustLevel::Exact, 0).unwrap();
        let healthy_worse = seed_file(
            db,
            "eq_healthy_sd.mp4",
            res(640, 480),
            Some(1_000_000),
            Some(Codec::H264),
            10,
        );
        let healthy_best = seed_file(
            db,
            "eq_healthy_hd.mp4",
            res(1920, 1080),
            Some(5_000_000),
            Some(Codec::H264),
            100,
        );
        groups.add_member(healthy, healthy_worse).unwrap();
        groups.add_member(healthy, healthy_best).unwrap();

        FixtureIds {
            all_orphan,
            all_deleted,
            memberless,
            mixed,
            mixed_live,
            healthy,
            healthy_best,
        }
    }

    fn best_of(db: &Database, gid: i64) -> Option<FileId> {
        DuplicateGroupsRepo::new(db.conn())
            .get(gid)
            .unwrap()
            .unwrap()
            .best_file_id
    }

    #[test]
    fn archival_keeps_real_resolution_and_abstains_on_incomplete_or_unrelated_metrics() {
        let native = score_quality(
            res(1280, 720),
            Some(4_000_000),
            Some(&Codec::H264),
            None,
            500,
            Some(150.),
            Some(80_000.),
            Some(0.18),
            None,
            BestCopyMode::Archival,
        );
        let small = QualityScore {
            pixels: native.pixels / 4,
            laplacian_variance: 3 * native.laplacian_variance,
            bpp_scaled: 2 * native.bpp_scaled,
            ..native
        };
        let weak = QualityScore {
            laplacian_variance: native.laplacian_variance / 10,
            ..native
        };
        assert!(!better_reference(native, small));
        assert!(better_reference(weak, small));
        assert!(!better_reference(
            weak,
            QualityScore {
                dct_energy: 0,
                ..small
            }
        ));
        assert!(!better_reference(
            weak,
            QualityScore {
                dct_energy: 3 * native.dct_energy,
                ..small
            }
        ));
        assert!(!better_reference(
            weak,
            QualityScore {
                bpp_scaled: 0,
                ..small
            }
        ));
        assert_eq!(
            archival_best(&[(FileId(3), native), (FileId(1), native)]),
            Some(FileId(1))
        );
    }

    #[test]
    fn archival_checks_corroborating_peers_before_rejecting_moderate_sharpening() {
        let score = |pixels, laplacian_variance, dct_energy, bpp_scaled| QualityScore {
            pixels,
            laplacian_variance,
            dct_energy,
            bpp_scaled,
            encoder_score: 1,
            effective_bitrate: bpp_scaled,
            size_bytes: bpp_scaled,
        };
        let sharp = (FileId(1), score(230_400, 3627, 216, 8981));
        let original = (FileId(2), score(230_400, 1066, 211, 3869));
        let smaller = (FileId(3), score(57_600, 2781, 200, 4861));
        let peer = (FileId(4), score(230_400, 1029, 201, 4359));
        assert_eq!(archival_best(&[sharp, original]), Some(original.0));
        assert_eq!(archival_best(&[original, sharp]), Some(original.0));
        let blurred = (FileId(5), score(230_400, 48, 185, 2960));
        let detailed = (FileId(6), score(230_400, 844, 197, 5094));
        assert_eq!(archival_best(&[blurred, detailed]), Some(detailed.0));
        assert_eq!(archival_best(&[sharp, original, smaller]), Some(sharp.0));
        assert_eq!(
            archival_best(&[sharp, original, (FileId(5), original.1)]),
            Some(sharp.0)
        );
        assert_eq!(
            archival_best(&[sharp, original, smaller, peer]),
            Some(original.0)
        );
        assert_eq!(
            archival_best(&[peer, smaller, original, sharp]),
            Some(original.0)
        );
        let unrelated = (
            peer.0,
            QualityScore {
                dct_energy: 110,
                ..peer.1
            },
        );
        assert_eq!(archival_best(&[sharp, original, unrelated]), Some(sharp.0));
    }

    #[test]
    fn archival_prefers_the_reference_over_artificial_detail() {
        let mut db = open_in_memory().unwrap();
        let native = seed_file(
            &db,
            "/synthetic/reference.mp4",
            res(640, 360),
            Some(1_000_000),
            Some(Codec::H264),
            100,
        );
        let up = seed_file(
            &db,
            "/synthetic/large.mp4",
            res(1280, 720),
            Some(2_000_000),
            Some(Codec::H264),
            200,
        );
        let sharp = seed_file(
            &db,
            "/synthetic/sharp.mp4",
            res(640, 360),
            Some(2_000_000),
            Some(Codec::H264),
            200,
        );
        let lossy = seed_file(
            &db,
            "/synthetic/lossy.mp4",
            res(640, 360),
            Some(300_000),
            Some(Codec::H264),
            30,
        );
        let files = FilesRepo::new(db.conn());
        for (id, lap, bpp) in [
            (native, 200., 0.18),
            (up, 20., 0.09),
            (sharp, 1400., 0.36),
            (lossy, 211., 0.054),
        ] {
            files
                .update_quality_stats(id, Some(lap), Some(100_000.), Some(bpp))
                .unwrap();
        }
        let groups = DuplicateGroupsRepo::new(db.conn());
        let mut ids = Vec::new();
        for other in [up, sharp, lossy] {
            let gid = groups.create(TrustLevel::VeryLikely, 1).unwrap();
            groups.add_member(gid, other).unwrap();
            groups.add_member(gid, native).unwrap();
            ids.push(gid);
        }
        let mixed = groups.create(TrustLevel::VeryLikely, 1).unwrap();
        for id in [sharp, native, up] {
            groups.add_member(mixed, id).unwrap();
        }
        let partial = groups.create(TrustLevel::Possible, 1).unwrap();
        groups.add_member(partial, up).unwrap();
        groups.add_member(partial, native).unwrap();
        assign_best_copies(&mut db, 2).unwrap();
        assert_eq!(best_of(&db, partial), Some(up));
        assert_eq!(best_of(&db, mixed), Some(native));
        for &gid in &ids {
            assert_eq!(best_of(&db, gid), Some(native));
        }
        let groups = DuplicateGroupsRepo::new(db.conn());
        let rows = groups.list_groups_with_member_records().unwrap();
        assign_best_copy_rows(&groups, rows, BestCopyMode::MaxResolution, 3).unwrap();
        assert_eq!(best_of(&db, ids[0]), Some(up));
        assert_eq!(best_of(&db, mixed), Some(up));
    }

    #[test]
    fn legacy_and_joined_paths_produce_identical_outcomes_across_fixtures() {
        let mut legacy_db = open_in_memory().unwrap();
        let mut joined_db = open_in_memory().unwrap();
        let legacy_ids = seed_equivalence_fixture(&legacy_db);
        let joined_ids = seed_equivalence_fixture(&joined_db);

        let legacy_out = assign_best_copies_legacy(&mut legacy_db, 1_000).unwrap();
        let joined_out = assign_best_copies(&mut joined_db, 1_000).unwrap();

        assert_eq!(legacy_out, joined_out, "BestCopyOutcome counters diverge");
        assert_eq!(legacy_out.groups_updated, 4);
        assert_eq!(legacy_out.groups_unchanged, 1);
        assert_eq!(legacy_out.groups_without_active_members, 3);

        assert_eq!(best_of(&legacy_db, legacy_ids.all_orphan), None);
        assert_eq!(best_of(&joined_db, joined_ids.all_orphan), None);
        assert_eq!(best_of(&legacy_db, legacy_ids.all_deleted), None);
        assert_eq!(best_of(&joined_db, joined_ids.all_deleted), None);

        assert_eq!(best_of(&legacy_db, legacy_ids.memberless), None);
        assert_eq!(best_of(&joined_db, joined_ids.memberless), None);

        assert_eq!(
            best_of(&legacy_db, legacy_ids.mixed),
            Some(legacy_ids.mixed_live)
        );
        assert_eq!(
            best_of(&joined_db, joined_ids.mixed),
            Some(joined_ids.mixed_live)
        );

        assert_eq!(
            best_of(&legacy_db, legacy_ids.healthy),
            Some(legacy_ids.healthy_best)
        );
        assert_eq!(
            best_of(&joined_db, joined_ids.healthy),
            Some(joined_ids.healthy_best)
        );
    }

    #[test]
    fn joined_driver_makes_exactly_two_read_calls() {
        let mut db = open_in_memory().unwrap();
        let a = seed_file(
            &db,
            "ac5_a.mp4",
            res(1280, 720),
            Some(2_000_000),
            Some(Codec::H264),
            10,
        );
        let b = seed_file(
            &db,
            "ac5_b.mp4",
            res(1920, 1080),
            Some(4_000_000),
            Some(Codec::H264),
            20,
        );
        let groups = DuplicateGroupsRepo::new(db.conn());
        let gid = groups.create(TrustLevel::Exact, 0).unwrap();
        groups.add_member(gid, a).unwrap();
        groups.add_member(gid, b).unwrap();

        READ_QUERY_COUNT.with(|c| c.set(0));
        assign_best_copies(&mut db, 1_000).unwrap();
        let count = READ_QUERY_COUNT.with(std::cell::Cell::get);

        assert_eq!(
            count, 2,
            "expected exactly 2 read calls (settings load + JOIN), got {count}",
        );
    }

    #[test]
    fn changed_ranking_skips_ranked_unrelated_groups() {
        let mut db = open_in_memory().unwrap();
        let a_low = seed_file(
            &db,
            "affected_low.mp4",
            res(640, 480),
            Some(1_000_000),
            Some(Codec::H264),
            10,
        );
        let a_high = seed_file(
            &db,
            "affected_high.mp4",
            res(1920, 1080),
            Some(5_000_000),
            Some(Codec::H264),
            50,
        );
        let b_low = seed_file(
            &db,
            "unrelated_low.mp4",
            res(640, 480),
            Some(1_000_000),
            Some(Codec::H264),
            10,
        );
        let b_high = seed_file(
            &db,
            "unrelated_high.mp4",
            res(1920, 1080),
            Some(5_000_000),
            Some(Codec::H264),
            50,
        );
        let groups = DuplicateGroupsRepo::new(db.conn());
        let affected = groups.create(TrustLevel::Exact, 0).unwrap();
        groups.add_member(affected, a_low).unwrap();
        groups.add_member(affected, a_high).unwrap();
        let unrelated = groups.create(TrustLevel::Exact, 0).unwrap();
        groups.add_member(unrelated, b_low).unwrap();
        groups.add_member(unrelated, b_high).unwrap();
        groups.set_best(affected, Some(a_low), 0).unwrap();
        groups.set_best(unrelated, Some(b_low), 0).unwrap();

        let outcome =
            assign_best_copies_for_changes(&mut db, 1_000, &BTreeSet::from([a_high])).unwrap();

        assert_eq!(outcome.groups_updated, 1);
        assert_eq!(best_of(&db, affected), Some(a_high));
        assert_eq!(
            best_of(&db, unrelated),
            Some(b_low),
            "변경과 무관하고 이미 ranking된 그룹은 다시 읽거나 갱신하지 않는다",
        );
    }

    #[test]
    fn changed_ranking_covers_every_group_of_every_changed_file() {
        let mut db = open_in_memory().unwrap();
        let file = |db: &Database, name: &str, high: bool| {
            if high {
                seed_file(
                    db,
                    name,
                    res(1920, 1080),
                    Some(5_000_000),
                    Some(Codec::H264),
                    50,
                )
            } else {
                seed_file(
                    db,
                    name,
                    res(640, 480),
                    Some(1_000_000),
                    Some(Codec::H264),
                    10,
                )
            }
        };
        let shared_high = file(&db, "shared_high.mp4", true);
        let a_low = file(&db, "a_low.mp4", false);
        let b_low = file(&db, "b_low.mp4", false);
        let c_low = file(&db, "c_low.mp4", false);
        let c_high = file(&db, "c_high.mp4", true);
        let d_low = file(&db, "d_low.mp4", false);
        let d_high = file(&db, "d_high.mp4", true);
        let groups = DuplicateGroupsRepo::new(db.conn());
        let make = |members: [FileId; 2]| {
            let gid = groups.create(TrustLevel::Exact, 0).unwrap();
            for member in members {
                groups.add_member(gid, member).unwrap();
            }
            groups.set_best(gid, Some(members[1]), 0).unwrap();
            gid
        };
        let g1 = make([shared_high, a_low]);
        let g2 = make([shared_high, b_low]);
        let g3 = make([c_high, c_low]);
        let unrelated = make([d_high, d_low]);

        let outcome =
            assign_best_copies_for_changes(&mut db, 1_000, &BTreeSet::from([shared_high, c_high]))
                .unwrap();

        assert_eq!(outcome.groups_updated, 3);
        assert_eq!(best_of(&db, g1), Some(shared_high));
        assert_eq!(best_of(&db, g2), Some(shared_high));
        assert_eq!(best_of(&db, g3), Some(c_high));
        assert_eq!(best_of(&db, unrelated), Some(d_low));
    }

    fn member_record(file_id: i64) -> GroupMemberRecord {
        GroupMemberRecord {
            file_id: FileId(file_id),
            resolution: res(1920, 1080),
            bitrate_bps: Some(5_000_000),
            codec: Some(Codec::H264),
            container: Some("mp4".into()),
            size_bytes: 1_000_000,
            laplacian_variance: Some(100.0),
            dct_energy: Some(50.0),
            bpp: Some(0.10),
            encoder_tags: None,
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn rank_group_mode_reports_every_first_separating_criterion() {
        assert_eq!(
            rank_group_mode(&[], TrustLevel::VeryLikely, BestCopyMode::Archival),
            (None, None)
        );
        let base = member_record(1);
        assert_eq!(
            rank_group_mode(
                std::slice::from_ref(&base),
                TrustLevel::VeryLikely,
                BestCopyMode::Archival
            ),
            (Some(FileId(1)), Some(BestCopyReason::SingleCopy))
        );

        // Pixels
        let mut hi_px = member_record(2);
        hi_px.resolution = res(3840, 2160);
        assert_eq!(
            rank_group_mode(
                &[base.clone(), hi_px],
                TrustLevel::VeryLikely,
                BestCopyMode::Archival
            ),
            (Some(FileId(2)), Some(BestCopyReason::Pixels))
        );

        // Encoder (original tags vs re-encoded)
        let mut reencoded = member_record(2);
        reencoded.encoder_tags = Some("encoder:handbrake".into());
        assert_eq!(
            rank_group_mode(
                &[base.clone(), reencoded],
                TrustLevel::VeryLikely,
                BestCopyMode::Archival
            ),
            (Some(FileId(1)), Some(BestCopyReason::Encoder))
        );

        // Encoder in Compatible mode (h264+mp4 vs hevc+mkv)
        let mut incompatible = member_record(2);
        incompatible.codec = Some(Codec::H265);
        incompatible.container = Some("mkv".into());
        assert_eq!(
            rank_group_mode(
                &[base.clone(), incompatible],
                TrustLevel::VeryLikely,
                BestCopyMode::Compatible
            ),
            (Some(FileId(1)), Some(BestCopyReason::Encoder))
        );

        // Sharpness (laplacian_variance)
        let mut sharper = member_record(2);
        sharper.laplacian_variance = Some(150.0);
        assert_eq!(
            rank_group_mode(
                &[base.clone(), sharper],
                TrustLevel::VeryLikely,
                BestCopyMode::Archival
            ),
            (Some(FileId(2)), Some(BestCopyReason::Sharpness))
        );

        // DCT energy
        let mut rich_dct = member_record(2);
        rich_dct.dct_energy = Some(90.0);
        assert_eq!(
            rank_group_mode(
                &[base.clone(), rich_dct],
                TrustLevel::VeryLikely,
                BestCopyMode::Archival
            ),
            (Some(FileId(2)), Some(BestCopyReason::Dct))
        );

        // BPP
        let mut hi_bpp = member_record(2);
        hi_bpp.bpp = Some(0.25);
        assert_eq!(
            rank_group_mode(
                &[base.clone(), hi_bpp],
                TrustLevel::VeryLikely,
                BestCopyMode::Archival
            ),
            (Some(FileId(2)), Some(BestCopyReason::Bpp))
        );

        // Bitrate (and codec efficiency in SpaceSaving)
        let mut hi_br = member_record(2);
        hi_br.bitrate_bps = Some(8_000_000);
        assert_eq!(
            rank_group_mode(
                &[base.clone(), hi_br],
                TrustLevel::VeryLikely,
                BestCopyMode::Archival
            ),
            (Some(FileId(2)), Some(BestCopyReason::Bitrate))
        );

        // Size (Archival prefers larger; MinSize prefers smaller)
        let mut larger = member_record(2);
        larger.size_bytes = 2_000_000;
        assert_eq!(
            rank_group_mode(
                &[base.clone(), larger.clone()],
                TrustLevel::VeryLikely,
                BestCopyMode::Archival
            ),
            (Some(FileId(2)), Some(BestCopyReason::Size))
        );
        assert_eq!(
            rank_group_mode(
                &[base.clone(), larger],
                TrustLevel::VeryLikely,
                BestCopyMode::MinSize
            ),
            (Some(FileId(1)), Some(BestCopyReason::Size))
        );

        // ID tie-breaker
        let tie = member_record(2);
        assert_eq!(
            rank_group_mode(
                &[tie, base.clone()],
                TrustLevel::VeryLikely,
                BestCopyMode::Archival
            ),
            (Some(FileId(1)), Some(BestCopyReason::Id))
        );
        assert_eq!(
            rank_group_mode(
                &[member_record(2), base],
                TrustLevel::VeryLikely,
                BestCopyMode::MinSize
            ),
            (Some(FileId(1)), Some(BestCopyReason::Id))
        );

        // LikelyOriginal: archival_best overrides upscaled copy with weak edges
        let orig = GroupMemberRecord {
            file_id: FileId(10),
            resolution: res(1280, 720),
            bitrate_bps: Some(3_000_000),
            codec: Some(Codec::H264),
            container: Some("mp4".into()),
            size_bytes: 2_000_000,
            laplacian_variance: Some(200.0),
            dct_energy: Some(100.0),
            bpp: Some(0.15),
            encoder_tags: None,
        };
        let upscaled = GroupMemberRecord {
            file_id: FileId(11),
            resolution: res(2560, 1440),
            bitrate_bps: Some(4_000_000),
            codec: Some(Codec::H264),
            container: Some("mp4".into()),
            size_bytes: 3_000_000,
            laplacian_variance: Some(25.0),
            dct_energy: Some(100.0),
            bpp: Some(0.05),
            encoder_tags: None,
        };
        assert_eq!(
            rank_group_mode(
                &[orig.clone(), upscaled.clone()],
                TrustLevel::VeryLikely,
                BestCopyMode::Archival
            ),
            (Some(FileId(10)), Some(BestCopyReason::LikelyOriginal))
        );
        // MaxResolution does not apply archival_best override
        assert_eq!(
            rank_group_mode(
                &[orig, upscaled],
                TrustLevel::VeryLikely,
                BestCopyMode::MaxResolution
            ),
            (Some(FileId(11)), Some(BestCopyReason::Pixels))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn rank_group_all_modes_matches_db_best_file_id_for_every_active_mode() {
        let mut db = open_in_memory().unwrap();
        let insert = |db: &Database,
                      path: &str,
                      resolution: Option<Resolution>,
                      bitrate_bps: Option<i64>,
                      codec: Option<Codec>,
                      container: Option<&str>,
                      size_bytes: i64,
                      lap: Option<f64>,
                      dct: Option<f64>,
                      bpp: Option<f64>,
                      tags: Option<&str>| {
            FilesRepo::new(db.conn())
                .insert(&NewFile {
                    path: NormalizedPath::new(path),
                    size_bytes,
                    codec,
                    container: container.map(str::to_owned),
                    bitrate_bps,
                    resolution,
                    laplacian_variance: lap,
                    dct_energy: dct,
                    bpp,
                    encoder_tags: tags.map(str::to_owned),
                    ..Default::default()
                })
                .unwrap()
        };

        // Group 1: distinct winners across modes (archival/compatible/space_saving/min_size/max_quality)
        let f_archival = insert(
            &db,
            "/v/archival.mkv",
            res(1920, 1080),
            Some(9_000_000),
            Some(Codec::H264),
            Some("mkv"),
            9_000_000,
            Some(100.0),
            Some(50.0),
            Some(0.10),
            None,
        );
        let f_av1 = insert(
            &db,
            "/v/av1.webm",
            res(1920, 1080),
            Some(6_000_000),
            Some(Codec::Av1),
            Some("webm"),
            6_000_000,
            Some(100.0),
            Some(50.0),
            Some(0.10),
            Some("encoder:svt-av1"),
        );
        let f_compat = insert(
            &db,
            "/v/compat.mp4",
            res(1920, 1080),
            Some(5_000_000),
            Some(Codec::H264),
            Some("mp4"),
            5_000_000,
            Some(100.0),
            Some(50.0),
            Some(0.10),
            None,
        );
        let f_tiny = insert(
            &db,
            "/v/tiny.mp4",
            res(1280, 720),
            Some(1_000_000),
            Some(Codec::H265),
            Some("mp4"),
            500_000,
            Some(80.0),
            Some(40.0),
            Some(0.08),
            None,
        );

        // Group 2: archival_best prefers native 720p over upscaled 1440p
        let f_native = insert(
            &db,
            "/v/native.mp4",
            res(1280, 720),
            Some(3_000_000),
            Some(Codec::H264),
            Some("mp4"),
            2_000_000,
            Some(200.0),
            Some(100.0),
            Some(0.15),
            None,
        );
        let f_upscaled = insert(
            &db,
            "/v/upscaled.mp4",
            res(2560, 1440),
            Some(4_000_000),
            Some(Codec::H264),
            Some("mp4"),
            3_000_000,
            Some(25.0),
            Some(100.0),
            Some(0.05),
            None,
        );

        let (g1, g2) = {
            let groups = DuplicateGroupsRepo::new(db.conn());
            let g1 = groups.create(TrustLevel::VeryLikely, 0).unwrap();
            for f in [f_archival, f_av1, f_compat, f_tiny] {
                groups.add_member(g1, f).unwrap();
            }
            let g2 = groups.create(TrustLevel::VeryLikely, 0).unwrap();
            for f in [f_native, f_upscaled] {
                groups.add_member(g2, f).unwrap();
            }
            (g1, g2)
        };

        let all_modes = [
            BestCopyMode::Archival,
            BestCopyMode::SpaceSaving,
            BestCopyMode::MaxQuality,
            BestCopyMode::MinSize,
            BestCopyMode::Compatible,
            BestCopyMode::MaxResolution,
        ];

        let rows = DuplicateGroupsRepo::new(db.conn())
            .list_groups_with_member_records()
            .unwrap();
        let all_mode_results: std::collections::HashMap<i64, GroupBest> = rows
            .iter()
            .map(|(g, members)| (g.id, rank_group_all_modes(g.id, members, g.trust_level)))
            .collect();

        // Check distinct winners in g1 across modes
        let gb1 = all_mode_results[&g1];
        assert_eq!(gb1.by_mode.archival, Some(f_archival.0));
        assert_eq!(gb1.by_mode.max_quality, Some(f_av1.0));
        assert_eq!(gb1.by_mode.compatible, Some(f_compat.0));
        assert_eq!(gb1.by_mode.min_size, Some(f_tiny.0));
        // Check archival override in g2
        let gb2 = all_mode_results[&g2];
        assert_eq!(gb2.by_mode.archival, Some(f_native.0));
        assert_eq!(
            gb2.reason_by_mode.archival,
            Some(BestCopyReason::LikelyOriginal)
        );
        assert_eq!(gb2.by_mode.max_resolution, Some(f_upscaled.0));
        assert_eq!(
            gb2.reason_by_mode.max_resolution,
            Some(BestCopyReason::Pixels)
        );

        // Verify active mode ALWAYS equals DB duplicate_groups.best_file_id for every mode
        for mode in all_modes {
            let settings = dupesift_ipc::DaemonSettings {
                best_copy_mode: mode,
                ..dupesift_ipc::DaemonSettings::default()
            };
            DaemonSettingsRepo::new(db.conn())
                .save(&settings.to_blob().unwrap())
                .unwrap();
            assign_best_copies(&mut db, 100).unwrap();
            for gid in [g1, g2] {
                let db_best = best_of(&db, gid).map(|id| id.0);
                assert_eq!(
                    all_mode_results[&gid].by_mode.get(mode),
                    db_best,
                    "mode {mode:?} group {gid}: rank_group_all_modes must match DB best_file_id"
                );
            }
        }
    }
}
