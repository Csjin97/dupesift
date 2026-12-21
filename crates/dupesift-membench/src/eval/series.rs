//! 시리즈 인트로·아웃트로 공유 오탐 평가 코퍼스.
//!
//! 매처 규칙은 `dupesift-matcher` `partial/opening.rs`. 같은 시리즈 회차는 공통
//! 오프닝·엔딩 소재를 공유하고 본편은 서로 다르다. 인트로가 회차 길이의 20%~60%를 차지하도록 본편 길이를
//! 바꾼다. 인트로 소재는 `INTRO_SOURCE_PREFIX`가 붙은 원본 ID로 적어 채점기가 비율과 관계없이 `None`으로
//! 본다. 양성 대조군(회차 재인코딩·크롭 사본, 오프닝 포함 앞부분 클립, 본편 중간 클립)은 사본으로 남는다.
//!
//! 오프닝만 담은 파일은 넣지 않는다. 그 파일은 모든 회차의 정당한 부분 사본이라 그룹 단위로 회차들을 한
//! 그룹에 잇게 되며, 별도 사례로 다룬다.

use std::path::{Path, PathBuf};

use dupesift_core::types::Codec;
use dupesift_core::{Error, Result};
use dupesift_synth::{ConcatPart, FfmpegBinaries, Filter, Recipe, RenderPlan, render};

use super::hard_neg::{SEED, SourceItem, is_blender_movie, list_candidate_sources, normalize_raw};
use crate::corpus_audio::plan_concat;
use crate::eval::{Entry, INTRO_SOURCE_PREFIX, Segment, format_entry};

/// 회차 파일 유형.
pub const EPISODE_TYPE: &str = "series_episode";

/// 렌더링할 조각: 실제 원본 구간과 정답에 적을 구간(인트로 소재는 별도 ID).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    /// 실제 픽셀을 가져올 원본 ID.
    pub source: String,
    pub start_ms: u64,
    pub len_ms: u64,
    /// 정답에 적을 원본 ID(인트로 소재면 `INTRO_SOURCE_PREFIX` + 이름, 아니면 `source`).
    pub label: String,
    /// 정답 구간 시작(인트로 소재는 소재 안 위치).
    pub label_start_ms: u64,
}

impl Piece {
    fn body(source: &str, start_ms: u64, end_ms: u64) -> Self {
        Self {
            source: source.to_owned(),
            start_ms,
            len_ms: end_ms - start_ms,
            label: source.to_owned(),
            label_start_ms: start_ms,
        }
    }

    fn segment(&self) -> Segment {
        Segment {
            source: self.label.clone(),
            start_ms: self.label_start_ms,
            end_ms: self.label_start_ms + self.len_ms,
        }
    }
}

/// 인트로·아웃트로 소재: 원본 구간 하나에 이름을 붙인다.
#[derive(Debug, Clone)]
struct Intro {
    name: &'static str,
    source: String,
    start_ms: u64,
    len_ms: u64,
}

impl Intro {
    fn piece(&self, len_ms: u64) -> Piece {
        assert!(len_ms <= self.len_ms, "인트로 소재보다 긴 조각");
        Piece {
            source: self.source.clone(),
            start_ms: self.start_ms,
            len_ms,
            label: format!("{INTRO_SOURCE_PREFIX}{}", self.name),
            label_start_ms: 0,
        }
    }
}

/// 렌더링 방식.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Make {
    /// 조각들을 이어 붙인다.
    Concat(Vec<Piece>),
    /// 이미 만든 코퍼스 파일을 다시 인코딩한다(선택 필터).
    Copy { of: String, crop: bool },
}

/// 코퍼스 파일 하나의 계획.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub entry: Entry,
    pub make: Make,
}

fn concat(file: &str, item_type: &str, series: &str, pieces: Vec<Piece>) -> Planned {
    let segments = pieces.iter().map(Piece::segment).collect();
    Planned {
        entry: Entry::new(file, item_type, series, false, segments),
        make: Make::Concat(pieces),
    }
}

fn copy_of(base: &Planned, file: &str, item_type: &str, crop: bool) -> Planned {
    let mut entry = base.entry.clone();
    file.clone_into(&mut entry.file);
    item_type.clone_into(&mut entry.item_type);
    Planned {
        entry,
        make: Make::Copy {
            of: base.entry.file.clone(),
            crop,
        },
    }
}

