use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use dupesift_core::{Error, Result};

use crate::plan::{RenderPlan, secs};
use crate::transform::AudioMode;

/// 이어 붙일 원본 구간. 입력은 모두 같은 해상도로 정규화돼 있어야 한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConcatPart {
    pub source: PathBuf,
    pub start_ms: u64,
    pub duration_ms: u64,
}

/// 여러 원본 구간을 순서대로 이어 붙인 H.264 MP4 렌더링 계획을 만든다 (소리 제외 기본 모드).
pub fn plan_concat(parts: &[ConcatPart], name: &str, out_dir: &Path) -> Result<RenderPlan> {
    plan_concat_with_audio(parts, name, out_dir, &AudioMode::Strip)
}

/// 여러 원본 구간을 순서대로 이어 붙인 H.264 MP4 렌더링 계획을 지정된 오디오 모드로 만든다.
pub fn plan_concat_with_audio(
    parts: &[ConcatPart],
    name: &str,
    out_dir: &Path,
    audio: &AudioMode,
) -> Result<RenderPlan> {
    if parts.len() < 2 {
        return Err(Error::Unsupported("concat needs at least two parts".into()));
    }
    let output = out_dir.join(format!("{name}.concat.mp4"));
    let mut args: Vec<OsString> = ["-v", "error", "-hide_banner", "-nostdin", "-y"]
        .into_iter()
        .map(OsString::from)
        .collect();
    for part in parts {
        args.push("-ss".into());
        args.push(secs(part.start_ms).into());
        args.push("-t".into());
        args.push(secs(part.duration_ms).into());
        args.push("-i".into());
        args.push(part.source.clone().into_os_string());
    }
    if let AudioMode::ReplaceAudio(audio_path) = &audio {
        args.push("-i".into());
        args.push(audio_path.clone().into_os_string());
    }
    // 원본마다 SAR이 달라 concat이 거부하므로 먼저 1로 맞춘다.
    let mut graph = String::new();
    for i in 0..parts.len() {
        let _ = write!(graph, "[{i}:v:0]setsar=1[s{i}];");
    }
    if *audio == AudioMode::PreserveAac {
        for i in 0..parts.len() {
            let _ = write!(graph, "[s{i}][{i}:a:0]");
        }
        let _ = write!(graph, "concat=n={}:v=1:a=1[v][a]", parts.len());
    } else {
        for i in 0..parts.len() {
            let _ = write!(graph, "[s{i}]");
        }
        let _ = write!(graph, "concat=n={}:v=1:a=0[v]", parts.len());
    }
    args.push("-filter_complex".into());
    args.push(graph.into());
    args.push("-map".into());
    args.push("[v]".into());
    if matches!(audio, AudioMode::PreserveAac) {
        args.push("-map".into());
        args.push("[a]".into());
    } else if let AudioMode::ReplaceAudio(_) = &audio {
        args.push("-map".into());
        args.push(format!("{}:a:0?", parts.len()).into());
    }
    for flag in [
        "-c:v",
        "libx264",
        // plan.rs와 같이 인코더 스레드를 고정해 PC 간 출력을 같게 한다.
        "-threads",
        "1",
        "-preset",
        "ultrafast",
        // plan.rs의 일반 recipe와 같은 고정 GOP. 다르면 scene 수가 달라져 비교가 왜곡된다.
        "-g",
        "30",
        "-keyint_min",
        "30",
        "-sc_threshold",
        "0",
        "-pix_fmt",
        "yuv420p",
    ] {
        args.push(flag.into());
    }
    match &audio {
        AudioMode::Strip => {
            args.push("-an".into());
        }
        AudioMode::PreserveAac => {
            for flag in ["-c:a", "aac", "-b:a", "128k"] {
                args.push(flag.into());
            }
        }
        AudioMode::ReplaceAudio(_) => {
            for flag in ["-c:a", "aac", "-b:a", "128k", "-shortest"] {
                args.push(flag.into());
            }
        }
    }
    args.push("-map_metadata".into());
    args.push("-1".into());
    args.push(output.clone().into_os_string());
    Ok(RenderPlan {
        args,
        output,
        sidecar_srt: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(source: &str, start_ms: u64, duration_ms: u64) -> ConcatPart {
        ConcatPart {
            source: source.into(),
            start_ms,
            duration_ms,
        }
    }

    #[test]
    fn concat_plan_trims_each_input_and_joins_in_order() {
        let parts = [part("a.mp4", 0, 10_000), part("b.mp4", 90_500, 60_000)];
        let plan = plan_concat(&parts, "intro_b", Path::new("out")).unwrap();
        let args: Vec<String> = plan
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let joined = args.join(" ");

        assert_eq!(plan.output, Path::new("out").join("intro_b.concat.mp4"));
        assert!(joined.contains("-ss 0.000 -t 10.000 -i a.mp4"));
        assert!(joined.contains("-ss 90.500 -t 60.000 -i b.mp4"));
        assert!(args.contains(
            &"[0:v:0]setsar=1[s0];[1:v:0]setsar=1[s1];[s0][s1]concat=n=2:v=1:a=0[v]".to_owned()
        ));
        assert!(plan.sidecar_srt.is_none());
    }

    #[test]
    fn concat_uses_same_fixed_gop_as_recipes() {
        // 인덱서는 keyframe 단위로 scene을 뽑으므로 일반 recipe와 GOP가 같아야 비교가 공정하다.
        let parts = [part("a.mp4", 0, 10_000), part("b.mp4", 0, 10_000)];
        let plan = plan_concat(&parts, "x", Path::new("out")).unwrap();
        let joined = plan
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            joined.contains("-g 30 -keyint_min 30 -sc_threshold 0"),
            "{joined}"
        );
    }

    #[test]
    fn concat_plan_supports_preserve_aac_and_replace_audio() {
        let parts = [part("a.mp4", 0, 10_000), part("b.mp4", 0, 10_000)];
        let p_aac =
            plan_concat_with_audio(&parts, "p_aac", Path::new("out"), &AudioMode::PreserveAac)
                .unwrap();
        let joined_aac = p_aac
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            joined_aac.contains("concat=n=2:v=1:a=1[v][a]"),
            "{joined_aac}"
        );
        assert!(joined_aac.contains("-c:a aac -b:a 128k"), "{joined_aac}");
        assert!(!joined_aac.contains("-an"), "{joined_aac}");

        let p_rep = plan_concat_with_audio(
            &parts,
            "p_rep",
            Path::new("out"),
            &AudioMode::ReplaceAudio(PathBuf::from("audio.aac")),
        )
        .unwrap();
        let joined_rep = p_rep
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(joined_rep.contains("-i audio.aac"), "{joined_rep}");
        assert!(joined_rep.contains("-map 2:a:0?"), "{joined_rep}");
        assert!(joined_rep.contains("-shortest"), "{joined_rep}");
    }

    #[test]
    fn concat_rejects_single_part() {
        assert!(plan_concat(&[part("a.mp4", 0, 1000)], "x", Path::new("out")).is_err());
    }
}
