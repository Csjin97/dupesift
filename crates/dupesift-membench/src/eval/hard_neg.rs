//! 동일 배경·고정 구도 오탐(Same-background False Positive) 방지 합성 코퍼스.
//!
//! 같은 배경 오탐 작업(2026-11-16 계획 1단계, 결과는 docs/rejected-attempts.md)에 따른
//! 오탐 평가 코퍼스 계획·생성 및 정답(manifest) 관계 검증.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use dupesift_core::types::Codec;
use dupesift_core::{Error, Result};
use dupesift_parser::fallback::probe_fallback;
use dupesift_synth::{
    ConcatPart, FfmpegBinaries, Filter, Recipe, RenderPlan, render, render_source,
};

use crate::corpus_audio::{plan_concat, render_recipe};
use crate::eval::{Entry, Segment, format_entry};

pub const WIDTH: u32 = 640;
pub const HEIGHT: u32 = 360;
pub const SEED: u64 = 0x0E7A_1C0B;

pub const BASE_TALK_A_START_MS: u64 = 10_000;
pub const BASE_TALK_A_LEN_MS: u64 = 90_000;
pub const BASE_TALK_B_START_MS: u64 = 130_000;
pub const BASE_TALK_B_LEN_MS: u64 = 90_000;

pub const CLIP30_NEG1_START_MS: u64 = 15_000;
pub const CLIP30_NEG1_LEN_MS: u64 = 30_000;
pub const CLIP30_NEG2_START_MS: u64 = 55_000;
pub const CLIP30_NEG2_LEN_MS: u64 = 30_000;

pub const FILLER_BODY_MS: u64 = 20_000;
pub const FILLER_PAD_MS: u64 = 60_000;

pub const CLIP45_POS_START_MS: u64 = 25_000;
pub const CLIP45_POS_LEN_MS: u64 = 45_000;
pub const CLIP60_POS_A_START_MS: u64 = 20_000;
pub const CLIP60_POS_A_LEN_MS: u64 = 60_000;
pub const CLIP60_POS_B_START_MS: u64 = 140_000;
pub const CLIP60_POS_B_LEN_MS: u64 = 60_000;

