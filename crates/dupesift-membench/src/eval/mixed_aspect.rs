//! 혼합 화면비 모음집 recall 평가 코퍼스(`docs/plan.md` 2).
//!
//! 16:9 모음집 가운데에 세로(9:16)·4:3 클립을 좌우 막대(필러박스)로 넣는다. 같은 클립의 단독 파일은
//! 막대 없이(세로 그대로·4:3 그대로) 또는 파일 전체에 막대를 두른 채 있다. 제품의 파일 단위 막대 판정은
//! 모음집의 막대가 일부 구간에만 있어 잘라 내지 못하므로, 단독 클립과 모음집의 Clip 관계를 놓치는지 잰다.
//! 16:9 대조군(모음집 앞 구간의 단독 클립)은 막대가 없어 이미 잡히는 경우다.
//!
//! 세로·4:3 클립은 원본 영화의 가운데를 잘라 만들지만 같은 시간 구간의 16:9 장면은 이 코퍼스에 넣지 않는다.
//! 그래서 정답에는 원본 ID와 시간을 그대로 적어도 잘라 낸 클립과 원래 화면 사이의 쌍이 생기지 않는다.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use dupesift_core::{Error, Result};
use dupesift_synth::{FfmpegBinaries, RenderPlan, render};

use super::hard_neg::{SourceItem, is_blender_movie, list_candidate_sources, normalize_raw};
use crate::eval::{Entry, Segment, format_entry};

/// 단독 세로 클립(막대 없음, 360×648).
pub const PORTRAIT_TYPE: &str = "mixed_portrait";
/// 단독 세로 클립을 16:9 화면에 좌우 막대로 넣은 파일(파일 전체에 막대).
pub const PORTRAIT_BOXED_TYPE: &str = "mixed_portrait_boxed";
/// 16:9 구간 사이에 필러박스 세로 클립을 넣은 모음집.
pub const COMP_PORTRAIT_TYPE: &str = "mixed_comp_portrait";
/// 단독 4:3 클립(막대 없음, 480×360).
pub const FOUR_THREE_TYPE: &str = "mixed_43";
/// 16:9 구간 사이에 필러박스 4:3 클립을 넣은 모음집.
pub const COMP_FOUR_THREE_TYPE: &str = "mixed_comp_43";
/// 대조군: 모음집 앞 16:9 구간의 단독 클립.
pub const WIDE_CONTROL_TYPE: &str = "mixed_wide_control";

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
/// 세로 화면: 높이 360에서 너비 200(짝수, 9:16.2)을 가운데에서 잘라 낸다.
const PORTRAIT_CROP_W: u32 = 200;
/// 4:3 화면: 높이 360에서 너비 480.
const FOUR_THREE_W: u32 = 480;
/// 모음집의 16:9 구간 길이.
const WIDE_MS: u64 = 40_000;
/// 대조군 단독 클립 길이(모음집 앞 구간의 앞부분).
const WIDE_CONTROL_MS: u64 = 30_000;
/// 4:3 클립 길이.
const FOUR_THREE_MS: u64 = 30_000;
/// 짝수 번째 영화는 30초, 홀수 번째는 16초 세로 클립(짧은 클립의 최소 장면 수 근처).
const PORTRAIT_MS: [u64; 2] = [30_000, 16_000];

/// 화면을 만드는 방법.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame {
    /// 16:9 그대로.
    Wide,
    /// 가운데 세로 잘라 냄, 단독(360×648로 확대).
    Portrait,
    /// 가운데 세로 잘라 냄, 16:9에 좌우 막대.
    PortraitBoxed,
    /// 가운데 4:3 잘라 냄, 단독(480×360).
    FourThree,
    /// 가운데 4:3 잘라 냄, 16:9에 좌우 막대.
    FourThreeBoxed,
}

impl Frame {
    fn filter(self) -> String {
        let pw = PORTRAIT_CROP_W;
        let px = (WIDTH - pw) / 2;
        let fw = FOUR_THREE_W;
        let fx = (WIDTH - fw) / 2;
        match self {
            Self::Wide => "setsar=1".to_owned(),
            Self::Portrait => {
                format!("crop={pw}:{HEIGHT}:{px}:0,scale=360:648,setsar=1")
            }
            Self::PortraitBoxed => {
                format!(
                    "crop={pw}:{HEIGHT}:{px}:0,pad={WIDTH}:{HEIGHT}:{px}:0:color=black,setsar=1"
                )
            }
            Self::FourThree => format!("crop={fw}:{HEIGHT}:{fx}:0,setsar=1"),
            Self::FourThreeBoxed => {
                format!(
                    "crop={fw}:{HEIGHT}:{fx}:0,pad={WIDTH}:{HEIGHT}:{fx}:0:color=black,setsar=1"
                )
            }
        }
    }
}

