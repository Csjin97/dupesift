//! 정확도 평가용 합성 코퍼스 생성기.
//! 사용법: `DUPESIFT_FFMPEG_DIR=<libx264 포함 ffmpeg 폴더> eval_corpus <sources_dir> <out_dir>`
//! 편집 변형만 별도 생성: `eval_corpus --hard-edits <sources_dir> <new_out_dir>`
//! 하드 네거티브(동일 배경 오탐 방지): `eval_corpus --hard-neg <sources_dir> <out_dir>`
//! 시리즈 인트로·아웃트로 공유(음성): `eval_corpus --series <sources_dir> <out_dir>`
//! 흩어진 공통 장면 회차(음성)만 따로: `eval_corpus --scattered <sources_dir> <normal_corpus_dir> <out_dir>`

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use dupesift_core::types::Codec;
use dupesift_core::{Error, Result};
use dupesift_membench::corpus_audio::{normalization_recipe, plan_concat, render_recipe};
use dupesift_membench::eval::{Entry, Segment, format_entry};
use dupesift_parser::fallback::probe_fallback;
use dupesift_synth::{
    ConcatPart, FfmpegBinaries, Filter, Recipe, RenderPlan, plan_clip_corpus,
    plan_regression_corpus, render, render_source,
};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const SEED: u64 = 0x0E7A_1C0B;
const SOURCE_EXTS: [&str; 6] = ["mp4", "m4v", "mov", "avi", "mkv", "webm"];
/// 공통 인트로 길이. 짧으면 keyframe 몇 개뿐이라 부분 클립 판정까지 가지 못해 오탐 검사가 무력해진다.
const INTRO_MS: u64 = 30_000;
/// 인트로 뒤 본편 길이. 겹침(인트로)이 짧은 쪽 길이의 50% 미만이라 정답은 "중복 아님"이다.
const INTRO_BODY_MS: u64 = 90_000;
/// 내용 없는 채움 화면(검은 화면·컬러 바) 길이. 본편보다 길어 평균 화면을 채움이 지배한다.
const FILLER_MS: u64 = 60_000;
/// 채움 화면 뒤에 붙이는 본편 길이. 영화마다 다르므로 서로는 중복이 아니다.
const FILLER_BODY_MS: u64 = 20_000;

struct Source {
    id: String,
    path: PathBuf,
    dur: u64,
}

impl Source {
    fn seg(&self, start_ms: u64, len_ms: u64) -> Segment {
        Segment {
            source: self.id.clone(),
            start_ms,
            end_ms: (start_ms + len_ms).min(self.dur),
        }
    }

    fn whole(&self) -> Vec<Segment> {
        vec![self.seg(0, self.dur)]
    }

