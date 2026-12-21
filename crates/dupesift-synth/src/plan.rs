use std::ffi::OsString;
use std::path::{Path, PathBuf};

use dupesift_core::{Error, Result};

use crate::rng::SplitMix64;
use crate::transform::{AudioMode, Encode, Filter, Recipe};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarSrt {
    pub path: PathBuf,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderPlan {
    pub args: Vec<OsString>,
    pub output: PathBuf,
    pub sidecar_srt: Option<SidecarSrt>,
}

const WATERMARK_SALT: u64 = 0x7761_7465_726D_6B21;

const WATERMARK_W: u32 = 48;
const WATERMARK_H: u32 = 16;

#[allow(clippy::too_many_lines)]
pub fn plan(recipe: &Recipe, seed: u64, out_dir: &Path) -> Result<RenderPlan> {
    validate(recipe)?;

    let output = out_dir.join(output_file_name(recipe, seed));
    let sidecar_srt = recipe.subtitle.as_ref().map(|text| SidecarSrt {
        path: out_dir.join(format!("{}.{seed:016x}.srt", recipe.source_stem())),
        content: srt_cue(text),
    });

    let mut args: Vec<OsString> = Vec::new();
    push_all(
        &mut args,
        &[
            "-v",
            "error",
            "-hide_banner",
            "-nostdin",
            "-y",
            "-fflags",
            "+bitexact",
        ],
    );

    if let Some(clip) = &recipe.clip {
        push_all(&mut args, &["-ss"]);
        args.push(secs(clip.start_ms).into());
    }
    push_all(&mut args, &["-i"]);
    args.push(recipe.source.clone().into_os_string());

    if let Some(sidecar) = &sidecar_srt {
        push_all(&mut args, &["-i"]);
        args.push(sidecar.path.clone().into_os_string());
    }

    if let AudioMode::ReplaceAudio(audio_path) = &recipe.audio {
        push_all(&mut args, &["-i"]);
        args.push(audio_path.clone().into_os_string());
    }

    if let Some(clip) = &recipe.clip {
        push_all(&mut args, &["-t"]);
        args.push(secs(clip.duration_ms).into());
    }

    let audio_input_idx = if sidecar_srt.is_some() { "2" } else { "1" };
    match &recipe.audio {
        AudioMode::Strip => {
            if sidecar_srt.is_some() {
                push_all(&mut args, &["-map", "0:v:0", "-map", "1:0"]);
            }
        }
        AudioMode::PreserveAac => {
            if sidecar_srt.is_some() {
                push_all(
                    &mut args,
                    &["-map", "0:v:0", "-map", "0:a:0?", "-map", "1:0"],
                );
            } else {
                push_all(&mut args, &["-map", "0:v:0", "-map", "0:a:0?"]);
            }
        }
        AudioMode::ReplaceAudio(_) => {
            let audio_map = format!("{audio_input_idx}:a:0?");
            if sidecar_srt.is_some() {
                push_all(
                    &mut args,
                    &["-map", "0:v:0", "-map", &audio_map, "-map", "1:0"],
                );
            } else {
                push_all(&mut args, &["-map", "0:v:0", "-map", &audio_map]);
            }
        }
    }

    if !recipe.filters.is_empty() {
        push_all(&mut args, &["-vf"]);
        args.push(filtergraph(&recipe.filters, seed).into());
    }

    push_codec_args(&mut args, &recipe.encode, recipe.natural_gop)?;

    if sidecar_srt.is_some() {
        push_all(&mut args, &["-c:s"]);
        push_all(&mut args, &[recipe.container.subtitle_codec()]);
    }

    match &recipe.audio {
        AudioMode::Strip => {
            push_all(&mut args, &["-an", "-map_metadata", "-1", "-bitexact"]);
        }
        AudioMode::PreserveAac => {
            push_all(
                &mut args,
                &[
                    "-c:a",
                    "aac",
                    "-b:a",
                    "128k",
                    "-map_metadata",
                    "-1",
                    "-bitexact",
                ],
            );
        }
        AudioMode::ReplaceAudio(_) => {
            push_all(
                &mut args,
                &[
                    "-c:a",
                    "aac",
                    "-b:a",
                    "128k",
                    "-shortest",
                    "-map_metadata",
                    "-1",
                    "-bitexact",
                ],
            );
        }
    }

    args.push(output.clone().into_os_string());

    Ok(RenderPlan {
        args,
        output,
        sidecar_srt,
    })
}

fn validate(recipe: &Recipe) -> Result<()> {
    if matches!(recipe.encode, Encode::Copy) && !recipe.filters.is_empty() {
        return Err(Error::Unsupported(
            "stream-copy (remux) cannot apply video filters; re-encode instead".into(),
        ));
    }
    if let Encode::Reencode { codec, .. } = &recipe.encode
        && Encode::video_encoder(codec).is_none()
    {
        return Err(Error::Unsupported(format!(
            "no synthetic encoder wired for codec {}",
            codec.short_name()
        )));
    }
    for filter in &recipe.filters {
        if let Filter::TextOverlay { font_path } = filter
            && (!font_path.exists() || !font_path.is_file())
        {
            return Err(Error::Unsupported(format!(
                "font file not found or unreadable: {}",
                font_path.display()
            )));
        }
    }
    Ok(())
}

fn push_codec_args(args: &mut Vec<OsString>, encode: &Encode, natural_gop: bool) -> Result<()> {
    match encode {
        Encode::Copy => push_all(args, &["-c", "copy"]),
        Encode::Reencode {
            codec,
            bitrate_kbps,
        } => {
            let enc = Encode::video_encoder(codec).ok_or_else(|| {
                Error::Unsupported(format!("no encoder for codec {}", codec.short_name()))
            })?;
            push_all(args, &["-c:v", enc]);
            // 인코더 스레드 수가 CPU마다 달라지면 출력 바이트도 달라진다. PC 간 결과를 같게 하고
            // 테스트가 코어를 다 쓰지 않게 1로 고정한다.
            push_all(args, &["-threads", "1"]);
            if (enc == "libx264" || enc == "libx265") && natural_gop {
                // ultrafast는 장면 전환 키프레임을 끈다. 기본 GOP와 장면 전환 감지를 쓰는 프리셋으로 만든다.
                push_all(args, &["-preset", "fast"]);
            } else if enc == "libx264" || enc == "libx265" {
                push_all(args, &["-preset", "ultrafast"]);
                push_all(
                    args,
                    &["-g", "30", "-keyint_min", "30", "-sc_threshold", "0"],
                );
            }
            push_all(args, &["-pix_fmt", "yuv420p"]);
            if let Some(kbps) = bitrate_kbps {
                push_all(args, &["-b:v"]);
                args.push(format!("{kbps}k").into());
            }
        }
    }
    Ok(())
}

fn filtergraph(filters: &[Filter], seed: u64) -> String {
    filters
        .iter()
        .map(|f| filter_clause(f, seed))
        .collect::<Vec<_>>()
        .join(",")
}

fn filter_clause(filter: &Filter, seed: u64) -> String {
    match filter {
        Filter::Resize { width, height } => format!("scale={width}:{height}"),
        Filter::Watermark => {
            let (x, y) = watermark_pos(seed);
            format!("drawbox=x={x}:y={y}:w={WATERMARK_W}:h={WATERMARK_H}:color=white@0.6:t=fill")
        }
        Filter::Fps { fps_x1000 } => format!("fps={fps_x1000}/1000"),
        Filter::Brightness { delta_percent } => {
            let b = f64::from(*delta_percent) / 100.0;
            format!("eq=brightness={b:.2}")
        }
        Filter::Letterbox { bar_px } => {
            format!("scale=iw:ih-2*{bar_px},pad=iw:ih+2*{bar_px}:0:{bar_px}:color=black,setsar=1")
        }
        // H.264 4:2:0은 짝수 크기가 필요하다.
        Filter::Crop { percent } => {
            let keep = 100 - 2 * percent.min(&49);
            format!("crop=trunc(iw*{keep}/200)*2:trunc(ih*{keep}/200)*2")
        }
        Filter::AsymmetricCrop => "crop=trunc(iw*0.275)*2:trunc(ih*0.35)*2:0:ih-oh".to_owned(),
        Filter::Hflip => "hflip".to_owned(),
        Filter::Zoom { percent } => {
            format!(
                "scale=trunc(iw*{percent}/200)*2:trunc(ih*{percent}/200)*2,\
                 crop=trunc(in_w*100/{percent}/2)*2:trunc(in_h*100/{percent}/2)*2"
            )
        }
        Filter::ColorGrade => "eq=contrast=1.2:saturation=1.3,hue=h=15".to_owned(),
        Filter::TextOverlay { font_path } => {
            let escaped = font_path
                .to_string_lossy()
                .replace('\\', "/")
                .replace(':', "\\:");
            format!(
                "drawtext=fontfile='{escaped}':fontsize=28:fontcolor=white:\
                 box=1:boxcolor=black@0.5:boxborderw=10:x=(w-text_w)/2:y=h-th-20:\
                 text='dupesift hard edit line %{{eif\\:t/3\\:d}}'"
            )
        }
    }
}

fn watermark_pos(seed: u64) -> (u32, u32) {
    let mut rng = SplitMix64::new(seed ^ WATERMARK_SALT);
    let x = rng.below(256);
    let y = rng.below(128);
    (x, y)
}

fn output_file_name(recipe: &Recipe, seed: u64) -> String {
    format!(
        "{}.{}.{seed:016x}.{}",
        recipe.source_stem(),
        recipe_tag(recipe),
        recipe.container.extension()
    )
}

fn recipe_tag(recipe: &Recipe) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(clip) = &recipe.clip {
        parts.push(format!("clip{}-{}", clip.start_ms, clip.duration_ms));
    }
    for filter in &recipe.filters {
        parts.push(match filter {
            Filter::Resize { width, height } => format!("scale{width}x{height}"),
            Filter::Watermark => "wm".to_owned(),
            Filter::Fps { fps_x1000 } => format!("fps{fps_x1000}"),
            Filter::Brightness { delta_percent } => format!("bri{delta_percent}"),
            Filter::Letterbox { bar_px } => format!("letterbox{bar_px}"),
            Filter::Crop { percent } => format!("crop{percent}"),
            Filter::AsymmetricCrop => "asymcrop".to_owned(),
            Filter::Hflip => "hflip".to_owned(),
            Filter::Zoom { percent } => format!("zoom{percent}"),
            Filter::ColorGrade => "grade".to_owned(),
            Filter::TextOverlay { .. } => "text".to_owned(),
        });
    }
    if recipe.subtitle.is_some() {
        parts.push("sub".to_owned());
    }
    match &recipe.audio {
        AudioMode::Strip => {}
        AudioMode::PreserveAac => parts.push("aac".to_owned()),
        AudioMode::ReplaceAudio(p) => {
            let stem = p.file_stem().unwrap_or_default().to_string_lossy();
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            std::hash::Hash::hash(&stem, &mut hasher);
            let h = std::hash::Hasher::finish(&hasher);
            parts.push(format!("dub{:04x}", (h & 0xffff) as u16));
        }
    }
    if recipe.natural_gop {
        parts.push("gopnat".to_owned());
    }
    match &recipe.encode {
        Encode::Copy => parts.push("remux".to_owned()),
        Encode::Reencode {
            codec,
            bitrate_kbps,
        } => {
            parts.push(codec.short_name().to_owned());
            if let Some(kbps) = bitrate_kbps {
                parts.push(format!("{kbps}k"));
            }
        }
    }
    if parts.is_empty() {
        "passthrough".to_owned()
    } else {
        parts.join("_")
    }
}