const SOURCE_EXTS: [&str; 6] = ["mp4", "m4v", "mov", "avi", "mkv", "webm"];

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// 계획에 명시된 하드 네거티브 코퍼스 정답(manifest) 항목들을 생성한다.
///
/// - `talk_ids`: 고정 구도 대담 영상 10편의 ID.
/// - `blender_ids`: 채움/페이드/로고/슬라이드 합성용 Blender 영상 4편의 ID.
///
/// # Panics
///
/// `talk_ids.len() < 10` 이거나 `blender_ids.len() < 4` 이면 패닉한다.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn plan_hard_neg_entries(talk_ids: &[&str], blender_ids: &[&str]) -> Vec<Entry> {
    assert!(talk_ids.len() >= 10, "대담 원본은 10개 이상이어야 함");
    assert!(blender_ids.len() >= 4, "Blender 원본은 4개 이상이어야 함");

    let mut entries = Vec::new();

    // 1. 음성 쌍: 같은 세션 겹치지 않는 구간 A↔B 10쌍 (20개 파일)
    for id in &talk_ids[..10] {
        entries.push(Entry::new(
            format!("talk_{id}_partA.mp4"),
            "same_background",
            *id,
            false,
            vec![Segment {
                source: (*id).to_owned(),
                start_ms: BASE_TALK_A_START_MS,
                end_ms: BASE_TALK_A_START_MS + BASE_TALK_A_LEN_MS,
            }],
        ));
        entries.push(Entry::new(
            format!("talk_{id}_partB.mp4"),
            "same_background",
            *id,
            false,
            vec![Segment {
                source: (*id).to_owned(),
                start_ms: BASE_TALK_B_START_MS,
                end_ms: BASE_TALK_B_START_MS + BASE_TALK_B_LEN_MS,
            }],
        ));
    }

    // 2. 음성 쌍: partial 수준(A의 30초 클립 ↔ B·다른 회차) 20개 파일
    for id in &talk_ids[..10] {
        entries.push(Entry::new(
            format!("talk_{id}_clip30_neg1.mp4"),
            "same_background",
            *id,
            false,
            vec![Segment {
                source: (*id).to_owned(),
                start_ms: CLIP30_NEG1_START_MS,
                end_ms: CLIP30_NEG1_START_MS + CLIP30_NEG1_LEN_MS,
            }],
        ));
        entries.push(Entry::new(
            format!("talk_{id}_clip30_neg2.mp4"),
            "same_background",
            *id,
            false,
            vec![Segment {
                source: (*id).to_owned(),
                start_ms: CLIP30_NEG2_START_MS,
                end_ms: CLIP30_NEG2_START_MS + CLIP30_NEG2_LEN_MS,
            }],
        ));
    }

    // 3. 음성 쌍: 검은 화면(5)·페이드(5)·공통 로고(4)·정적 슬라이드(4) 파일 18개 (서로 모두 None)
    // Blender 영화 4편에서 서로 겹치지 않는 20초 본편 구간을 할당한다.
    let filler_offsets = [20_000, 50_000, 80_000, 110_000, 140_000];

    // 검은 화면 5개 (blender_ids[0])
    for (i, &offset) in filler_offsets.iter().enumerate() {
        entries.push(Entry::new(
            format!("filler_black_{i}.mp4"),
            "black_screen",
            blender_ids[0],
            false,
            vec![Segment {
                source: blender_ids[0].to_owned(),
                start_ms: offset,
                end_ms: offset + FILLER_BODY_MS,
            }],
        ));
    }

    // 페이드 5개 (blender_ids[1])
    for (i, &offset) in filler_offsets.iter().enumerate() {
        entries.push(Entry::new(
            format!("filler_fade_{i}.mp4"),
            "black_screen",
            blender_ids[1],
            false,
            vec![Segment {
                source: blender_ids[1].to_owned(),
                start_ms: offset,
                end_ms: offset + FILLER_BODY_MS,
            }],
        ));
    }

    // 공통 로고 4개 (blender_ids[2])
    for (i, &offset) in filler_offsets.iter().take(4).enumerate() {
        entries.push(Entry::new(
            format!("filler_logo_{i}.mp4"),
            "bars",
            blender_ids[2],
            false,
            vec![Segment {
                source: blender_ids[2].to_owned(),
                start_ms: offset,
                end_ms: offset + FILLER_BODY_MS,
            }],
        ));
    }

    // 정적 슬라이드 4개 (blender_ids[3])
    for (i, &offset) in filler_offsets.iter().take(4).enumerate() {
        entries.push(Entry::new(
            format!("filler_slide_{i}.mp4"),
            "bars",
            blender_ids[3],
            false,
            vec![Segment {
                source: blender_ids[3].to_owned(),
                start_ms: offset,
                end_ms: offset + FILLER_BODY_MS,
            }],
        ));
    }

    // 4. 양성 대조군: Dup 15 (재인코딩 5, 크롭 5, 색보정 5)
    // 재인코딩 5 (talk_ids[0..5] partA)
    for id in &talk_ids[..5] {
        entries.push(Entry::new(
            format!("talk_{id}_partA_dup_reencode.mp4"),
            "reencode",
            *id,
            false,
            vec![Segment {
                source: (*id).to_owned(),
                start_ms: BASE_TALK_A_START_MS,
                end_ms: BASE_TALK_A_START_MS + BASE_TALK_A_LEN_MS,
            }],
        ));
    }
    // 크롭 5 (talk_ids[5..10] partA)
    for id in &talk_ids[5..10] {
        entries.push(Entry::new(
            format!("talk_{id}_partA_dup_crop.mp4"),
            "crop",
            *id,
            false,
            vec![Segment {
                source: (*id).to_owned(),
                start_ms: BASE_TALK_A_START_MS,
                end_ms: BASE_TALK_A_START_MS + BASE_TALK_A_LEN_MS,
            }],
        ));
    }
    // 색보정 5 (talk_ids[0..5] partB)
    for id in &talk_ids[..5] {
        entries.push(Entry::new(
            format!("talk_{id}_partB_dup_color.mp4"),
            "reencode",
            *id,
            false,
            vec![Segment {
                source: (*id).to_owned(),
                start_ms: BASE_TALK_B_START_MS,
                end_ms: BASE_TALK_B_START_MS + BASE_TALK_B_LEN_MS,
            }],
        ));
    }

    // 5. 양성 대조군: Clip 15 (45초 8개, 60초 7개)
    // 45초 8개 (talk_ids[0..8] partA 기반)
    for id in &talk_ids[..8] {
        entries.push(Entry::new(
            format!("talk_{id}_partA_clip45.mp4"),
            "partial_clip",
            *id,
            false,
            vec![Segment {
                source: (*id).to_owned(),
                start_ms: CLIP45_POS_START_MS,
                end_ms: CLIP45_POS_START_MS + CLIP45_POS_LEN_MS,
            }],
        ));
    }
    // 60초 2개 (talk_ids[8..10] partA 기반)
    for id in &talk_ids[8..10] {
        entries.push(Entry::new(
            format!("talk_{id}_partA_clip60.mp4"),
            "partial_clip",
            *id,
            false,
            vec![Segment {
                source: (*id).to_owned(),
                start_ms: CLIP60_POS_A_START_MS,
                end_ms: CLIP60_POS_A_START_MS + CLIP60_POS_A_LEN_MS,
            }],
        ));
    }
    // 60초 5개 (talk_ids[0..5] partB 기반)
    for id in &talk_ids[..5] {
        entries.push(Entry::new(
            format!("talk_{id}_partB_clip60.mp4"),
            "partial_clip",
            *id,
            false,
            vec![Segment {
                source: (*id).to_owned(),
                start_ms: CLIP60_POS_B_START_MS,
                end_ms: CLIP60_POS_B_START_MS + CLIP60_POS_B_LEN_MS,
            }],
        ));
    }

    entries
}

