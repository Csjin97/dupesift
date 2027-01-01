use crate::container_math::{compute_bitrate_bps, ticks_to_ms};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

use dupesift_core::types::{Codec, Resolution, VideoDuration};
use dupesift_core::{Error, Result};

use crate::probe::{ContainerKind, VideoMetadata, fps_to_x1000, no_video_track};

pub fn probe_mkv(path: &Path, container: ContainerKind) -> Result<VideoMetadata> {
    probe_mkv_with_audio_hint(path, container).map(|(metadata, _)| metadata)
}

pub(crate) fn probe_mkv_with_audio_hint(
    path: &Path,
    container: ContainerKind,
) -> Result<(VideoMetadata, bool)> {
    let file = File::open(path)?;
    let file_size_bytes = file.metadata()?.len();
    let reader = BufReader::with_capacity(crate::bounded::READ_BUF_CAPACITY, file);

    probe_mkv_reader(reader, container, file_size_bytes)
}

fn probe_mkv_reader<R: Read + Seek>(
    mut reader: R,
    container: ContainerKind,
    file_size_bytes: u64,
) -> Result<(VideoMetadata, bool)> {
    let mkv = matroska_demuxer::MatroskaFile::open(&mut reader)
        .map_err(|e| Error::Parse(format!("matroska: {e}")))?;

    let info = mkv.info();
    let timestamp_scale = info.timestamp_scale().get();
    let duration_ms = info
        .duration()
        .and_then(|d| ticks_to_ms(d, timestamp_scale));

    let (track_index, video) = mkv
        .tracks()
        .iter()
        .enumerate()
        .find(|(_, t)| matches!(t.track_type(), matroska_demuxer::TrackType::Video))
        .ok_or_else(|| no_video_track("mkv"))?;

    let codec = codec_from_codec_id(video.codec_id())?;
    let resolution = resolution_from_track(video)?;
    let fps_x1000 = video.default_duration().and_then(|ns_per_frame| {
        #[allow(clippy::cast_precision_loss)]
        let ns = ns_per_frame.get() as f64;
        fps_to_x1000(1_000_000_000.0 / ns)
    });
    let bitrate_bps = compute_bitrate_bps(duration_ms, file_size_bytes);
    let video_only = mkv.tracks().iter().all(|track| {
        matches!(
            track.track_type(),
            matroska_demuxer::TrackType::Video | matroska_demuxer::TrackType::Subtitle
        )
    });
    let hevc_10bit_420 = codec == Codec::H265
        && video
            .codec_private()
            .and_then(|bytes| crate::hevc::parse_hvcc(bytes).ok())
            .is_some_and(|config| config.sps.is_10bit_420);
    drop(mkv);
    if has_projection_roll(&mut reader, file_size_bytes, track_index)? {
        return Err(Error::Unsupported(
            "mkv: video projection roll requires ffmpeg metadata and decode".into(),
        ));
    }

    let metadata = VideoMetadata {
        container,
        codec,
        resolution,
        duration: duration_ms.map(VideoDuration::from_millis),
        fps_x1000,
        has_b_frames: None,
        bitrate_bps,
        encoder_tags: None,
        display_rotation_degrees: None,
        hevc_10bit_420,
    };
    Ok((metadata, video_only))
}

// matroska-demuxer does not expose ProjectionPoseRoll. Visit only the first
// video track's metadata and seek over unrelated payloads, including clusters.
fn has_projection_roll(
    reader: &mut (impl Read + Seek),
    size: u64,
    track_index: usize,
) -> Result<bool> {
    read_projection_roll(reader, size, track_index)
        .map_err(|error| Error::Parse(format!("mkv: cannot read projection metadata: {error}")))
}

fn read_projection_roll(
    reader: &mut (impl Read + Seek),
    size: u64,
    track_index: usize,
) -> Result<bool> {
    let mut range = 0..size;
    for (id, index) in [
        (0x1853_8067, 0),    // Segment
        (0x1654_ae6b, 0),    // Tracks
        (0xae, track_index), // TrackEntry
        (0xe0, 0),           // Video
        (0x7670, 0),         // Projection
        (0x7675, 0),         // ProjectionPoseRoll
    ] {
        let Some(child) = find_child(reader, range, id, index)? else {
            return Ok(false);
        };
        range = child;
    }
    let mut bytes = [0u8; 8];
    match range.end - range.start {
        4 => {
            let mut bytes = [0u8; 4];
            reader.read_exact(&mut bytes)?;
            Ok(f32::from_be_bytes(bytes) != 0.0)
        }
        8 => {
            reader.read_exact(&mut bytes)?;
            Ok(f64::from_be_bytes(bytes) != 0.0)
        }
        0 => Ok(false),
        _ => Err(Error::Parse("mkv: invalid projection roll size".into())),
    }
}