fn srt_cue(text: &str) -> String {
    format!("1\n00:00:00,000 --> 00:00:01,000\n{text}\n")
}

pub(crate) fn secs(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

fn push_all(args: &mut Vec<OsString>, flags: &[&str]) {
    for flag in flags {
        args.push((*flag).into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dupesift_core::types::Codec;

    #[test]
    fn watermark_stays_within_320x180_frame() {
        for seed in 0..2000 {
            let (x, y) = watermark_pos(seed);
            assert!(x + WATERMARK_W <= 320, "x={x}");
            assert!(y + WATERMARK_H <= 180, "y={y}");
        }
    }

    #[test]
    fn secs_pads_milliseconds() {
        assert_eq!(secs(0), "0.000");
        assert_eq!(secs(1500), "1.500");
        assert_eq!(secs(60_007), "60.007");
    }

    #[test]
    fn srt_cue_is_one_second_subrip() {
        assert_eq!(srt_cue("hi"), "1\n00:00:00,000 --> 00:00:01,000\nhi\n");
    }

    #[test]
    fn letterbox_clause_scales_the_whole_picture_then_pads_bars() {
        assert_eq!(
            filter_clause(&Filter::Letterbox { bar_px: 60 }, 0),
            "scale=iw:ih-2*60,pad=iw:ih+2*60:0:60:color=black,setsar=1"
        );
    }

    #[test]
    fn crop_clause_keeps_the_centre_at_even_size() {
        assert_eq!(
            filter_clause(&Filter::Crop { percent: 10 }, 0),
            "crop=trunc(iw*80/200)*2:trunc(ih*80/200)*2"
        );
    }

    #[test]
    fn letterbox_tag_names_bar_height() {
        let recipe = Recipe::reencode("source.mp4", Codec::H264)
            .with_filter(Filter::Letterbox { bar_px: 60 });
        assert_eq!(recipe_tag(&recipe), "letterbox60_h264");
    }

    #[test]
    fn hard_filter_clauses() {
        assert_eq!(
            filter_clause(&Filter::AsymmetricCrop, 0),
            "crop=trunc(iw*0.275)*2:trunc(ih*0.35)*2:0:ih-oh"
        );
        assert_eq!(filter_clause(&Filter::Hflip, 0), "hflip");
        assert_eq!(
            filter_clause(&Filter::Zoom { percent: 115 }, 0),
            "scale=trunc(iw*115/200)*2:trunc(ih*115/200)*2,crop=trunc(in_w*100/115/2)*2:trunc(in_h*100/115/2)*2"
        );
        assert_eq!(
            filter_clause(&Filter::ColorGrade, 0),
            "eq=contrast=1.2:saturation=1.3,hue=h=15"
        );
        let font = PathBuf::from("C:/Windows/Fonts/arial.ttf");
        let tc = filter_clause(&Filter::TextOverlay { font_path: font }, 0);
        assert!(tc.starts_with("drawtext=fontfile='C\\:/Windows/Fonts/arial.ttf':"));
        assert!(tc.contains("box=1:boxcolor=black@0.5"));
        assert!(tc.contains("dupesift hard edit line"));
    }

    #[test]
    fn hard_filter_tags_and_combinations() {
        let hflip = Recipe::reencode("source.mp4", Codec::H264).with_filter(Filter::Hflip);
        assert_eq!(recipe_tag(&hflip), "hflip_h264");

        let zoom =
            Recipe::reencode("source.mp4", Codec::H264).with_filter(Filter::Zoom { percent: 115 });
        assert_eq!(recipe_tag(&zoom), "zoom115_h264");

        let grade = Recipe::reencode("source.mp4", Codec::H264).with_filter(Filter::ColorGrade);
        assert_eq!(recipe_tag(&grade), "grade_h264");

        let text = Recipe::reencode("source.mp4", Codec::H264).with_filter(Filter::TextOverlay {
            font_path: PathBuf::from("font.ttf"),
        });
        assert_eq!(recipe_tag(&text), "text_h264");

        let combo1 = Recipe::reencode("source.mp4", Codec::H264)
            .with_filter(Filter::Hflip)
            .with_filter(Filter::Crop { percent: 10 });
        assert_eq!(recipe_tag(&combo1), "hflip_crop10_h264");

        let combo2 = Recipe::reencode("source.mp4", Codec::H264)
            .with_filter(Filter::Zoom { percent: 115 })
            .with_filter(Filter::ColorGrade);
        assert_eq!(recipe_tag(&combo2), "zoom115_grade_h264");
    }
}