pub(crate) struct SourceItem {
    pub(crate) id: String,
    pub(crate) path: PathBuf,
    #[allow(dead_code)]
    pub(crate) dur: u64,
}

impl SourceItem {
    pub(crate) fn part(&self, start_ms: u64, duration_ms: u64) -> ConcatPart {
        ConcatPart {
            source: self.path.clone(),
            start_ms,
            duration_ms,
        }
    }
}

pub(crate) fn list_candidate_sources(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(Error::Io)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| SOURCE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        })
        .collect();
    paths.sort();
    Ok(paths)
}

pub(crate) fn is_blender_movie(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    lower.contains("bigbuckbunny")
        || lower.contains("ed_1024")
        || lower.contains("tears_of_steel")
        || lower.contains("caminandes")
}

pub(crate) fn normalize_raw(
    bins: &FfmpegBinaries,
    raw: &Path,
    out_dir: &Path,
    min_dur_ms: u64,
) -> Result<SourceItem> {
    let recipe = Recipe::reencode(raw, Codec::H264)
        .with_filter(Filter::Resize {
            width: WIDTH,
            height: HEIGHT,
        })
        .with_filter(Filter::Fps { fps_x1000: 24_000 });
    let path = render_recipe(bins, &recipe, SEED, out_dir)?;
    let dur = probe_fallback(bins, &path)?
        .duration
        .map_or(0, dupesift_core::VideoDuration::as_millis);
    if dur < min_dur_ms {
        return Err(Error::Unsupported(format!(
            "하드 네거티브 원본은 {min_dur_ms}ms 이상이어야 함 ({dur}ms): {}",
            raw.display()
        )));
    }
    let id = raw
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    println!("정규화 완료: {} ({dur}ms)", file_name(&path));
    Ok(SourceItem { id, path, dur })
}