    fn part(&self, start_ms: u64, duration_ms: u64) -> ConcatPart {
        ConcatPart {
            source: self.path.clone(),
            start_ms,
            duration_ms,
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

struct Corpus<'a> {
    bins: &'a FfmpegBinaries,
    out: &'a Path,
    entries: Vec<Entry>,
}

impl Corpus<'_> {
    fn push_plan_typed(
        &mut self,
        plan: &RenderPlan,
        item_type: &str,
        source_id: &str,
        hard: bool,
        segments: Vec<Segment>,
    ) -> Result<()> {
        let path = render(self.bins, plan)?;
        println!("생성: {}", file_name(&path));
        self.entries.push(Entry::new(
            file_name(&path),
            item_type,
            source_id,
            hard,
            segments,
        ));
        Ok(())
    }

    fn push_plan(&mut self, plan: &RenderPlan, hard: bool, segments: Vec<Segment>) -> Result<()> {
        let src = segments
            .first()
            .map_or_else(|| "-".into(), |s| s.source.clone());
        self.push_plan_typed(plan, "-", &src, hard, segments)
    }

    fn push_recipe_typed(
        &mut self,
        recipe: &Recipe,
        item_type: &str,
        source_id: &str,
        hard: bool,
        segments: Vec<Segment>,
    ) -> Result<()> {
        let path = render_recipe(self.bins, recipe, SEED, self.out)?;
        println!("생성: {}", file_name(&path));
        self.entries.push(Entry::new(
            file_name(&path),
            item_type,
            source_id,
            hard,
            segments,
        ));
        Ok(())
    }

    fn push_recipe(&mut self, recipe: &Recipe, hard: bool, segments: Vec<Segment>) -> Result<()> {
        let src = segments
            .first()
            .map_or_else(|| "-".into(), |s| s.source.clone());
        self.push_recipe_typed(recipe, "-", &src, hard, segments)
    }

    fn normalize(&mut self, raw: &Path) -> Result<Source> {
        self.normalize_source(raw, true)
    }

    fn normalize_source(&mut self, raw: &Path, record_entry: bool) -> Result<Source> {
        let recipe = normalization_recipe(raw, WIDTH, HEIGHT);
        let target_dir = if record_entry {
            self.out.to_path_buf()
        } else {
            self.out.with_extension("fillers")
        };
        std::fs::create_dir_all(&target_dir).map_err(Error::Io)?;
        let path = render_recipe(self.bins, &recipe, SEED, &target_dir)?;
        let dur = probe_fallback(self.bins, &path)?
            .duration
            .map_or(0, dupesift_core::VideoDuration::as_millis);
        if dur < 60_000 {
            return Err(Error::Unsupported(format!(
                "원본이 60초보다 짧음: {}",
                path.display()
            )));
        }
        let id = raw
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        println!("정규화: {} ({dur}ms)", file_name(&path));
        let source = Source { id, path, dur };
        if record_entry {
            self.entries.push(Entry::new(
                file_name(&source.path),
                "source",
                &source.id,
                false,
                source.whole(),
            ));
        }
        Ok(source)
    }

    #[allow(dead_code)]
    fn variants(&mut self, s: &Source) -> Result<()> {
        let third = s.dur / 3;
        for v in plan_regression_corpus(&s.path, s.dur, WIDTH, HEIGHT, SEED, self.out)? {
            let segments = if v.label == "short_clip" {
                vec![s.seg(third, third)]
            } else {
                s.whole()
            };
            self.push_plan(&v.plan, false, segments)?;
        }
        for v in plan_clip_corpus(&s.path, s.dur, WIDTH, HEIGHT, SEED, self.out)? {
            self.push_plan(&v.plan, false, vec![s.seg(third, third)])?;
        }
        for (start, len) in [
            (s.dur / 10, 10_000),
            (s.dur / 5, 30_000),
            (s.dur / 2, 120_000_u64.min(third)),
        ] {
            let recipe = Recipe::reencode(&s.path, Codec::H264).with_clip(start, len);
            self.push_recipe(&recipe, false, vec![s.seg(start, len)])?;
        }
        // 같은 영화의 겹치지 않는 두 구간: 서로는 중복이 아니어야 한다.
        let tenth = s.dur / 10;
        for start in [s.dur * 3 / 10, s.dur * 7 / 10] {
            let recipe = Recipe::reencode(&s.path, Codec::H264).with_clip(start, tenth);
            self.push_recipe(&recipe, false, vec![s.seg(start, tenth)])?;
        }
        let starts = [s.dur * 15 / 100, s.dur * 45 / 100, s.dur * 75 / 100];
        let parts: Vec<ConcatPart> = starts.iter().map(|&st| s.part(st, 20_000)).collect();
        let plan = plan_concat(self.bins, &parts, &format!("{}_highlight", s.id), self.out)?;
        self.push_plan(
            &plan,
            false,
            starts.iter().map(|&st| s.seg(st, 20_000)).collect(),
        )?;
        let dark = Recipe::reencode(&s.path, Codec::H264)
            .with_filter(Filter::Brightness { delta_percent: -60 });
        self.push_recipe(&dark, true, s.whole())?;
        let lbox =
            Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::Letterbox { bar_px: 60 });
        self.push_recipe(&lbox, true, s.whole())?;
        // 양성: 인코더 기본 GOP로 다시 인코딩한 같은 영화. 키프레임 위치가 인코더마다 다르다
        // (x264·x265는 장면 전환·불규칙, MPEG-2는 12프레임).
        for codec in [Codec::H264, Codec::H265, Codec::Mpeg2] {
            let natural = Recipe::reencode(&s.path, codec).with_natural_gop();
            self.push_recipe(&natural, false, s.whole())?;
        }
        // 양성: 가장자리를 잘라 낸 같은 영화(화면 크기가 달라진다).
        let crop = Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::Crop { percent: 10 });
        self.push_recipe(&crop, false, s.whole())?;
        // 양성: 잘라 낸 비율이 다른 같은 영화(가운데 70%와 같은 비율, 가볍게 잘라 낸 비율).
        for percent in [15, 5] {
            let crop = Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::Crop { percent });
            self.push_recipe(&crop, false, s.whole())?;
        }
        // 양성: 가장자리를 잘라 낸 부분 클립(원본 영화와 Clip 관계).
        let start = s.dur * 35 / 100;
        let cropped_clip = Recipe::reencode(&s.path, Codec::H264)
            .with_clip(start, 60_000)
            .with_filter(Filter::Crop { percent: 10 });
        self.push_recipe(&cropped_clip, false, vec![s.seg(start, 60_000)])?;
        // 음성(다른 영화끼리): 전체 내용을 좁은 높이로 축소한 두꺼운 레터박스 구간.
        let start = s.dur * 6 / 10;
        let boxed = Recipe::reencode(&s.path, Codec::H264)
            .with_clip(start, 60_000)
            .with_filter(Filter::Letterbox { bar_px: 140 });
        self.push_recipe(&boxed, true, vec![s.seg(start, 60_000)])?;
        Ok(())
    }

    /// 같은 채움 화면이 대부분인 서로 다른 영상. 채움은 원본 내용이 아니라 manifest 구간에 넣지 않으므로
    /// 서로는 중복이 아니고, 각자 원본 영화와는 본편 구간만큼 겹친다.
    fn filler_padded(&mut self, filler: &Path, name: &str, s: &Source) -> Result<()> {
        let body_start = s.dur * 55 / 100;
        let parts = [
            ConcatPart {
                source: filler.to_path_buf(),
                start_ms: 0,
                duration_ms: FILLER_MS,
            },
            s.part(body_start, FILLER_BODY_MS),
        ];
        let plan = plan_concat(self.bins, &parts, &format!("{name}_{}", s.id), self.out)?;
        self.push_plan(&plan, false, vec![s.seg(body_start, FILLER_BODY_MS)])
    }

    /// 음성: 같은 시리즈의 서로 다른 회차. 같은 영화의 인트로·아웃로(각 20초)로 서로 다른 본편 구간(90초)을
    /// 감싼다. 색감·인트로·아웃로가 같아 평균 화면이 비슷하지만 본편이 달라 서로는 중복이 아니다
    /// (겹침 40초가 짧은 쪽 130초의 50% 미만). 본편 셋을 겹치지 않게 넣을 수 없는 짧은 원본은 건너뛴다.
    fn episodes(&mut self, s: &Source) -> Result<()> {
        const EDGE_MS: u64 = 20_000;
        const BODY_MS: u64 = 90_000;
        let span = s.dur.saturating_sub(2 * EDGE_MS + 10_000);
        if span < 3 * BODY_MS {
            return Ok(());
        }
        let outro_start = s.dur - EDGE_MS - 5_000;
        for i in 0..3_u64 {
            let body_start = EDGE_MS + 5_000 + i * span / 3;
            let parts = [
                s.part(0, EDGE_MS),
                s.part(body_start, BODY_MS),
                s.part(outro_start, EDGE_MS),
            ];
            let plan = plan_concat(self.bins, &parts, &format!("episode{i}_{}", s.id), self.out)?;
            let segments = vec![
                s.seg(0, EDGE_MS),
                s.seg(body_start, BODY_MS),
                s.seg(outro_start, EDGE_MS),
            ];
            self.push_plan(&plan, false, segments)?;
        }
        Ok(())
    }

    /// 음성: 인트로·아웃로 말고도 가운데에 우연한 공통 장면이 흩어진 서로 다른 회차. 실제 시리즈는 아이캐치와
    /// 다음 회 예고를 공유해, 인트로·아웃로만 일치하는 정렬의 빈 구간을 쪼갠다(2026-11-09 사용자 라이브러리에서
    /// 다른 회차가 유사로 묶였다). 회차 = 인트로 20초 + 본편 앞 40초 + 아이캐치 4초 + 본편 뒤 40초 + 아웃로
    /// 20초 + 다음 회차 본편 첫 6초(예고). 이웃 회차와의 겹침은 50초로 130초의 38%라 정답 관계가 없다.
    /// 본편은 `episodes`의 본편 사이 빈 구간에 두고 아이캐치는 인트로와 그 본편 사이(20~24초)에 둬, 기존 회차와도
    /// 인트로·아웃로 40초만 겹친다.
    fn scattered_episodes(&mut self, s: &Source) -> Result<()> {
        const EDGE_MS: u64 = 20_000;
        const OLD_BODY_MS: u64 = 90_000;
        const HALF_MS: u64 = 40_000;
        const EYECATCH_MS: u64 = 4_000;
        const PREVIEW_MS: u64 = 6_000;
        const GAP_MS: u64 = 5_000;
        let span = s.dur.saturating_sub(2 * EDGE_MS + 10_000);
        // `episodes`의 본편(90초) 뒤 빈 구간에 본편 80초가 들어가야 한다.
        if span / 3 < OLD_BODY_MS + 2 * HALF_MS + 2 * GAP_MS {
            return Ok(());
        }
        let outro_start = s.dur - EDGE_MS - 5_000;
        let body_start = |i: u64| EDGE_MS + 5_000 + i * span / 3 + OLD_BODY_MS + GAP_MS;
        for i in 0..3_u64 {
            let body = body_start(i);
            let next = body_start((i + 1) % 3);
            let pieces = [
                (0, EDGE_MS),
                (body, HALF_MS),
                (EDGE_MS, EYECATCH_MS),
                (body + HALF_MS, HALF_MS),
                (outro_start, EDGE_MS),
                (next, PREVIEW_MS),
            ];
            let parts = pieces.map(|(start, len)| s.part(start, len));
            let plan = plan_concat(
                self.bins,
                &parts,
                &format!("scattered_episode{i}_{}", s.id),
                self.out,
            )?;
            let segments = pieces
                .iter()
                .map(|&(start, len)| s.seg(start, len))
                .collect();
            self.push_plan(&plan, false, segments)?;
        }
        Ok(())
    }

    /// 양성: 다른 영화의 짧은 장면(8초)을 가운데 끼워 넣은 90초 구간.
    #[allow(dead_code)]
    fn inserted(&mut self, s: &Source, other: &Source) -> Result<()> {
        let start = s.dur * 2 / 10;
        let half = 45_000;
        let insert_start = other.dur / 2;
        let parts = [
            s.part(start, half),
            other.part(insert_start, 8_000),
            s.part(start + half, half),
        ];
        let plan = plan_concat(
            self.bins,
            &parts,
            &format!("insert_{}_{}", s.id, other.id),
            self.out,
        )?;
        let segments = vec![
            s.seg(start, half),
            other.seg(insert_start, 8_000),
            s.seg(start + half, half),
        ];
        self.push_plan(&plan, false, segments)
    }

    /// 같은 인트로를 앞에 붙인 서로 다른 영상. 서로 중복이 아니어야 한다.
    fn shared_intros(&mut self, intro: &Source, others: &[Source]) -> Result<()> {
        for other in others {
            let body_start = other.dur * 3 / 10;
            let parts = [
                intro.part(0, INTRO_MS),
                other.part(body_start, INTRO_BODY_MS),
            ];
            let plan = plan_concat(self.bins, &parts, &format!("intro_{}", other.id), self.out)?;
            let segments = vec![intro.seg(0, INTRO_MS), other.seg(body_start, INTRO_BODY_MS)];
            self.push_plan(&plan, false, segments)?;
        }
        Ok(())
    }
}

