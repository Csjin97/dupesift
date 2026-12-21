use std::path::PathBuf;

use dupesift_core::types::Codec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    Mp4,
    Mkv,
    WebM,
    Mpeg,
}

impl Container {
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Container::Mp4 => "mp4",
            Container::Mkv => "mkv",
            Container::WebM => "webm",
            Container::Mpeg => "mpg",
        }
    }

    #[must_use]
    pub fn for_codec(codec: &Codec) -> Self {
        match codec {
            Codec::H264 | Codec::H265 | Codec::Av1 => Container::Mp4,
            Codec::Vp9 => Container::WebM,
            Codec::Mpeg2 => Container::Mpeg,
            Codec::Other(_) => Container::Mkv,
        }
    }

    #[must_use]
    pub fn subtitle_codec(self) -> &'static str {
        match self {
            Container::Mp4 => "mov_text",
            Container::Mkv | Container::WebM | Container::Mpeg => "srt",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filter {
    Resize {
        width: u32,
        height: u32,
    },
    Watermark,
    Fps {
        fps_x1000: u32,
    },
    Brightness {
        delta_percent: i32,
    },
    /// 전체 화면을 띠 사이 높이로 축소하고 상하 검은 띠를 채운다. 출력 크기는 유지하며 내용을 가리지 않는다.
    Letterbox {
        bar_px: u32,
    },
    /// 네 변을 각각 `percent`%씩 잘라 낸다. 화면 크기가 그만큼 작아지고 다시 늘리지 않는다.
    Crop {
        percent: u32,
    },
    /// Retain the lower left 55% of width and 70% of height.
    AsymmetricCrop,
    /// 좌우 반전(거울상).
    Hflip,
    /// 확대 후 원본 크기로 가운데 잘라 내기.
    Zoom {
        percent: u32,
    },
    /// 결정적 색보정(대비·채도·색상 이동).
    ColorGrade,
    /// 하단 자막 오버레이.
    TextOverlay {
        font_path: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Encode {
    Copy,
    Reencode {
        codec: Codec,
        bitrate_kbps: Option<u32>,
    },
}

impl Encode {
    #[must_use]
    pub fn video_encoder(codec: &Codec) -> Option<&'static str> {
        match codec {
            Codec::H264 => Some("libx264"),
            Codec::H265 => Some("libx265"),
            Codec::Av1 => Some("libaom-av1"),
            Codec::Vp9 => Some("libvpx-vp9"),
            Codec::Mpeg2 => Some("mpeg2video"),
            Codec::Other(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AudioMode {
    #[default]
    Strip,
    PreserveAac,
    ReplaceAudio(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clip {
    pub start_ms: u64,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    pub source: PathBuf,
    pub clip: Option<Clip>,
    pub filters: Vec<Filter>,
    pub subtitle: Option<String>,
    pub encode: Encode,
    pub container: Container,
    /// 인코더 기본 GOP(장면 전환 키프레임·불규칙 간격)를 쓴다. 꺼져 있으면 x264·x265를 30프레임 고정
    /// GOP로 만든다. 실제 영상처럼 인코더마다 키프레임 위치가 달라지는 경우를 평가할 때 켠다.
    pub natural_gop: bool,
    pub audio: AudioMode,
}

impl Recipe {
    #[must_use]
    pub fn reencode(source: impl Into<PathBuf>, codec: Codec) -> Self {
        let container = Container::for_codec(&codec);
        Self {
            source: source.into(),
            clip: None,
            filters: Vec::new(),
            subtitle: None,
            encode: Encode::Reencode {
                codec,
                bitrate_kbps: None,
            },
            container,
            natural_gop: false,
            audio: AudioMode::Strip,
        }
    }

    #[must_use]
    pub fn remux(source: impl Into<PathBuf>, container: Container) -> Self {
        Self {
            source: source.into(),
            clip: None,
            filters: Vec::new(),
            subtitle: None,
            encode: Encode::Copy,
            container,
            natural_gop: false,
            audio: AudioMode::Strip,
        }
    }

    #[must_use]
    pub fn with_clip(mut self, start_ms: u64, duration_ms: u64) -> Self {
        self.clip = Some(Clip {
            start_ms,
            duration_ms,
        });
        self
    }

    #[must_use]
    pub fn with_filter(mut self, filter: Filter) -> Self {
        self.filters.push(filter);
        self
    }

    #[must_use]
    pub fn with_bitrate(mut self, kbps: u32) -> Self {
        if let Encode::Reencode { bitrate_kbps, .. } = &mut self.encode {
            *bitrate_kbps = Some(kbps);
        }
        self
    }

    #[must_use]
    pub fn with_natural_gop(mut self) -> Self {
        self.natural_gop = true;
        self
    }

    #[must_use]
    pub fn with_subtitle(mut self, text: impl Into<String>) -> Self {
        self.subtitle = Some(text.into());
        self
    }

    #[must_use]
    pub fn with_audio(mut self, audio: AudioMode) -> Self {
        self.audio = audio;
        self
    }

    #[must_use]
    pub fn with_preserve_aac(self) -> Self {
        self.with_audio(AudioMode::PreserveAac)
    }

    #[must_use]
    pub fn with_replace_audio(self, audio: impl Into<PathBuf>) -> Self {
        self.with_audio(AudioMode::ReplaceAudio(audio.into()))
    }

    #[must_use]
    pub fn source_stem(&self) -> &str {
        self.source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("video")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_for_codec_matches_natural_mux() {
        assert_eq!(Container::for_codec(&Codec::H264), Container::Mp4);
        assert_eq!(Container::for_codec(&Codec::H265), Container::Mp4);
        assert_eq!(Container::for_codec(&Codec::Av1), Container::Mp4);
        assert_eq!(Container::for_codec(&Codec::Vp9), Container::WebM);
        assert_eq!(Container::for_codec(&Codec::Mpeg2), Container::Mpeg);
        assert_eq!(
            Container::for_codec(&Codec::Other("prores".into())),
            Container::Mkv
        );
    }

    #[test]
    fn encoder_names_cover_known_codecs_and_reject_other() {
        assert_eq!(Encode::video_encoder(&Codec::H264), Some("libx264"));
        assert_eq!(Encode::video_encoder(&Codec::H265), Some("libx265"));
        assert_eq!(Encode::video_encoder(&Codec::Av1), Some("libaom-av1"));
        assert_eq!(Encode::video_encoder(&Codec::Vp9), Some("libvpx-vp9"));
        assert_eq!(Encode::video_encoder(&Codec::Mpeg2), Some("mpeg2video"));
        assert_eq!(Encode::video_encoder(&Codec::Other("x".into())), None);
    }

    #[test]
    fn builder_composes_fields() {
        let r = Recipe::reencode("/src/long.mp4", Codec::H264)
            .with_clip(1000, 2000)
            .with_filter(Filter::Resize {
                width: 160,
                height: 90,
            })
            .with_bitrate(500)
            .with_subtitle("hi");
        assert_eq!(
            r.clip,
            Some(Clip {
                start_ms: 1000,
                duration_ms: 2000
            })
        );
        assert_eq!(r.filters.len(), 1);
        assert_eq!(r.subtitle.as_deref(), Some("hi"));
        assert_eq!(r.source_stem(), "long");
        assert!(matches!(
            r.encode,
            Encode::Reencode {
                bitrate_kbps: Some(500),
                ..
            }
        ));
    }

    #[test]
    fn with_bitrate_is_a_noop_on_copy() {
        let r = Recipe::remux("/src/a.mp4", Container::Mkv).with_bitrate(800);
        assert_eq!(r.encode, Encode::Copy);
    }
}