/// 하드 네거티브 코퍼스 생성 실행.
///
/// # Errors
///
/// 원본이 부족하거나 FFmpeg 렌더링에 실패하면 에러를 반환한다.
#[allow(clippy::too_many_lines, clippy::similar_names)]
pub fn run_hard_neg(sources_dir: &Path, out: &Path) -> Result<()> {
    let bins = FfmpegBinaries::resolve()?;
    std::fs::create_dir_all(out).map_err(Error::Io)?;
    let manifest = out.join("manifest.tsv");
    if manifest.exists() {
        std::fs::remove_file(&manifest).map_err(Error::Io)?;
    }

    let norm_dir = out.with_extension("norm");
    let filler_dir = out.with_extension("fillers");
    std::fs::create_dir_all(&norm_dir).map_err(Error::Io)?;
    std::fs::create_dir_all(&filler_dir).map_err(Error::Io)?;

    let all_paths = list_candidate_sources(sources_dir)?;
    let mut talk_raws = Vec::new();
    let mut blender_raws = Vec::new();

    for p in all_paths {
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if is_blender_movie(&stem) {
            blender_raws.push(p);
        } else {
            talk_raws.push(p);
        }
    }

    if talk_raws.len() < 10 {
        return Err(Error::Unsupported(format!(
            "고정 구도 대담 원본 영상이 10개 이상 필요함 (현재 {}개)",
            talk_raws.len()
        )));
    }
    if blender_raws.len() < 4 {
        return Err(Error::Unsupported(format!(
            "Blender 합성 원본 영상이 4개 이상 필요함 (현재 {}개)",
            blender_raws.len()
        )));
    }

    println!(
        "하드 네거티브 원본 정규화 중 (중간 폴더: {})...",
        norm_dir.display()
    );
    let mut talk_sources = Vec::new();
    for raw in &talk_raws[..10] {
        talk_sources.push(normalize_raw(&bins, raw, &norm_dir, 220_000)?);
    }

    let mut blender_sources = Vec::new();
    for raw in &blender_raws[..4] {
        blender_sources.push(normalize_raw(&bins, raw, &norm_dir, 125_000)?);
    }

    // 채움 원본 비디오 렌더링
    let black = render_source(
        &bins,
        &filler_dir,
        "filler_black",
        "color",
        FILLER_PAD_MS + 1_000,
        WIDTH,
        HEIGHT,
        24,
        30,
    )?;
    let bars = render_source(
        &bins,
        &filler_dir,
        "filler_bars",
        "smptebars",
        FILLER_PAD_MS + 1_000,
        WIDTH,
        HEIGHT,
        24,
        30,
    )?;

    println!("코퍼스 변형 비디오 렌더링 중...");

    // `-map 0:a:0?` is optional, so a lost audio stream would not fail the render itself; check it
    // like `corpus_audio::render_recipe` does for normalisation.
    let render_keeping_audio = |source: &Path, render_plan: &RenderPlan| -> Result<PathBuf> {
        let expected = crate::corpus_audio::has_audio(&bins, source)?;
        let path = render(&bins, render_plan)?;
        if expected && !crate::corpus_audio::has_audio(&bins, &path)? {
            return Err(dupesift_core::Error::Decode(format!(
                "hard-neg render lost its audio stream: {}",
                path.display()
            )));
        }
        Ok(path)
    };

    let render_clip_to =
        |s: &SourceItem, start: u64, len: u64, target_name: &str| -> Result<PathBuf> {
            let target_path = out.join(target_name);
            let recipe = Recipe::reencode(&s.path, Codec::H264)
                .with_clip(start, len)
                .with_preserve_aac();
            let mut plan = dupesift_synth::plan(&recipe, SEED, out)?;
            *plan.args.last_mut().unwrap() = target_path.clone().into_os_string();
            let render_plan = RenderPlan {
                args: plan.args,
                output: target_path,
                sidecar_srt: plan.sidecar_srt,
            };
            render_keeping_audio(&s.path, &render_plan)
        };

    let render_mod_to = |src_path: &Path,
                         filter: Option<Filter>,
                         natural_gop: bool,
                         target_name: &str|
     -> Result<PathBuf> {
        let target_path = out.join(target_name);
        let mut recipe = Recipe::reencode(src_path, Codec::H264).with_preserve_aac();
        if let Some(f) = filter {
            recipe = recipe.with_filter(f);
        }
        if natural_gop {
            recipe = recipe.with_natural_gop();
        }
        let mut plan = dupesift_synth::plan(&recipe, SEED, out)?;
        *plan.args.last_mut().unwrap() = target_path.clone().into_os_string();
        let render_plan = RenderPlan {
            args: plan.args,
            output: target_path,
            sidecar_srt: plan.sidecar_srt,
        };
        render_keeping_audio(src_path, &render_plan)
    };

    let render_concat_to = |parts: &[ConcatPart], target_name: &str| -> Result<PathBuf> {
        let target_path = out.join(target_name);
        let mut plan = plan_concat(&bins, parts, target_name, out)?;
        *plan.args.last_mut().unwrap() = target_path.clone().into_os_string();
        let render_plan = RenderPlan {
            args: plan.args,
            output: target_path,
            sidecar_srt: plan.sidecar_srt,
        };
        render(&bins, &render_plan)
    };

    // 1. Base talk Part A & Part B
    let mut part_a_paths = HashMap::new();
    let mut part_b_paths = HashMap::new();
    for s in &talk_sources {
        let name_a = format!("talk_{}_partA.mp4", s.id);
        let path_a = render_clip_to(s, BASE_TALK_A_START_MS, BASE_TALK_A_LEN_MS, &name_a)?;
        part_a_paths.insert(s.id.clone(), path_a);

        let name_b = format!("talk_{}_partB.mp4", s.id);
        let path_b = render_clip_to(s, BASE_TALK_B_START_MS, BASE_TALK_B_LEN_MS, &name_b)?;
        part_b_paths.insert(s.id.clone(), path_b);
    }

    // 2. Partial negative clips (30s)
    for s in &talk_sources {
        render_clip_to(
            s,
            CLIP30_NEG1_START_MS,
            CLIP30_NEG1_LEN_MS,
            &format!("talk_{}_clip30_neg1.mp4", s.id),
        )?;
        render_clip_to(
            s,
            CLIP30_NEG2_START_MS,
            CLIP30_NEG2_LEN_MS,
            &format!("talk_{}_clip30_neg2.mp4", s.id),
        )?;
    }

    // 3. Fillers (18 files)
    let filler_offsets = [20_000, 50_000, 80_000, 110_000, 140_000];

    // Black 5 (blender_sources[0])
    for (i, &offset) in filler_offsets.iter().enumerate() {
        let parts = [
            ConcatPart {
                source: black.clone(),
                start_ms: 0,
                duration_ms: FILLER_PAD_MS,
            },
            blender_sources[0].part(offset, FILLER_BODY_MS),
        ];
        render_concat_to(&parts, &format!("filler_black_{i}.mp4"))?;
    }

    // Fade 5 (blender_sources[1])
    for (i, &offset) in filler_offsets.iter().enumerate() {
        let parts = [
            ConcatPart {
                source: black.clone(),
                start_ms: 0,
                duration_ms: 20_000,
            },
            blender_sources[1].part(offset, FILLER_BODY_MS),
            ConcatPart {
                source: black.clone(),
                start_ms: 0,
                duration_ms: 20_000,
            },
        ];
        render_concat_to(&parts, &format!("filler_fade_{i}.mp4"))?;
    }

    // Logo 4 (blender_sources[2])
    for (i, &offset) in filler_offsets.iter().take(4).enumerate() {
        let parts = [
            ConcatPart {
                source: bars.clone(),
                start_ms: 0,
                duration_ms: 10_000,
            },
            blender_sources[2].part(offset, FILLER_BODY_MS),
        ];
        render_concat_to(&parts, &format!("filler_logo_{i}.mp4"))?;
    }

    // Slide 4 (blender_sources[3])
    for (i, &offset) in filler_offsets.iter().take(4).enumerate() {
        let parts = [
            ConcatPart {
                source: bars.clone(),
                start_ms: 0,
                duration_ms: FILLER_PAD_MS,
            },
            blender_sources[3].part(offset, FILLER_BODY_MS),
        ];
        render_concat_to(&parts, &format!("filler_slide_{i}.mp4"))?;
    }

    // 4. Dup 15 (5 reencode, 5 crop, 5 color)
    for s in &talk_sources[..5] {
        let src_a = &part_a_paths[&s.id];
        render_mod_to(
            src_a,
            None,
            true,
            &format!("talk_{}_partA_dup_reencode.mp4", s.id),
        )?;
    }
    for s in &talk_sources[5..10] {
        let src_a = &part_a_paths[&s.id];
        render_mod_to(
            src_a,
            Some(Filter::Crop { percent: 10 }),
            false,
            &format!("talk_{}_partA_dup_crop.mp4", s.id),
        )?;
    }
    for s in &talk_sources[..5] {
        let src_b = &part_b_paths[&s.id];
        render_mod_to(
            src_b,
            Some(Filter::ColorGrade),
            false,
            &format!("talk_{}_partB_dup_color.mp4", s.id),
        )?;
    }

    // 5. Clip 15 (8 clip45, 2 clip60 A, 5 clip60 B)
    for s in &talk_sources[..8] {
        render_clip_to(
            s,
            CLIP45_POS_START_MS,
            CLIP45_POS_LEN_MS,
            &format!("talk_{}_partA_clip45.mp4", s.id),
        )?;
    }
    for s in &talk_sources[8..10] {
        render_clip_to(
            s,
            CLIP60_POS_A_START_MS,
            CLIP60_POS_A_LEN_MS,
            &format!("talk_{}_partA_clip60.mp4", s.id),
        )?;
    }
    for s in &talk_sources[..5] {
        render_clip_to(
            s,
            CLIP60_POS_B_START_MS,
            CLIP60_POS_B_LEN_MS,
            &format!("talk_{}_partB_clip60.mp4", s.id),
        )?;
    }

    // Generate manifest
    let talk_ids: Vec<&str> = talk_sources.iter().map(|s| s.id.as_str()).collect();
    let blender_ids: Vec<&str> = blender_sources.iter().map(|s| s.id.as_str()).collect();
    let entries = plan_hard_neg_entries(&talk_ids, &blender_ids);

    let text: String = entries.iter().map(|e| format_entry(e) + "\n").collect();
    std::fs::write(&manifest, text).map_err(Error::Io)?;

    println!(
        "하드 네거티브 코퍼스 생성 완료: 파일 {}개, {}",
        entries.len(),
        manifest.display()
    );

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::{Relation, parse_manifest, relation};

    #[test]
    fn hard_neg_normalization_retains_source_audio() {
        // The render needs libx264/aac, which only the generation FFmpeg has (docs/commands.md:
        // `DUPESIFT_GEN_FFMPEG_DIR`, default `data/eval/ffmpeg`); the pinned product bundle cannot
        // encode, so `DUPESIFT_REQUIRE_FFMPEG` does not apply here.
        let dir = std::env::var_os("DUPESIFT_GEN_FFMPEG_DIR").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/eval/ffmpeg"),
            std::path::PathBuf::from,
        );
        let bins = FfmpegBinaries::from_dir(&dir);
        if !bins.ffmpeg().is_file() {
            eprintln!(
                "SKIP hard_neg_normalization_retains_source_audio: generation FFmpeg not found; set DUPESIFT_GEN_FFMPEG_DIR"
            );
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("talk.mkv");
        let status = std::process::Command::new(bins.ffmpeg())
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=s=96x64:d=1",
                "-f",
                "lavfi",
                "-i",
                "sine=duration=1",
                "-c:v",
                "mpeg4",
                "-c:a",
                "pcm_s16le",
            ])
            .arg(&input)
            .status()
            .unwrap();
        assert!(status.success());
        let normalized = normalize_raw(&bins, &input, temp.path(), 500).unwrap();
        assert!(crate::corpus_audio::has_audio(&bins, &normalized.path).unwrap());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn plan_hard_neg_satisfies_all_target_relations_and_counts() {
        let talk_ids = [
            "green_0", "green_1", "green_2", "green_3", "ihof_0", "ihof_1", "ihof_2", "ihof_3",
            "ihof_4", "ihof_5",
        ];
        let blender_ids = ["bbb", "ed", "tos", "caminandes"];

        let entries = plan_hard_neg_entries(&talk_ids, &blender_ids);
        assert_eq!(entries.len(), 88, "총 코퍼스 파일 개수는 88개여야 함");

        // manifest round-trip 검증
        let manifest_text: String = entries.iter().map(|e| format_entry(e) + "\n").collect();
        let parsed = parse_manifest(&manifest_text).expect("manifest.tsv 파싱 성공해야 함");
        assert_eq!(parsed.len(), entries.len());

        let by_name: HashMap<&str, &Entry> = entries.iter().map(|e| (e.file.as_str(), e)).collect();

        // (1) 음성 쌍: 같은 세션 겹치지 않는 구간 A↔B 10쌍은 모두 Relation::None
        let mut session_none_pairs = 0;
        for id in &talk_ids {
            let file_a = format!("talk_{id}_partA.mp4");
            let file_b = format!("talk_{id}_partB.mp4");
            let ea = by_name[file_a.as_str()];
            let eb = by_name[file_b.as_str()];
            assert_eq!(
                relation(ea, eb),
                Relation::None,
                "같은 세션 비겹침 구간은 None이어야 함: {file_a} vs {file_b}"
            );
            session_none_pairs += 1;
        }
        assert_eq!(session_none_pairs, 10);

        // (2) 음성 쌍: 같은 채널 다른 회차 6쌍 (The Green Interview 4회차) 모두 Relation::None
        let mut channel_none_pairs = 0;
        for i in 0..4 {
            for j in (i + 1)..4 {
                let file_i = format!("talk_{}_partA.mp4", talk_ids[i]);
                let file_j = format!("talk_{}_partA.mp4", talk_ids[j]);
                let ei = by_name[file_i.as_str()];
                let ej = by_name[file_j.as_str()];
                assert_eq!(
                    relation(ei, ej),
                    Relation::None,
                    "같은 채널 다른 회차는 None이어야 함: {file_i} vs {file_j}"
                );
                channel_none_pairs += 1;
            }
        }
        assert_eq!(channel_none_pairs, 6);

        // (3) 음성 쌍: partial 수준(A의 30초 클립 ↔ B·다른 회차) 20쌍은 모두 Relation::None
        let mut partial_none_pairs = 0;
        for id in &talk_ids {
            let c1 = format!("talk_{id}_clip30_neg1.mp4");
            let c2 = format!("talk_{id}_clip30_neg2.mp4");
            let fb = format!("talk_{id}_partB.mp4");
            let ec1 = by_name[c1.as_str()];
            let ec2 = by_name[c2.as_str()];
            let eb = by_name[fb.as_str()];
            assert_eq!(relation(ec1, eb), Relation::None);
            assert_eq!(relation(ec2, eb), Relation::None);
            partial_none_pairs += 2;
        }
        assert_eq!(partial_none_pairs, 20);

        // (4) 음성 쌍: 검은 화면(5)·페이드(5)·공통 로고(4)·정적 슬라이드(4) 파일 18개 (서로 모두 None)
        let mut filler_files = Vec::new();
        for i in 0..5 {
            filler_files.push(format!("filler_black_{i}.mp4"));
            filler_files.push(format!("filler_fade_{i}.mp4"));
        }
        for i in 0..4 {
            filler_files.push(format!("filler_logo_{i}.mp4"));
            filler_files.push(format!("filler_slide_{i}.mp4"));
        }
        assert_eq!(filler_files.len(), 18);

        for (i, fa) in filler_files.iter().enumerate() {
            for fb in &filler_files[i + 1..] {
                let ea = by_name[fa.as_str()];
                let eb = by_name[fb.as_str()];
                assert_eq!(
                    relation(ea, eb),
                    Relation::None,
                    "채움 파일 간 관계는 모두 None이어야 함: {fa} vs {fb}"
                );
            }
        }

        // (5) 양성 대조군: Dup 15쌍 (재인코딩 5, 크롭 5, 색보정 5)
        let mut dup_pairs = 0;
        for id in &talk_ids[..5] {
            let base = format!("talk_{id}_partA.mp4");
            let dup = format!("talk_{id}_partA_dup_reencode.mp4");
            assert_eq!(
                relation(by_name[base.as_str()], by_name[dup.as_str()]),
                Relation::Dup
            );
            dup_pairs += 1;
        }
        for id in &talk_ids[5..10] {
            let base = format!("talk_{id}_partA.mp4");
            let dup = format!("talk_{id}_partA_dup_crop.mp4");
            assert_eq!(
                relation(by_name[base.as_str()], by_name[dup.as_str()]),
                Relation::Dup
            );
            dup_pairs += 1;
        }
        for id in &talk_ids[..5] {
            let base = format!("talk_{id}_partB.mp4");
            let dup = format!("talk_{id}_partB_dup_color.mp4");
            assert_eq!(
                relation(by_name[base.as_str()], by_name[dup.as_str()]),
                Relation::Dup
            );
            dup_pairs += 1;
        }
        assert_eq!(dup_pairs, 15);

        // (6) 양성 대조군: Clip 15쌍 (45초 8개, 60초 7개)
        let mut clip_pairs = 0;
        for id in &talk_ids[..8] {
            let base = format!("talk_{id}_partA.mp4");
            let clip = format!("talk_{id}_partA_clip45.mp4");
            assert_eq!(
                relation(by_name[base.as_str()], by_name[clip.as_str()]),
                Relation::Clip
            );
            clip_pairs += 1;
        }
        for id in &talk_ids[8..10] {
            let base = format!("talk_{id}_partA.mp4");
            let clip = format!("talk_{id}_partA_clip60.mp4");
            assert_eq!(
                relation(by_name[base.as_str()], by_name[clip.as_str()]),
                Relation::Clip
            );
            clip_pairs += 1;
        }
        for id in &talk_ids[..5] {
            let base = format!("talk_{id}_partB.mp4");
            let clip = format!("talk_{id}_partB_clip60.mp4");
            assert_eq!(
                relation(by_name[base.as_str()], by_name[clip.as_str()]),
                Relation::Clip
            );
            clip_pairs += 1;
        }
        assert_eq!(clip_pairs, 15);
    }
}