fn list_sources(dir: &Path) -> Result<Vec<PathBuf>> {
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
    if paths.len() < 2 {
        return Err(Error::Unsupported(format!(
            "원본 영상이 2개 이상 필요함: {}",
            dir.display()
        )));
    }
    Ok(paths)
}

fn is_blender_source(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    lower.contains("bigbuckbunny")
        || lower.contains("caminandes")
        || lower.contains("ed_1024")
        || lower.contains("tears_of_steel")
}

#[allow(clippy::too_many_lines)]
fn run_small_corpus(sources_dir: &Path, out: &Path, smoke: bool) -> Result<()> {
    let bins = FfmpegBinaries::resolve()?;
    std::fs::create_dir_all(out).map_err(Error::Io)?;
    let manifest = out.join("manifest.tsv");
    if manifest.exists() {
        std::fs::remove_file(&manifest).map_err(Error::Io)?;
    }
    let mut corpus = Corpus {
        bins: &bins,
        out,
        entries: Vec::new(),
    };

    let all_source_paths = list_sources(sources_dir)?;
    let mut blender_paths = Vec::new();
    let mut talk_paths = Vec::new();
    for p in &all_source_paths {
        let stem = p.file_stem().unwrap_or_default().to_string_lossy();
        if is_blender_source(&stem) {
            blender_paths.push(p.clone());
        } else {
            talk_paths.push(p.clone());
        }
    }

    let take_count = if smoke { 1 } else { 4 };
    let selected_blender_paths: Vec<PathBuf> = blender_paths.into_iter().take(take_count).collect();

    let mut blender_sources = Vec::new();
    for p in &selected_blender_paths {
        blender_sources.push(corpus.normalize(p)?);
    }

    let mut pos_sources = blender_sources;
    let mut hard_neg_talk_sources = Vec::new();

    // From talk paths, allocate Paul_Vixie to pos_sources (Fold 4), and remaining to hard_neg_talk_sources
    for p in &talk_paths {
        let stem = p.file_stem().unwrap_or_default().to_string_lossy();
        if !smoke && stem.contains("Paul_Vixie") {
            // Fold 4 positive source
            pos_sources.push(corpus.normalize_source(p, true)?);
        } else {
            // Unregistered source for same_background_neg (no overlapping full-length source in entries)
            hard_neg_talk_sources.push(corpus.normalize_source(p, false)?);
        }
    }

    if pos_sources.is_empty() {
        return Err(Error::Unsupported("소스 영상을 찾을 수 없음".into()));
    }

    let filler_dir = out.with_extension("fillers");
    std::fs::create_dir_all(&filler_dir).map_err(Error::Io)?;
    let black = render_source(
        &bins,
        &filler_dir,
        "filler_black",
        "color",
        30_000,
        WIDTH,
        HEIGHT,
        24,
        30,
    )?;

    // 1. reencode_pos
    for s in &pos_sources {
        let h265 = Recipe::reencode(&s.path, Codec::H265);
        corpus.push_recipe_typed(&h265, "reencode_pos", &s.id, false, s.whole())?;
        let mpeg2 = Recipe::reencode(&s.path, Codec::Mpeg2);
        corpus.push_recipe_typed(&mpeg2, "reencode_pos", &s.id, false, s.whole())?;
    }

    // 2. resolution_pos
    for s in &pos_sources {
        let res1 = Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::Resize {
            width: WIDTH / 2,
            height: HEIGHT / 2,
        });
        corpus.push_recipe_typed(&res1, "resolution_pos", &s.id, false, s.whole())?;
        let res2 = Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::Resize {
            width: WIDTH * 3 / 4,
            height: HEIGHT * 3 / 4,
        });
        corpus.push_recipe_typed(&res2, "resolution_pos", &s.id, false, s.whole())?;
    }

    // 3. crop_pos
    for s in &pos_sources {
        let crop10 =
            Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::Crop { percent: 10 });
        corpus.push_recipe_typed(&crop10, "crop_pos", &s.id, false, s.whole())?;
        let crop15 =
            Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::Crop { percent: 15 });
        corpus.push_recipe_typed(&crop15, "crop_pos", &s.id, false, s.whole())?;
    }

    // 4. flip_pos
    for s in &pos_sources {
        let flip = Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::Hflip);
        corpus.push_recipe_typed(&flip, "flip_pos", &s.id, false, s.whole())?;
        let flip_crop = Recipe::reencode(&s.path, Codec::H264)
            .with_filter(Filter::Hflip)
            .with_filter(Filter::Crop { percent: 5 });
        corpus.push_recipe_typed(&flip_crop, "flip_pos", &s.id, false, s.whole())?;
    }

    // 5. letterbox_pos: intact picture scaled into top/bottom padding, not masked.
    for s in &pos_sources {
        let lbox60 =
            Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::Letterbox { bar_px: 60 });
        corpus.push_recipe_typed(&lbox60, "letterbox_pos", &s.id, false, s.whole())?;
        let lbox40 =
            Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::Letterbox { bar_px: 40 });
        corpus.push_recipe_typed(&lbox40, "letterbox_pos", &s.id, false, s.whole())?;
    }

    // 6. partial_clip_pos
    for s in &pos_sources {
        let c1 = Recipe::reencode(&s.path, Codec::H264).with_clip(10_000, 20_000);
        corpus.push_recipe_typed(
            &c1,
            "partial_clip_pos",
            &s.id,
            false,
            vec![s.seg(10_000, 20_000)],
        )?;
        let c2 = Recipe::reencode(&s.path, Codec::H264).with_clip(35_000, 20_000);
        corpus.push_recipe_typed(
            &c2,
            "partial_clip_pos",
            &s.id,
            false,
            vec![s.seg(35_000, 20_000)],
        )?;
    }

    // 7. subtitle_pos
    for s in &pos_sources {
        let sub1 = Recipe::reencode(&s.path, Codec::H264).with_subtitle("dupesift subtitle bar");
        corpus.push_recipe_typed(&sub1, "subtitle_pos", &s.id, false, s.whole())?;
        let sub2 = Recipe::reencode(&s.path, Codec::H265).with_subtitle("dupesift caption text");
        corpus.push_recipe_typed(&sub2, "subtitle_pos", &s.id, false, s.whole())?;
    }

    // 8. dub_pos (ReplaceAudio)
    let n = pos_sources.len();
    if n >= 2 {
        for (i, s) in pos_sources.iter().enumerate() {
            let other1 = &pos_sources[(i + 1) % n];
            let dub1 = Recipe::reencode(&s.path, Codec::H264).with_replace_audio(&other1.path);
            corpus.push_recipe_typed(&dub1, "dub_pos", &s.id, false, s.whole())?;
            let other2 = &pos_sources[(i + 2) % n];
            let dub2 = Recipe::reencode(&s.path, Codec::H264).with_replace_audio(&other2.path);
            corpus.push_recipe_typed(&dub2, "dub_pos", &s.id, false, s.whole())?;
        }
    }

    // 9. music_swap_pos (ReplaceAudio)
    if n >= 2 {
        for (i, s) in pos_sources.iter().enumerate() {
            let other1 = &pos_sources[(i + 3) % n];
            let swap1 = Recipe::reencode(&s.path, Codec::H264).with_replace_audio(&other1.path);
            corpus.push_recipe_typed(&swap1, "music_swap_pos", &s.id, false, s.whole())?;
            let other2 = &pos_sources[(i + 4) % n];
            let swap2 = Recipe::reencode(&s.path, Codec::H264).with_replace_audio(&other2.path);
            corpus.push_recipe_typed(&swap2, "music_swap_pos", &s.id, false, s.whole())?;
        }
    }

    // --- Hard Negative Types ---

    // 10. same_background_neg (Same studio different episodes, same stage different talks)
    let neg_speech = if hard_neg_talk_sources.is_empty() {
        &pos_sources
    } else {
        &hard_neg_talk_sources
    };
    for s in neg_speech {
        let part_a = Recipe::reencode(&s.path, Codec::H264).with_clip(10_000, 20_000);
        let part_b = Recipe::reencode(&s.path, Codec::H264).with_clip(35_000, 20_000);
        corpus.push_recipe_typed(
            &part_a,
            "same_background_neg",
            &s.id,
            false,
            vec![s.seg(10_000, 20_000)],
        )?;
        corpus.push_recipe_typed(
            &part_b,
            "same_background_neg",
            &s.id,
            false,
            vec![s.seg(35_000, 20_000)],
        )?;
    }

    // 11. series_intro_neg: episodes sharing a 10s common intro with different talk bodies (33% overlap < 40% threshold -> Relation::None)
    let intro_talk = if hard_neg_talk_sources.is_empty() {
        &pos_sources[0]
    } else {
        &hard_neg_talk_sources[0]
    };
    let other_talks = if hard_neg_talk_sources.len() >= 6 {
        &hard_neg_talk_sources[1..6]
    } else {
        &pos_sources[1..]
    };
    for other in other_talks {
        let parts = [intro_talk.part(0, 10_000), other.part(10_000, 20_000)];
        let plan = plan_concat(
            &bins,
            &parts,
            &format!("intro_{}_{}", intro_talk.id, other.id),
            out,
        )?;
        let segs = vec![intro_talk.seg(0, 10_000), other.seg(10_000, 20_000)];
        corpus.push_plan_typed(&plan, "series_intro_neg", &other.id, false, segs)?;
    }

    // 12. black_screen_neg: different talk sources padded with 20s black filler (0 overlap between different talks -> Relation::None)
    for s in neg_speech {
        let parts = [
            ConcatPart {
                source: black.clone(),
                start_ms: 0,
                duration_ms: 20_000,
            },
            s.part(10_000, 20_000),
        ];
        let plan = plan_concat(&bins, &parts, &format!("black_pad_{}", s.id), out)?;
        corpus.push_plan_typed(
            &plan,
            "black_screen_neg",
            &s.id,
            false,
            vec![s.seg(10_000, 20_000)],
        )?;
    }

    let text: String = corpus
        .entries
        .iter()
        .map(|e| format_entry(e) + "\n")
        .collect();
    std::fs::write(&manifest, text).map_err(Error::Io)?;
    println!(
        "완료: 파일 {}개, {}",
        corpus.entries.len(),
        manifest.display()
    );
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn run_hard(sources_dir: &Path, out: &Path, font_path: &Path) -> Result<()> {
    let bins = FfmpegBinaries::resolve()?;
    std::fs::create_dir_all(out).map_err(Error::Io)?;
    let manifest = out.join("manifest.tsv");
    if manifest.exists() {
        std::fs::remove_file(&manifest).map_err(Error::Io)?;
    }
    let mut corpus = Corpus {
        bins: &bins,
        out,
        entries: Vec::new(),
    };
    let mut sources = Vec::new();
    for raw in list_sources(sources_dir)? {
        sources.push(corpus.normalize(&raw)?);
    }

    // 1. Positives, whole: each new filter/combination applied to whole movies.
    for s in &sources {
        // Hflip (mirror)
        let hflip = Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::Hflip);
        corpus.push_recipe(&hflip, false, s.whole())?;

        // Zoom { percent: 115 }
        let zoom115 =
            Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::Zoom { percent: 115 });
        corpus.push_recipe(&zoom115, false, s.whole())?;

        // Zoom { percent: 130 }
        let zoom130 =
            Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::Zoom { percent: 130 });
        corpus.push_recipe(&zoom130, false, s.whole())?;

        // ColorGrade
        let grade = Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::ColorGrade);
        corpus.push_recipe(&grade, false, s.whole())?;

        // TextOverlay
        let text = Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::TextOverlay {
            font_path: font_path.to_path_buf(),
        });
        corpus.push_recipe(&text, false, s.whole())?;

        // Combination: Hflip + Crop10
        let combo_hflip_crop = Recipe::reencode(&s.path, Codec::H264)
            .with_filter(Filter::Hflip)
            .with_filter(Filter::Crop { percent: 10 });
        corpus.push_recipe(&combo_hflip_crop, false, s.whole())?;

        // Combination: Zoom115 + ColorGrade
        let combo_zoom_grade = Recipe::reencode(&s.path, Codec::H264)
            .with_filter(Filter::Zoom { percent: 115 })
            .with_filter(Filter::ColorGrade);
        corpus.push_recipe(&combo_zoom_grade, false, s.whole())?;
    }

    // 2. Positives, clips: 60 s clips with Hflip, ColorGrade, Zoom115 (Clip relation).
    for s in &sources {
        let clip_start = s.dur / 3;
        let clip_len = 60_000_u64.min(s.dur - clip_start);
        let clip_seg = vec![s.seg(clip_start, clip_len)];

        let hflip_clip = Recipe::reencode(&s.path, Codec::H264)
            .with_clip(clip_start, clip_len)
            .with_filter(Filter::Hflip);
        corpus.push_recipe(&hflip_clip, false, clip_seg.clone())?;

        let grade_clip = Recipe::reencode(&s.path, Codec::H264)
            .with_clip(clip_start, clip_len)
            .with_filter(Filter::ColorGrade);
        corpus.push_recipe(&grade_clip, false, clip_seg.clone())?;

        let zoom_clip = Recipe::reencode(&s.path, Codec::H264)
            .with_clip(clip_start, clip_len)
            .with_filter(Filter::Zoom { percent: 115 });
        corpus.push_recipe(&zoom_clip, false, clip_seg)?;
    }

    // 3. Negatives (must NOT match):
    // (a) Non-overlapping segments of the same movie (same characters/scene look)
    for s in &sources {
        let seg_len = 30_000_u64.min(s.dur / 4);
        let seg1_start = s.dur * 15 / 100;
        let seg2_start = s.dur * 65 / 100;
        let seg1 = vec![s.seg(seg1_start, seg_len)];
        let seg2 = vec![s.seg(seg2_start, seg_len)];

        // Hflip
        let r1 = Recipe::reencode(&s.path, Codec::H264)
            .with_clip(seg1_start, seg_len)
            .with_filter(Filter::Hflip);
        let r2 = Recipe::reencode(&s.path, Codec::H264)
            .with_clip(seg2_start, seg_len)
            .with_filter(Filter::Hflip);
        corpus.push_recipe(&r1, false, seg1.clone())?;
        corpus.push_recipe(&r2, false, seg2.clone())?;

        // Zoom115
        let r1 = Recipe::reencode(&s.path, Codec::H264)
            .with_clip(seg1_start, seg_len)
            .with_filter(Filter::Zoom { percent: 115 });
        let r2 = Recipe::reencode(&s.path, Codec::H264)
            .with_clip(seg2_start, seg_len)
            .with_filter(Filter::Zoom { percent: 115 });
        corpus.push_recipe(&r1, false, seg1.clone())?;
        corpus.push_recipe(&r2, false, seg2.clone())?;

        // ColorGrade
        let r1 = Recipe::reencode(&s.path, Codec::H264)
            .with_clip(seg1_start, seg_len)
            .with_filter(Filter::ColorGrade);
        let r2 = Recipe::reencode(&s.path, Codec::H264)
            .with_clip(seg2_start, seg_len)
            .with_filter(Filter::ColorGrade);
        corpus.push_recipe(&r1, false, seg1.clone())?;
        corpus.push_recipe(&r2, false, seg2.clone())?;

        // TextOverlay
        let r1 = Recipe::reencode(&s.path, Codec::H264)
            .with_clip(seg1_start, seg_len)
            .with_filter(Filter::TextOverlay {
                font_path: font_path.to_path_buf(),
            });
        let r2 = Recipe::reencode(&s.path, Codec::H264)
            .with_clip(seg2_start, seg_len)
            .with_filter(Filter::TextOverlay {
                font_path: font_path.to_path_buf(),
            });
        corpus.push_recipe(&r1, false, seg1)?;
        corpus.push_recipe(&r2, false, seg2)?;
    }

    // (b) Episodes and shared intros
    corpus.shared_intros(&sources[0], &sources[1..])?;
    for s in &sources {
        corpus.episodes(s)?;
    }

    // (c) Black/solid-dominant different videos
    let filler_dir = out.with_extension("fillers");
    std::fs::create_dir_all(&filler_dir).map_err(Error::Io)?;
    let filler_ms = FILLER_MS + 1_000;
    let black = render_source(
        &bins,
        &filler_dir,
        "filler_black",
        "color",
        filler_ms,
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
        filler_ms,
        WIDTH,
        HEIGHT,
        24,
        30,
    )?;
    for s in &sources {
        corpus.filler_padded(&black, "black_pad", s)?;
        corpus.filler_padded(&bars, "bars_pad", s)?;
    }

    // (d) Darkened different movies
    for s in &sources {
        let dark = Recipe::reencode(&s.path, Codec::H264)
            .with_filter(Filter::Brightness { delta_percent: -60 });
        corpus.push_recipe(&dark, true, s.whole())?;
    }

    let text: String = corpus
        .entries
        .iter()
        .map(|e| format_entry(e) + "\n")
        .collect();
    std::fs::write(&manifest, text).map_err(Error::Io)?;
    println!(
        "하드 코퍼스 완료: 파일 {}개, {}",
        corpus.entries.len(),
        manifest.display()
    );
    Ok(())
}