/// 오프닝 외에 본편 클립도 공유하는 회차의 유형(S5 1·2화: 서로 Clip).
pub const SHARED_CLIP_EPISODE_TYPE: &str = "series_episode_shared_clip";

/// 필요한 대담 원본 수.
const TALKS: usize = 10;

/// 시리즈 코퍼스 계획. `talks`는 서로 다른 대담 원본 10개(200초 이상).
///
/// # Panics
///
/// `talks.len() < 10`이면 패닉한다.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn plan_series(bbb: &str, ed: &str, tos: &str, cam: &str, talks: &[&str]) -> Vec<Planned> {
    assert!(talks.len() >= TALKS, "대담 원본은 {TALKS}개 이상이어야 함");
    let op1 = Intro {
        name: "op1",
        source: tos.to_owned(),
        start_ms: 40_000,
        len_ms: 60_000,
    };
    let op2 = Intro {
        name: "op2",
        source: ed.to_owned(),
        start_ms: 10_000,
        len_ms: 30_000,
    };
    let ed2 = Intro {
        name: "ed2",
        source: cam.to_owned(),
        start_ms: 10_000,
        len_ms: 30_000,
    };
    let op3 = Intro {
        name: "op3",
        source: tos.to_owned(),
        start_ms: 110_000,
        len_ms: 90_000,
    };
    let ed4 = Intro {
        name: "ed4",
        source: cam.to_owned(),
        start_ms: 50_000,
        len_ms: 60_000,
    };
    // Tears of Steel에서 다른 시리즈가 쓰지 않는 구간.
    let op5 = Intro {
        name: "op5",
        source: tos.to_owned(),
        start_ms: 200_000,
        len_ms: 50_000,
    };

    let mut out = Vec::new();

    // S1: 오프닝 60초 + Big Buck Bunny 본편 40·90·150·240초 (인트로 비율 60·40·29·20%).
    let s1_bodies = [
        (20_000, 60_000),
        (70_000, 160_000),
        (170_000, 320_000),
        (330_000, 570_000),
    ];
    for (i, &(s, e)) in s1_bodies.iter().enumerate() {
        out.push(concat(
            &format!("s1_ep{}.mp4", i + 1),
            EPISODE_TYPE,
            "s1",
            vec![op1.piece(60_000), Piece::body(bbb, s, e)],
        ));
    }

    // S2: 오프닝 30초 + Elephants Dream 본편 60·120·180·190초 + 엔딩 30초 (인트로 비율 50·33·25·24%).
    let s2_bodies = [
        (60_000, 120_000),
        (130_000, 250_000),
        (260_000, 440_000),
        (450_000, 640_000),
    ];
    for (i, &(s, e)) in s2_bodies.iter().enumerate() {
        out.push(concat(
            &format!("s2_ep{}.mp4", i + 1),
            EPISODE_TYPE,
            "s2",
            vec![op2.piece(30_000), Piece::body(ed, s, e), ed2.piece(30_000)],
        ));
    }

    // S3: 오프닝 90초 + 대담 본편 60초 4편·180초 2편 (인트로 비율 60·33%). 대담 원본끼리는 배경이 비슷할
    // 수 있으므로(동일 배경 오탐) 결과를 볼 때 본편끼리의 유사도와 분리한다.
    for (i, talk) in talks.iter().take(6).enumerate() {
        let end = if i < 4 { 80_000 } else { 200_000 };
        out.push(concat(
            &format!("s3_ep{}.mp4", i + 1),
            EPISODE_TYPE,
            "s3",
            vec![op3.piece(90_000), Piece::body(talk, 20_000, end)],
        ));
    }

    // S4: Tears of Steel 본편 60·120·240초 + 엔딩 60초 (인트로 비율 50·33·20%).
    let s4_bodies = [(250_000, 310_000), (320_000, 440_000), (450_000, 690_000)];
    for (i, &(s, e)) in s4_bodies.iter().enumerate() {
        out.push(concat(
            &format!("s4_ep{}.mp4", i + 1),
            EPISODE_TYPE,
            "s4",
            vec![Piece::body(tos, s, e), ed4.piece(60_000)],
        ));
    }

    // S5: 회차 100초 중 오프닝 50초. 1·2화는 본편 중간에 같은 20초 클립도 공유해 서로 Clip이다
    // (공유 70초 / 100초 = 70%). 오프닝이 공유 클립보다 길어 쌍의 대표 일치가 오프닝이 되는 경우로,
    // 오프닝을 가린 뒤 다시 맞추는 단계(stop-list)를 잰다. 오프닝을 가리면 공유 클립은 남은 50초의
    // 40%(수락 기준 38% 이상)다. 공유 클립은 Elephants Dream에서 다른 시리즈가 쓰지 않는 구간이고,
    // 1·2화 본편은 계열이 다른 대담에서 고른다. 공유 클립은 두 회차에서 위치가 달라(60초·75초) 오프닝과
    // 다른 대각선에 놓인다. 같은 위치면 오프닝과 한 일치로 이어져 다시 맞추는 단계를 거치지 않는다.
    let shared = Piece::body(ed, 40_000, 60_000);
    let (green, ihof_a) = (talks[6], talks[9]);
    for (file, talk, before) in [
        ("s5_ep1.mp4", green, 10_000),
        ("s5_ep2.mp4", ihof_a, 25_000),
    ] {
        out.push(concat(
            file,
            SHARED_CLIP_EPISODE_TYPE,
            "s5",
            vec![
                op5.piece(50_000),
                Piece::body(talk, 20_000, 20_000 + before),
                shared.clone(),
                Piece::body(talk, 60_000, 90_000 - before),
            ],
        ));
    }
    // 오프닝만 공유하는 회차 둘: 1·2화(본편이 이어지는 한 가족)와 합쳐 가족이 셋이 되어야 오프닝으로 본다.
    // 같은 스튜디오의 IHOF 대담끼리는 pHash로 구별되지 않아(한 가족으로 묶인다) 4화 본편은 다른 시리즈가
    // 쓰지 않는 Caminandes 구간에서 가져온다.
    out.push(concat(
        "s5_ep3.mp4",
        EPISODE_TYPE,
        "s5",
        vec![op5.piece(50_000), Piece::body(talks[7], 20_000, 70_000)],
    ));
    out.push(concat(
        "s5_ep4.mp4",
        EPISODE_TYPE,
        "s5",
        vec![
            op5.piece(50_000),
            Piece::body(cam, 40_000, 50_000),
            Piece::body(cam, 110_000, 146_000),
        ],
    ));

    // 양성 대조군.
    let s1_ep2 = out[1].clone();
    out.push(copy_of(&s1_ep2, "s1_ep2_reencode.mp4", "reencode", false));
    let s2_ep3 = out[6].clone();
    out.push(copy_of(&s2_ep3, "s2_ep3_crop10.mp4", "crop", true));
    // 오프닝과 본편 앞 40초를 담은 S1 4화 앞부분 클립: 4화와는 Clip, 다른 회차와는 None.
    out.push(concat(
        "s1_ep4_head100.mp4",
        "partial_clip",
        "s1",
        vec![op1.piece(60_000), Piece::body(bbb, 330_000, 370_000)],
    ));
    // S2 2화 본편 중간 60초 클립.
    out.push(concat(
        "s2_ep2_body60.mp4",
        "partial_clip",
        "s2",
        vec![Piece::body(ed, 150_000, 210_000)],
    ));
    // S4 3화의 엔딩 포함 뒷부분 90초 클립: 3화와는 Clip, 다른 회차와는 None.
    out.push(concat(
        "s4_ep3_tail90.mp4",
        "partial_clip",
        "s4",
        vec![Piece::body(tos, 660_000, 690_000), ed4.piece(60_000)],
    ));

    out
}