/// 원본 구간 하나와 그 화면.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub source: String,
    pub start_ms: u64,
    pub len_ms: u64,
    pub frame: Frame,
}

impl Piece {
    fn segment(&self) -> Segment {
        Segment {
            source: self.source.clone(),
            start_ms: self.start_ms,
            end_ms: self.start_ms + self.len_ms,
        }
    }
}

/// 코퍼스 파일 하나의 계획.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub entry: Entry,
    pub pieces: Vec<Piece>,
}

fn planned(file: String, item_type: &str, source_id: &str, pieces: Vec<Piece>) -> Planned {
    let segments = pieces.iter().map(Piece::segment).collect();
    Planned {
        entry: Entry::new(file, item_type, source_id, false, segments),
        pieces,
    }
}

/// 원본 영화 하나: ID와 길이(ms).
#[derive(Debug, Clone)]
pub struct Movie<'a> {
    pub id: &'a str,
    pub dur_ms: u64,
}

/// 혼합 화면비 코퍼스 계획. `movies`는 서로 다른 영화 4개이며, 앞 3개는 300초 이상이어야 16:9 구간을
/// 겹치지 않게 나눠 줄 수 있다. 넷째는 120초 이상.
///
/// # Panics
///
/// 영화가 4개가 아니거나 길이가 모자라면 패닉한다.
#[must_use]
pub fn plan_mixed_aspect(movies: &[Movie<'_>]) -> Vec<Planned> {
    assert_eq!(movies.len(), 4, "영화 4개가 필요함");
    for m in &movies[..3] {
        assert!(m.dur_ms >= 300_000, "{}: 300초 이상 필요", m.id);
    }
    assert!(
        movies[3].dur_ms >= 120_000,
        "{}: 120초 이상 필요",
        movies[3].id
    );

    // 16:9 구간은 앞 3개 영화의 0~280초에서 40초씩 차례로 나눠 준다(7칸 × 3편 = 21칸, 16칸 사용).
    // 세로·4:3 클립은 긴 영화면 300초·400초, 짧은 넷째 영화면 20초·70초에서 잘라 내 16:9 구간과 겹치지 않는다.
    let mut slots: Vec<(usize, u64)> = (0..7_u64)
        .flat_map(|slot| (0..3_usize).map(move |m| (m, slot * WIDE_MS)))
        .collect();
    slots.reverse();
    let mut next_wide = |not: usize| -> Piece {
        let at = slots
            .iter()
            .rposition(|&(m, _)| m != not)
            .expect("16:9 구간 칸이 남아 있다");
        let (m, start_ms) = slots.remove(at);
        Piece {
            source: movies[m].id.to_owned(),
            start_ms,
            len_ms: WIDE_MS,
            frame: Frame::Wide,
        }
    };

    let mut out = Vec::new();
    for (i, movie) in movies.iter().enumerate() {
        let (p_start, q_start) = if i < 3 {
            (300_000, 400_000)
        } else {
            (20_000, 70_000)
        };
        let p_len = PORTRAIT_MS[i % 2];
        let id = movie.id;
        let portrait = |frame| Piece {
            source: id.to_owned(),
            start_ms: p_start,
            len_ms: p_len,
            frame,
        };
        let four_three = |frame| Piece {
            source: id.to_owned(),
            start_ms: q_start,
            len_ms: FOUR_THREE_MS,
            frame,
        };

        out.push(planned(
            format!("portrait_{i}.mp4"),
            PORTRAIT_TYPE,
            id,
            vec![portrait(Frame::Portrait)],
        ));
        out.push(planned(
            format!("portrait_boxed_{i}.mp4"),
            PORTRAIT_BOXED_TYPE,
            id,
            vec![portrait(Frame::PortraitBoxed)],
        ));
        let lead = next_wide(i);
        let tail = next_wide(i);
        let mut control = lead.clone();
        control.len_ms = WIDE_CONTROL_MS;
        out.push(planned(
            format!("comp_portrait_{i}.mp4"),
            COMP_PORTRAIT_TYPE,
            id,
            vec![lead, portrait(Frame::PortraitBoxed), tail],
        ));
        out.push(planned(
            format!("wide_control_{i}.mp4"),
            WIDE_CONTROL_TYPE,
            &control.source.clone(),
            vec![control],
        ));
        out.push(planned(
            format!("four_three_{i}.mp4"),
            FOUR_THREE_TYPE,
            id,
            vec![four_three(Frame::FourThree)],
        ));
        let lead = next_wide(i);
        let tail = next_wide(i);
        out.push(planned(
            format!("comp_43_{i}.mp4"),
            COMP_FOUR_THREE_TYPE,
            id,
            vec![lead, four_three(Frame::FourThreeBoxed), tail],
        ));
    }
    out
}

/// 계획 하나의 FFmpeg 인자. 인코딩 설정은 `dupesift_synth::plan_concat`과 같다(고정 GOP 30, ultrafast,
/// 스레드 1, 소리 없음).
fn render_args(
    pieces: &[Piece],
    path_of: &dyn Fn(&str) -> PathBuf,
    output: &Path,
) -> Vec<OsString> {
    let secs = |ms: u64| format!("{}.{:03}", ms / 1000, ms % 1000);
    let mut args: Vec<OsString> = [
        "-v",
        "error",
        "-hide_banner",
        "-nostdin",
        "-y",
        "-fflags",
        "+bitexact",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    for p in pieces {
        args.extend([
            "-ss".into(),
            secs(p.start_ms).into(),
            "-t".into(),
            secs(p.len_ms).into(),
        ]);
        args.push("-i".into());
        args.push(path_of(&p.source).into_os_string());
    }
    let mut graph = String::new();
    for (i, p) in pieces.iter().enumerate() {
        let _ = write!(
            graph,
            "[{i}:v:0]{},setpts=PTS-STARTPTS[s{i}];",
            p.frame.filter()
        );
    }
    for i in 0..pieces.len() {
        let _ = write!(graph, "[s{i}]");
    }
    let _ = write!(graph, "concat=n={}:v=1:a=0[v]", pieces.len());
    args.extend([
        "-filter_complex".into(),
        graph.into(),
        "-map".into(),
        "[v]".into(),
    ]);
    for flag in [
        "-c:v",
        "libx264",
        "-threads",
        "1",
        "-preset",
        "ultrafast",
        "-g",
        "30",
        "-keyint_min",
        "30",
        "-sc_threshold",
        "0",
        "-pix_fmt",
        "yuv420p",
        "-an",
        "-map_metadata",
        "-1",
        "-bitexact",
    ] {
        args.push(flag.into());
    }
    args.push(output.as_os_str().to_owned());
    args
}

/// 혼합 화면비 코퍼스 생성 실행.
///
/// # Errors
///
/// 원본이 부족하거나 FFmpeg 렌더링에 실패하면 에러를 반환한다.
pub fn run_mixed_aspect(sources_dir: &Path, out: &Path) -> Result<()> {
    let bins = FfmpegBinaries::resolve()?;
    std::fs::create_dir_all(out).map_err(Error::Io)?;
    let manifest = out.join("manifest.tsv");
    if manifest.exists() {
        std::fs::remove_file(&manifest).map_err(Error::Io)?;
    }
    let norm_dir = out.with_extension("norm");
    std::fs::create_dir_all(&norm_dir).map_err(Error::Io)?;

    let blender: Vec<PathBuf> = list_candidate_sources(sources_dir)?
        .into_iter()
        .filter(|p| {
            is_blender_movie(
                &p.file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )
        })
        .collect();
    let find = |key: &str| -> Result<PathBuf> {
        blender
            .iter()
            .find(|p| p.to_string_lossy().to_ascii_lowercase().contains(key))
            .cloned()
            .ok_or_else(|| Error::Unsupported(format!("Blender 원본 없음: {key}")))
    };
    let raws = [
        (find("bigbuckbunny")?, 300_000),
        (find("ed_1024")?, 300_000),
        (find("tears_of_steel")?, 300_000),
        (find("caminandes")?, 120_000),
    ];
    println!("원본 정규화 중 (중간 폴더: {})...", norm_dir.display());
    let mut sources: Vec<SourceItem> = Vec::new();
    for (raw, min) in &raws {
        sources.push(normalize_raw(&bins, raw, &norm_dir, *min)?);
    }
    let movies: Vec<Movie<'_>> = sources
        .iter()
        .map(|s| Movie {
            id: &s.id,
            dur_ms: s.dur,
        })
        .collect();
    let plans = plan_mixed_aspect(&movies);
    let path_of = |id: &str| -> PathBuf {
        sources
            .iter()
            .find(|s| s.id == id)
            .expect("계획의 원본은 정규화 목록에 있다")
            .path
            .clone()
    };

    println!("혼합 화면비 코퍼스 렌더링 중...");
    for p in &plans {
        let output = out.join(&p.entry.file);
        let args = render_args(&p.pieces, &path_of, &output);
        render(
            &bins,
            &RenderPlan {
                args,
                output,
                sidecar_srt: None,
            },
        )?;
        println!("  {}", p.entry.file);
    }

    let text: String = plans
        .iter()
        .map(|p| format_entry(&p.entry) + "\n")
        .collect();
    std::fs::write(&manifest, text).map_err(Error::Io)?;
    println!(
        "혼합 화면비 코퍼스 생성 완료: 파일 {}개, {}",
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
        plan_mixed_aspect(&[
            Movie {
                id: "bbb",
                dur_ms: 596_000,
            },
            Movie {
                id: "ed",
                dur_ms: 653_000,
            },
            Movie {
                id: "tos",
                dur_ms: 734_000,
            },
            Movie {
                id: "cam",
                dur_ms: 146_000,
            },
        ])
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
    fn relations_are_the_intended_ones() {
        let plans = plans();
        assert_eq!(plans.len(), 24);
        let by: HashMap<&str, &Entry> = plans
            .iter()
            .map(|p| (p.entry.file.as_str(), &p.entry))
            .collect();
        let rel = |a: &str, b: &str| relation(by[a], by[b]);
        for i in 0..4 {
            let f = |name: &str| format!("{name}_{i}.mp4");
            assert_eq!(rel(&f("portrait"), &f("portrait_boxed")), Relation::Dup);
            assert_eq!(rel(&f("portrait"), &f("comp_portrait")), Relation::Clip);
            assert_eq!(
                rel(&f("portrait_boxed"), &f("comp_portrait")),
                Relation::Clip
            );
            assert_eq!(rel(&f("wide_control"), &f("comp_portrait")), Relation::Clip);
            assert_eq!(rel(&f("four_three"), &f("comp_43")), Relation::Clip);
        }
        // 위 쌍 말고는 모두 관계가 없다.
        let intended = |a: &str, b: &str| {
            let n = |s: &str| s.rsplit('_').next().unwrap_or_default().to_owned();
            if n(a) != n(b) {
                return false;
            }
            let kind = |s: &str| {
                s.rsplit_once('_')
                    .map(|(k, _)| k.to_owned())
                    .unwrap_or_default()
            };
            let mut pair = [kind(a), kind(b)];
            pair.sort();
            matches!(
                [pair[0].as_str(), pair[1].as_str()],
                ["portrait", "portrait_boxed"]
                    | [
                        "comp_portrait",
                        "portrait" | "portrait_boxed" | "wide_control"
                    ]
                    | ["comp_43", "four_three"]
            )
        };
        for (x, a) in plans.iter().enumerate() {
            for b in &plans[x + 1..] {
                let (fa, fb) = (a.entry.file.as_str(), b.entry.file.as_str());
                if !intended(fa, fb) {
                    assert_eq!(relation(&a.entry, &b.entry), Relation::None, "{fa} vs {fb}");
                }
            }
        }
    }

    #[test]
    fn boxed_clip_is_pillarboxed_in_the_middle_of_the_compilation() {
        let plans = plans();
        let comp = plans
            .iter()
            .find(|p| p.entry.file == "comp_portrait_0.mp4")
            .expect("모음집");
        let frames: Vec<Frame> = comp.pieces.iter().map(|p| p.frame).collect();
        assert_eq!(frames, [Frame::Wide, Frame::PortraitBoxed, Frame::Wide]);
        assert!(Frame::PortraitBoxed.filter().contains("pad=640:360:220:0"));
    }
}