/// Renders only `scattered_episodes` into a separate small corpus, cut from the normalized sources of an
/// existing normal corpus. The shared normal corpus and its labels stay unchanged; every pair in the new
/// corpus is a negative, so any predicted pair there is a false positive.
fn scattered_corpus(sources_dir: &Path, normal_dir: &Path, out: &Path) -> Result<()> {
    let bins = FfmpegBinaries::resolve()?;
    std::fs::create_dir_all(out).map_err(Error::Io)?;
    let manifest = out.join("manifest.tsv");
    if manifest.exists() {
        std::fs::remove_file(&manifest).map_err(Error::Io)?;
    }
    let mut corpus = Corpus {
        bins: &bins,
        out,
        entries: Vec::new(),
    };
    for raw in list_sources(sources_dir)? {
        let id = raw
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        // Audio-preserving normalized copies; old silent corpora need regeneration.
        let path =
            dupesift_synth::plan(&normalization_recipe(&raw, WIDTH, HEIGHT), SEED, normal_dir)?
                .output;
        if !path.is_file() {
            return Err(Error::Unsupported(format!(
                "normalized source missing: {}",
                path.display()
            )));
        }
        let dur = probe_fallback(&bins, &path)?
            .duration
            .map_or(0, dupesift_core::VideoDuration::as_millis);
        corpus.scattered_episodes(&Source { id, path, dur })?;
    }
    let text: String = corpus
        .entries
        .iter()
        .map(|e| {
            format_entry(e)
                + "
"
        })
        .collect();
    std::fs::write(&manifest, text).map_err(Error::Io)?;
    println!(
        "완료: 파일 {}개, {}",
        corpus.entries.len(),
        manifest.display()
    );
    Ok(())
}