/// 시리즈 코퍼스 생성 실행.
///
/// # Errors
///
/// 원본이 부족하거나 FFmpeg 렌더링에 실패하면 에러를 반환한다.
#[allow(clippy::too_many_lines)]
pub fn run_series(sources_dir: &Path, out: &Path) -> Result<()> {
    let bins = FfmpegBinaries::resolve()?;
    std::fs::create_dir_all(out).map_err(Error::Io)?;
    let manifest = out.join("manifest.tsv");
    if manifest.exists() {
        std::fs::remove_file(&manifest).map_err(Error::Io)?;
    }
    let norm_dir = out.with_extension("norm");
    std::fs::create_dir_all(&norm_dir).map_err(Error::Io)?;

    let mut blender: Vec<PathBuf> = Vec::new();
    let mut talks: Vec<PathBuf> = Vec::new();
    for p in list_candidate_sources(sources_dir)? {
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if is_blender_movie(&stem) {
            blender.push(p);
        } else {
            talks.push(p);
        }
    }
    let find = |key: &str| -> Result<PathBuf> {
        blender
            .iter()
            .find(|p| p.to_string_lossy().to_ascii_lowercase().contains(key))
            .cloned()
            .ok_or_else(|| Error::Unsupported(format!("Blender 원본 없음: {key}")))
    };
    let raws = [
        find("bigbuckbunny")?,
        find("ed_1024")?,
        find("tears_of_steel")?,
        find("caminandes")?,
    ];
    if talks.len() < TALKS {
        return Err(Error::Unsupported(format!(
            "대담 원본이 {TALKS}개 이상 필요함 (현재 {}개)",
            talks.len()
        )));
    }
    // 두 대담 계열을 번갈아 고른다(같은 계열끼리의 배경 유사 오탐을 줄인다). 정렬된 목록에서 번갈아
    // 고르므로 앞 6개(S3)는 대담 원본이 6개일 때와 같다.
    let (mut a, mut b): (Vec<PathBuf>, Vec<PathBuf>) = talks.into_iter().partition(|p| {
        p.to_string_lossy()
            .to_ascii_lowercase()
            .contains("green_interview")
    });
    let mut picked = Vec::new();
    while picked.len() < TALKS && (!a.is_empty() || !b.is_empty()) {
        if !a.is_empty() {
            picked.push(a.remove(0));
        }
        if picked.len() < TALKS && !b.is_empty() {
            picked.push(b.remove(0));
        }
    }

    println!("원본 정규화 중 (중간 폴더: {})...", norm_dir.display());
    let mins = [570_000, 640_000, 690_000, 146_000];
    let mut sources: Vec<SourceItem> = Vec::new();
    for (raw, min) in raws.iter().zip(mins) {
        sources.push(normalize_raw(&bins, raw, &norm_dir, min)?);
    }
    for raw in &picked {
        sources.push(normalize_raw(&bins, raw, &norm_dir, 200_000)?);
    }
    let ids: Vec<&str> = sources.iter().map(|s| s.id.as_str()).collect();
    let plans = plan_series(ids[0], ids[1], ids[2], ids[3], &ids[4..]);
    let source_path = |id: &str| -> &Path {
        &sources
            .iter()
            .find(|s| s.id == id)
            .expect("계획의 원본은 정규화 목록에 있다")
            .path
    };

    println!("시리즈 코퍼스 렌더링 중...");
    for planned in &plans {
        let target = out.join(&planned.entry.file);
        match &planned.make {
            Make::Concat(pieces) if pieces.len() == 1 => {
                let p = &pieces[0];
                let recipe = Recipe::reencode(source_path(&p.source), Codec::H264)
                    .with_clip(p.start_ms, p.len_ms)
                    .with_preserve_aac();
                let mut plan = dupesift_synth::plan(&recipe, SEED, out)?;
                *plan
                    .args
                    .last_mut()
                    .expect("ffmpeg 인자에 출력 경로가 있다") = target.clone().into_os_string();
                render(
                    &bins,
                    &RenderPlan {
                        args: plan.args,
                        output: target,
                        sidecar_srt: plan.sidecar_srt,
                    },
                )?;
            }
            Make::Concat(pieces) => {
                let parts: Vec<ConcatPart> = pieces
                    .iter()
                    .map(|p| ConcatPart {
                        source: source_path(&p.source).to_path_buf(),
                        start_ms: p.start_ms,
                        duration_ms: p.len_ms,
                    })
                    .collect();
                let mut plan = plan_concat(&bins, &parts, &planned.entry.file, out)?;
                *plan
                    .args
                    .last_mut()
                    .expect("ffmpeg 인자에 출력 경로가 있다") = target.clone().into_os_string();
                render(
                    &bins,
                    &RenderPlan {
                        args: plan.args,
                        output: target,
                        sidecar_srt: plan.sidecar_srt,
                    },
                )?;
            }
            Make::Copy { of, crop } => {
                let mut recipe = Recipe::reencode(out.join(of), Codec::H264).with_preserve_aac();
                if *crop {
                    recipe = recipe.with_filter(Filter::Crop { percent: 10 });
                } else {
                    recipe = recipe.with_natural_gop();
                }
                let mut plan = dupesift_synth::plan(&recipe, SEED, out)?;
                *plan
                    .args
                    .last_mut()
                    .expect("ffmpeg 인자에 출력 경로가 있다") = target.clone().into_os_string();
                render(
                    &bins,
                    &RenderPlan {
                        args: plan.args,
                        output: target,
                        sidecar_srt: plan.sidecar_srt,
                    },
                )?;
            }
        }
        println!("  {}", planned.entry.file);
    }

    let text: String = plans
        .iter()
        .map(|p| format_entry(&p.entry) + "\n")
        .collect();
    std::fs::write(&manifest, text).map_err(Error::Io)?;
    println!(
        "시리즈 코퍼스 생성 완료: 파일 {}개, {}",
        plans.len(),
        manifest.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::{Relation, parse_manifest, relation};
    use std::collections::HashMap;

    fn plans() -> Vec<Planned> {
        plan_series(
            "bbb",
            "ed",
            "tos",
            "cam",
            &["t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9", "t10"],
        )
    }

    #[test]
    fn manifest_round_trips() {
        let plans = plans();
        let text: String = plans
            .iter()
            .map(|p| format_entry(&p.entry) + "\n")
            .collect();
        let parsed = parse_manifest(&text).expect("manifest 파싱");
        let entries: Vec<Entry> = plans.into_iter().map(|p| p.entry).collect();
        assert_eq!(parsed, entries);
    }

    #[test]
    fn episodes_of_one_series_are_not_duplicates() {
        let plans = plans();
        let eps: Vec<&Entry> = plans
            .iter()
            .map(|p| &p.entry)
            .filter(|e| e.item_type == EPISODE_TYPE)
            .collect();
        assert_eq!(eps.len(), 19);
        for (i, a) in eps.iter().enumerate() {
            for b in &eps[i + 1..] {
                assert_eq!(relation(a, b), Relation::None, "{} vs {}", a.file, b.file);
            }
        }
    }

    #[test]
    fn controls_keep_their_copy_relations() {
        let plans = plans();
        let by: HashMap<&str, &Entry> = plans
            .iter()
            .map(|p| (p.entry.file.as_str(), &p.entry))
            .collect();
        let rel = |a: &str, b: &str| relation(by[a], by[b]);
        assert_eq!(rel("s1_ep2.mp4", "s1_ep2_reencode.mp4"), Relation::Dup);
        assert_eq!(rel("s2_ep3.mp4", "s2_ep3_crop10.mp4"), Relation::Dup);
        assert_eq!(rel("s1_ep4.mp4", "s1_ep4_head100.mp4"), Relation::Clip);
        assert_eq!(rel("s2_ep2.mp4", "s2_ep2_body60.mp4"), Relation::Clip);
        assert_eq!(rel("s4_ep3.mp4", "s4_ep3_tail90.mp4"), Relation::Clip);
        // 사본도 다른 회차와는 인트로만 공유한다.
        assert_eq!(rel("s1_ep1.mp4", "s1_ep2_reencode.mp4"), Relation::None);
        assert_eq!(rel("s1_ep1.mp4", "s1_ep4_head100.mp4"), Relation::None);
        assert_eq!(rel("s4_ep1.mp4", "s4_ep3_tail90.mp4"), Relation::None);
        // 오프닝과 본편 클립을 함께 공유하는 회차는 Clip, 오프닝만 공유하는 회차와는 None.
        assert_eq!(rel("s5_ep1.mp4", "s5_ep2.mp4"), Relation::Clip);
        assert_eq!(rel("s5_ep1.mp4", "s5_ep3.mp4"), Relation::None);
        assert_eq!(rel("s5_ep2.mp4", "s5_ep3.mp4"), Relation::None);
        assert_eq!(rel("s5_ep3.mp4", "s5_ep4.mp4"), Relation::None);
    }

    #[test]
    fn intro_share_covers_twenty_to_sixty_percent() {
        let plans = plans();
        let mut ratios: Vec<u64> = plans
            .iter()
            .filter(|p| p.entry.item_type == EPISODE_TYPE)
            .map(|p| {
                let total: u64 = p.entry.segments.iter().map(|s| s.end_ms - s.start_ms).sum();
                let intro: u64 = p
                    .entry
                    .segments
                    .iter()
                    .filter(|s| s.source.starts_with(INTRO_SOURCE_PREFIX))
                    .map(|s| s.end_ms - s.start_ms)
                    .sum();
                intro * 100 / total
            })
            .collect();
        ratios.sort_unstable();
        assert!(
            ratios[0] <= 20 && *ratios.last().unwrap() >= 60,
            "{ratios:?}"
        );
    }
}