fn find_child(
    reader: &mut (impl Read + Seek),
    parent: Range<u64>,
    target: u64,
    mut index: usize,
) -> Result<Option<Range<u64>>> {
    let mut pos = parent.start;
    while pos < parent.end {
        reader.seek(SeekFrom::Start(pos))?;
        let (id, _) = read_vint(reader, true)?;
        let (size, unknown) = read_vint(reader, false)?;
        let start = reader.stream_position()?;
        let end = if unknown {
            parent.end
        } else {
            start.saturating_add(size)
        };
        if start > end || end > parent.end {
            return Err(Error::Parse("mkv: element exceeds parent".into()));
        }
        if id == target {
            if index == 0 {
                return Ok(Some(start..end));
            }
            index -= 1;
        }
        if unknown && id != target {
            return Err(Error::Unsupported("mkv: indeterminate sibling size".into()));
        }
        pos = end;
    }
    Ok(None)
}

fn read_vint(reader: &mut impl Read, is_id: bool) -> Result<(u64, bool)> {
    let mut first = [0u8];
    reader.read_exact(&mut first)?;
    let width = first[0].leading_zeros() as usize + 1;
    if width > 8 || (is_id && width > 4) {
        return Err(Error::Parse("mkv: invalid element header".into()));
    }
    let mut bytes = [0u8; 8];
    bytes[8 - width] = if is_id {
        first[0]
    } else {
        first[0] ^ (1 << (8 - width))
    };
    reader.read_exact(&mut bytes[9 - width..])?;
    let value = u64::from_be_bytes(bytes);
    Ok((value, !is_id && value == (1u64 << (7 * width)) - 1))
}

fn codec_from_codec_id(id: &str) -> Result<Codec> {
    Ok(match id {
        "V_MPEG4/ISO/AVC" => Codec::H264,
        "V_MPEGH/ISO/HEVC" => Codec::H265,
        "V_AV1" => Codec::Av1,
        "V_VP9" => Codec::Vp9,
        "V_VP8" => Codec::Other("vp8".into()),
        "V_MPEG2" => Codec::Mpeg2,
        other if other.starts_with("V_") => {
            Codec::Other(other.trim_start_matches("V_").to_ascii_lowercase())
        }
        other => {
            return Err(Error::Parse(format!(
                "mkv: track CodecID `{other}` is not a video codec"
            )));
        }
    })
}

fn resolution_from_track(track: &matroska_demuxer::TrackEntry) -> Result<Resolution> {
    let video = track
        .video()
        .ok_or_else(|| Error::Parse("mkv: video track lacks Video element".into()))?;
    let width = u32::try_from(video.pixel_width().get())
        .map_err(|_| Error::Parse("mkv: PixelWidth exceeds u32 range".into()))?;
    let height = u32::try_from(video.pixel_height().get())
        .map_err(|_| Error::Parse("mkv: PixelHeight exceeds u32 range".into()))?;
    Ok(Resolution::new(width, height))
}

pub(crate) const MAX_REPRESENTABLE_MS_F64: f64 = 9_223_372_036_854_775_808.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_tracks_allows_ffprobe_fallback() {
        // Unknown-sized Segment and Tracks, followed by an incomplete element ID.
        let data = [
            0x18, 0x53, 0x80, 0x67, 0xff, 0x16, 0x54, 0xae, 0x6b, 0xff, 0x40,
        ];
        let mut input = std::io::Cursor::new(data);
        let error = has_projection_roll(&mut input, data.len() as u64, 0).unwrap_err();
        assert!(crate::fallback::should_probe_fallback(&error));
    }

    #[test]
    fn ticks_to_ms_handles_standard_timestamp_scale() {
        assert_eq!(ticks_to_ms(1000.0, 1_000_000), Some(1000));
        assert_eq!(ticks_to_ms(0.0, 1_000_000), Some(0));
    }

    #[test]
    fn ticks_to_ms_rejects_invalid_inputs() {
        assert_eq!(ticks_to_ms(f64::NAN, 1_000_000), None);
        assert_eq!(ticks_to_ms(-1.0, 1_000_000), None);
    }

    #[test]
    fn codec_id_mapping_covers_known_video_codecs() {
        assert_eq!(codec_from_codec_id("V_MPEG4/ISO/AVC").unwrap(), Codec::H264);
        assert_eq!(
            codec_from_codec_id("V_MPEGH/ISO/HEVC").unwrap(),
            Codec::H265
        );
        assert_eq!(codec_from_codec_id("V_AV1").unwrap(), Codec::Av1);
        assert_eq!(codec_from_codec_id("V_VP9").unwrap(), Codec::Vp9);
        assert_eq!(codec_from_codec_id("V_MPEG2").unwrap(), Codec::Mpeg2);
    }

    #[test]
    fn codec_id_unknown_video_prefix_maps_to_other() {
        assert_eq!(
            codec_from_codec_id("V_PRORES").unwrap(),
            Codec::Other("prores".into())
        );
    }

    #[test]
    fn codec_id_audio_prefix_is_rejected() {
        let err = codec_from_codec_id("A_AAC").expect_err("audio track must not be accepted here");
        assert!(matches!(err, Error::Parse(_)));
    }
}