// Keep these cases separate so old hard runs retain the same denominator.
fn run_hard_edits(sources_dir: &Path, out: &Path) -> Result<()> {
    let raw = list_sources(sources_dir)?;
    if raw.len() < 3 {
        return Err(Error::Unsupported("need three distinct videos".into()));
    }
    let bins = FfmpegBinaries::resolve()?;
    std::fs::create_dir(out).map_err(Error::Io)?;
    let mut corpus = Corpus {
        bins: &bins,
        out,
        entries: Vec::new(),
    };
    let sources = raw
        .iter()
        .map(|path| corpus.normalize(path))
        .collect::<Result<Vec<_>>>()?;
    for (i, s) in sources.iter().enumerate() {
        let crop = Recipe::reencode(&s.path, Codec::H264).with_filter(Filter::AsymmetricCrop);
        corpus.push_recipe_typed(&crop, "asym_crop", &s.id, false, s.whole())?;
        let reorder = [4, 1, 5, 2, 0, 3].map(|n| (s, n * 10_000, 10_000));
        // 60% main source clears the scorer's ambiguity band. Other sources are controls.
        let mix = [
            (s, 0, 18_000),
            (&sources[(i + 1) % sources.len()], 0, 12_000),
            (s, 30_000, 18_000),
            (&sources[(i + 2) % sources.len()], 12_000, 12_000),
        ];
        for (kind, cuts) in [("reorder", &reorder[..]), ("mix", &mix[..])] {
            let parts: Vec<_> = cuts.iter().map(|&(v, a, n)| v.part(a, n)).collect();
            let segments = cuts.iter().map(|&(v, a, n)| v.seg(a, n)).collect();
            let plan = plan_concat(&bins, &parts, &format!("{kind}_{}", s.id), out)?;
            corpus.push_plan_typed(&plan, kind, &s.id, false, segments)?;
        }
    }
    let text: String = corpus
        .entries
        .iter()
        .map(|e| format_entry(e) + "\n")
        .collect();
    std::fs::write(out.join("manifest.tsv"), text).map_err(Error::Io)
}

