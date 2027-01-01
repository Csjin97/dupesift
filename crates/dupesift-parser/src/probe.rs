use std::path::Path;

use dupesift_core::types::{Codec, Resolution, VideoDuration};
use dupesift_core::{Error, Result};

use crate::cancel::Cancel;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ContainerKind {
    Mp4,
    Mov,
    ThreeGp,
    Mkv,
    WebM,
    UnsupportedFastPath(String),
}

impl ContainerKind {
    #[must_use]
    pub fn short_name(&self) -> &str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
            Self::ThreeGp => "3gp",
            Self::Mkv => "mkv",
            Self::WebM => "webm",
            Self::UnsupportedFastPath(s) => s.as_str(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoMetadata {
    pub container: ContainerKind,
    pub codec: Codec,
    pub resolution: Resolution,
    pub duration: Option<VideoDuration>,
    pub fps_x1000: Option<u32>,
    pub has_b_frames: Option<bool>,
    pub bitrate_bps: Option<u64>,
    pub encoder_tags: Option<String>,
    /// Display rotation from the Display Matrix side data (or the `rotate` tag), as ffprobe reports it, normalized to 0..=359 degrees.
    pub display_rotation_degrees: Option<i16>,
    /// Positive evidence from HEVC SPS or an existing ffprobe stream description.
    pub hevc_10bit_420: bool,
}

impl VideoMetadata {
    #[must_use]
    pub fn decode_surface(&self) -> crate::fallback::DecodeSurface {
        use crate::fallback::DecodeSurface;
        if self.display_rotation_degrees.is_some() {
            DecodeSurface::Automatic
        } else if cfg!(windows) && self.codec == Codec::H265 && self.hevc_10bit_420 {
            DecodeSurface::P010
        } else {
            DecodeSurface::Nv12
        }
    }
}

#[must_use]
pub fn container_kind_from_path(path: &Path) -> ContainerKind {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("mp4" | "m4v") => ContainerKind::Mp4,
        Some("mov") => ContainerKind::Mov,
        Some("3gp") => ContainerKind::ThreeGp,
        Some("mkv") => ContainerKind::Mkv,
        Some("webm") => ContainerKind::WebM,
        Some(other) => ContainerKind::UnsupportedFastPath(other.to_owned()),
        None => ContainerKind::UnsupportedFastPath(String::new()),
    }
}

pub fn probe<P: AsRef<Path>>(path: P) -> Result<VideoMetadata> {
    probe_cancellable(path, Cancel::default())
}

pub fn probe_cancellable<P: AsRef<Path>>(path: P, cancel: Cancel<'_>) -> Result<VideoMetadata> {
    probe_cancellable_with_audio_hint(path.as_ref(), cancel).map(|(metadata, _)| metadata)
}

pub(crate) fn probe_cancellable_with_audio_hint(
    path: &Path,
    cancel: Cancel<'_>,
) -> Result<(VideoMetadata, bool)> {
    let kind = container_kind_from_path(path);
    match kind {
        ContainerKind::Mp4 | ContainerKind::Mov | ContainerKind::ThreeGp => {
            crate::mp4::probe_mp4_with_audio_hint(path, kind, cancel)
        }
        ContainerKind::Mkv | ContainerKind::WebM => {
            crate::mkv::probe_mkv_with_audio_hint(path, kind)
        }
        ContainerKind::UnsupportedFastPath(ext) => Err(Error::Unsupported(format!(
            "no fast-path parser for extension `{ext}`"
        ))),
    }
}

pub(crate) fn no_video_track(container: &str) -> Error {
    Error::Parse(format!("{container}: no video track found"))
}

#[must_use]
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
pub(crate) fn fps_to_x1000(fps_hz: f64) -> Option<u32> {
    if !fps_hz.is_finite() || fps_hz <= 0.0 {
        return None;
    }
    let scaled = (fps_hz * 1000.0).round();
    if scaled <= 0.0 || scaled > f64::from(u32::MAX) {
        return None;
    }
    Some(scaled as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_x1000_handles_common_rates() {
        assert_eq!(fps_to_x1000(24.0), Some(24_000));
        assert_eq!(fps_to_x1000(29.97), Some(29_970));
        assert_eq!(fps_to_x1000(60.0), Some(60_000));
    }

    #[test]
    fn fps_x1000_rejects_invalid_inputs() {
        assert_eq!(fps_to_x1000(0.0), None);
        assert_eq!(fps_to_x1000(-30.0), None);
        assert_eq!(fps_to_x1000(f64::NAN), None);
        assert_eq!(fps_to_x1000(f64::INFINITY), None);
    }

    #[test]
    fn container_kind_routes_extensions() {
        assert_eq!(
            container_kind_from_path(Path::new("/x/a.MP4")),
            ContainerKind::Mp4
        );
        assert_eq!(
            container_kind_from_path(Path::new("clip.mkv")),
            ContainerKind::Mkv
        );
        assert_eq!(
            container_kind_from_path(Path::new("clip.WebM")),
            ContainerKind::WebM
        );
        assert_eq!(
            container_kind_from_path(Path::new("clip.avi")),
            ContainerKind::UnsupportedFastPath("avi".into()),
        );
        assert_eq!(
            container_kind_from_path(Path::new("noext")),
            ContainerKind::UnsupportedFastPath(String::new()),
        );
    }

    #[test]
    fn container_kind_short_names() {
        assert_eq!(ContainerKind::Mp4.short_name(), "mp4");
        assert_eq!(ContainerKind::Mkv.short_name(), "mkv");
        assert_eq!(ContainerKind::WebM.short_name(), "webm");
        assert_eq!(
            ContainerKind::UnsupportedFastPath("avi".into()).short_name(),
            "avi"
        );
    }

    #[test]
    fn no_video_track_renders_container_label() {
        match no_video_track("mp4") {
            Error::Parse(msg) => assert!(msg.starts_with("mp4: "), "got: {msg}"),
            other => panic!("expected Parse, got {other:?}"),
        }
    }
}