/// `<flag> <sources_dir> <out_dir>` 형태의 별도 코퍼스 모드를 실행한다.
type DirModeFn = fn(&Path, &Path) -> Result<()>;

fn run_dir_mode(args: &[String], flag: &str, run: DirModeFn) -> ExitCode {
    let (Some(sources), Some(out)) = (args.get(2), args.get(3)) else {
        eprintln!("usage: eval_corpus {flag} <sources_dir> <out_dir>");
        return ExitCode::FAILURE;
    };
    match run(Path::new(sources), Path::new(out)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("eval_corpus {flag} failed: {e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let dir_modes: [(&str, DirModeFn); 4] = [
        ("--hard-edits", run_hard_edits),
        (
            "--hard-neg",
            dupesift_membench::eval::hard_neg::run_hard_neg,
        ),
        ("--series", dupesift_membench::eval::series::run_series),
        (
            "--mixed-aspect",
            dupesift_membench::eval::mixed_aspect::run_mixed_aspect,
        ),
    ];
    if let Some(&(flag, run)) = dir_modes
        .iter()
        .find(|(flag, _)| args.get(1).is_some_and(|a| a == flag))
    {
        return run_dir_mode(&args, flag, run);
    }
    if args.get(1).is_some_and(|a| a == "--scattered") {
        let (Some(sources), Some(normal), Some(out)) = (args.get(2), args.get(3), args.get(4))
        else {
            eprintln!("usage: eval_corpus --scattered <sources_dir> <normal_corpus_dir> <out_dir>");
            return ExitCode::FAILURE;
        };
        return match scattered_corpus(Path::new(sources), Path::new(normal), Path::new(out)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("eval_corpus --scattered failed: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let mut smoke = false;
    let mut hard = false;
    let mut font: Option<PathBuf> = None;
    let mut positional = Vec::new();
    let mut iter = args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--smoke" {
            smoke = true;
        } else if arg == "--hard" {
            hard = true;
        } else if arg == "--font" {
            if let Some(val) = iter.next() {
                font = Some(PathBuf::from(val));
            } else {
                eprintln!("--font requires an argument");
                return ExitCode::FAILURE;
            }
        } else if let Some(stripped) = arg.strip_prefix("--font=") {
            font = Some(PathBuf::from(stripped));
        } else if arg.starts_with('-') {
            eprintln!("unknown option: {arg}");
            return ExitCode::FAILURE;
        } else {
            positional.push(arg);
        }
    }
    let (Some(sources), Some(out)) = (positional.first(), positional.get(1)) else {
        eprintln!(
            "usage: eval_corpus [--smoke] [--hard [--font <font_path>]] <sources_dir> <out_dir>"
        );
        return ExitCode::FAILURE;
    };
    if hard {
        let font_path =
            font.or_else(|| std::env::var("DUPESIFT_EVAL_FONT").ok().map(PathBuf::from));
        let Some(font_path) = font_path else {
            eprintln!(
                "eval_corpus: --hard requires a font path via --font <path> or DUPESIFT_EVAL_FONT"
            );
            return ExitCode::FAILURE;
        };
        if !font_path.is_file() {
            eprintln!(
                "eval_corpus: font path not found or not a file: {}",
                font_path.display()
            );
            return ExitCode::FAILURE;
        }
        match run_hard(Path::new(sources), Path::new(out), &font_path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("eval_corpus --hard failed: {e}");
                ExitCode::FAILURE
            }
        }
    } else {
        match run_small_corpus(Path::new(sources), Path::new(out), smoke) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("eval_corpus failed: {e}");
                ExitCode::FAILURE
            }
        }
    }
}

#[test]
#[ignore = "renders a small corpus with generation FFmpeg"]
fn hard_edits_render_and_score() {
    use dupesift_membench::eval::{Relation, parse_manifest, relation};
    let root = tempfile::tempdir().unwrap();
    let bins = FfmpegBinaries::resolve().unwrap();
    for name in ["a", "b", "c"] {
        render_source(&bins, root.path(), name, "color", 61_000, 160, 90, 6, 12).unwrap();
    }
    let out = root.path().join("edits");
    run_hard_edits(root.path(), &out).unwrap();
    let entries =
        parse_manifest(&std::fs::read_to_string(out.join("manifest.tsv")).unwrap()).unwrap();
    assert_eq!(entries.len(), 12);
    for entry in &entries[3..] {
        assert!(out.join(&entry.file).is_file());
        for original in &entries[..3] {
            let expected = if original.source_id != entry.source_id {
                Relation::None
            } else if entry.item_type == "mix" {
                Relation::Clip
            } else {
                Relation::Dup
            };
            assert_eq!(relation(original, entry), expected);
        }
    }
}
