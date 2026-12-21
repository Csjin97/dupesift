use crate::container_math::compute_bitrate_bps;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use dupesift_core::types::{Codec, Resolution, VideoDuration};
use dupesift_core::{Error, Result};

use crate::cancel::{Cancel, CancelRead};
use crate::probe::{ContainerKind, VideoMetadata, fps_to_x1000, no_video_track};

pub fn read_mp4_tolerant(path: &Path) -> Result<mp4parse::MediaContext> {
    read_mp4_tolerant_cancellable_with_len(path, Cancel::default()).map(|(context, ..)| context)
}

#[cfg(test)]
fn read_mp4_tolerant_cancellable(
    path: &Path,
    cancel: Cancel<'_>,
) -> Result<mp4parse::MediaContext> {
    read_mp4_tolerant_cancellable_with_len(path, cancel).map(|(context, ..)| context)
}

pub(crate) fn read_mp4_tolerant_cancellable_with_len(
    path: &Path,
    cancel: Cancel<'_>,
) -> Result<(mp4parse::MediaContext, u64, bool)> {
    let file = File::open(path)?;
    let file_size_bytes = file.metadata()?.len();
    read_mp4_tolerant_from(path, file, file_size_bytes, cancel)
}

fn read_mp4_tolerant_from<R: Read + Seek>(
    path: &Path,
    mut file: R,
    file_size_bytes: u64,
    cancel: Cancel<'_>,
) -> Result<(mp4parse::MediaContext, u64, bool)> {

    if cancel.fired() {
        return Err(Error::Cancelled);
    }
    match parse_mp4_headers_only(&mut file, file_size_bytes) {
        Ok(HeaderParse::Parsed(context, color)) => return Ok((*context, file_size_bytes, color)),

        Ok(HeaderParse::Rejected(err)) => return Err(Error::Parse(format!("mp4parse: {err}"))),
        Ok(HeaderParse::Unavailable) | Err(_) if file_size_bytes > FULL_READ_FALLBACK_MAX_BYTES => {
            return Err(Error::Parse(
                "mp4: headers not collectable (fragmented or truncated); skipping whole-file parse \
                 of a large file"
                    .into(),
            ));
        }
        Ok(HeaderParse::Unavailable) | Err(_) => {}
    }
    if cancel.fired() {
        return Err(Error::Cancelled);
    }
    file.seek(SeekFrom::Start(0))?;
    let orig = match mp4parse::read_mp4(&mut BufReader::with_capacity(
        crate::bounded::READ_BUF_CAPACITY,
        CancelRead::new(file, cancel),
    )) {
        Ok(context) => return Ok((context, file_size_bytes, false)),
        Err(e) => e,
    };
    if cancel.fired() {
        return Err(Error::Cancelled);
    }
    if let Some(boundary) = recognized_top_level_boundary(path)? {
        let mut capped = BufReader::with_capacity(
            crate::bounded::READ_BUF_CAPACITY,
            CancelRead::new(File::open(path)?, cancel),
        )
        .take(boundary);
        if let Ok(context) = mp4parse::read_mp4(&mut capped) {
            return Ok((context, file_size_bytes, false));
        }
        if cancel.fired() {
            return Err(Error::Cancelled);
        }
    }
    Err(Error::Parse(format!("mp4parse: {orig}")))
}

fn recognized_top_level_boundary(path: &Path) -> Result<Option<u64>> {
    let mut file = File::open(path)?;
    let file_size = file.metadata()?.len();
    let mut box_start: u64 = 0;
    loop {
        file.seek(SeekFrom::Start(box_start))?;
        let mut header = [0u8; 8];
        if file.read_exact(&mut header).is_err() {
            return Ok(None);
        }
        let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let (header_len, declared_total): (u64, u64) = match size32 {
            1 => {
                let mut ext = [0u8; 8];
                if file.read_exact(&mut ext).is_err() {
                    return Ok(None);
                }
                (16, u64::from_be_bytes(ext))
            }
            0 => return Ok(None),
            n => (8, u64::from(n)),
        };
        if declared_total < header_len {
            return Ok(None);
        }
        if box_start.saturating_add(declared_total) > file_size {
            return Ok(if box_start > 0 { Some(box_start) } else { None });
        }
        box_start = box_start.saturating_add(declared_total);
    }
}

const MP4_HEADER_CAP_BYTES: u64 = 128 * 1024 * 1024;

pub(crate) fn collect_mp4_headers<R: Read + Seek>(
    reader: &mut R,
    file_size: u64,
    cap: u64,
) -> Result<Option<Vec<u8>>> {
    let mut headers = Vec::new();
    let mut box_start = 0u64;
    while box_start < file_size {
        reader.seek(SeekFrom::Start(box_start))?;
        let mut header = [0u8; 8];
        if reader.read_exact(&mut header).is_err() {
            return Ok(None);
        }
        let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let kind = [header[4], header[5], header[6], header[7]];
        let (header_len, total) = match size32 {
            1 => {
                let mut ext = [0u8; 8];
                if reader.read_exact(&mut ext).is_err() {
                    return Ok(None);
                }
                (16, u64::from_be_bytes(ext))
            }
            0 => (8, file_size - box_start),
            n => (8, u64::from(n)),
        };
        let Some(box_end) = box_start.checked_add(total) else {
            return Ok(None);
        };
        if total < header_len || box_end > file_size {
            return Ok(None);
        }
        match &kind {
            b"mdat" => {}
            b"moof" => return Ok(None),
            _ => {
                if (headers.len() as u64).saturating_add(total) > cap {
                    return Ok(None);
                }
                let Ok(len) = usize::try_from(total) else {
                    return Ok(None);
                };
                reader.seek(SeekFrom::Start(box_start))?;
                let start = headers.len();
                headers.resize(start + len, 0);
                reader.read_exact(&mut headers[start..])?;
            }
        }
        box_start = box_end;
    }
    Ok(Some(headers))
}

const FULL_READ_FALLBACK_MAX_BYTES: u64 = 256 * 1024 * 1024;

enum HeaderParse {
    Parsed(Box<mp4parse::MediaContext>, bool),

    Rejected(mp4parse::Error),

    Unavailable,
}

fn parse_mp4_headers_only<R: Read + Seek>(reader: &mut R, file_size: u64) -> Result<HeaderParse> {
    let Some(headers) = collect_mp4_headers(reader, file_size, MP4_HEADER_CAP_BYTES)? else {
        return Ok(HeaderParse::Unavailable);
    };
    Ok(
        match mp4parse::read_mp4(&mut std::io::Cursor::new(&headers)) {
            Ok(context) => HeaderParse::Parsed(Box::new(context), has_video_color(&headers)),
            Err(err) => HeaderParse::Rejected(err),
        },
    )
}

fn has_video_color(headers: &[u8]) -> bool {
    let Some(moov) = find_box(headers, *b"moov") else {
        return false;
    };
    for (kind, track) in iso_boxes(moov) {
        if kind != *b"trak" {
            continue;
        }
        let Some(media) = find_box(track, *b"mdia") else {
            continue;
        };
        if find_box(media, *b"hdlr").and_then(|h| h.get(8..12)) != Some(b"vide") {
            continue;
        }
        return find_box(media, *b"minf")
            .and_then(|b| find_box(b, *b"stbl"))
            .and_then(|b| find_box(b, *b"stsd"))
            .and_then(|b| iso_boxes(b.get(8..)?).next())
            .and_then(|(_, entry)| find_box(entry.get(78..)?, *b"colr"))
            .is_some_and(explicit_video_color);
    }
    false
}

fn explicit_video_color(data: &[u8]) -> bool {
    data.len() >= 10
        && (data.starts_with(b"nclx") || data.starts_with(b"nclc"))
        && data[4..10]
            .chunks_exact(2)
            .all(|v| v[0] == 0 && v[1] != 0 && v[1] != 2)
}

#[test]
fn color_requires_explicit_primaries_transfer_and_matrix() {
    assert!(explicit_video_color(b"nclx\0\x09\0\x10\0\x09\0"));
    assert!(!explicit_video_color(b"nclx\0\x01\0\x02\0\x01\0"));
    assert!(!explicit_video_color(b"nclx"));
}

pub fn probe_mp4(path: &Path, container: ContainerKind) -> Result<VideoMetadata> {
    probe_mp4_cancellable(path, container, Cancel::default())
}

pub fn probe_mp4_cancellable(
    path: &Path,
    container: ContainerKind,
    cancel: Cancel<'_>,
) -> Result<VideoMetadata> {
    let (context, file_size_bytes, color) = read_mp4_tolerant_cancellable_with_len(path, cancel)?;
    let video = context
        .tracks
        .iter()
        .find(|t| matches!(t.track_type, mp4parse::TrackType::Video))
        .ok_or_else(|| no_video_track("mp4"))?;
    if video
        .tkhd
        .as_ref()
        .is_some_and(|tkhd| !display_matrix_is_identity(tkhd.matrix))
    {
        return Err(Error::Unsupported(
            "mp4: video display transform requires ffmpeg metadata and decode".into(),
        ));
    }

    let (codec, resolution) = match extract_codec_and_resolution(video) {
        Ok(cr) => cr,
        Err(original) => hevc_codec_and_resolution(path).map_err(|_| original)?,
    };
    let (duration_ms, frame_count) = extract_track_duration_and_samples(video);
    let duration = duration_ms.map(VideoDuration::from_millis);
    let fps_x1000 = compute_fps_x1000(duration_ms, frame_count);
    let bitrate_bps = compute_bitrate_bps(duration_ms, file_size_bytes);

    Ok(VideoMetadata {
        container,
        codec,
        resolution,
        duration,
        fps_x1000,
        has_b_frames: None,
        bitrate_bps,
        encoder_tags: color.then(|| "colr:explicit".to_owned()),
        display_rotation_degrees: None,
    })
}

fn display_matrix_is_identity(matrix: mp4parse::Matrix) -> bool {
    const ONE_16_16: i32 = 1 << 16;
    matrix.a == ONE_16_16 && matrix.b == 0 && matrix.c == 0 && matrix.d == ONE_16_16
}

fn extract_hvcc(path: &Path) -> Result<Vec<u8>> {
    let moov = read_moov_body(path)?;
    for (fourcc, trak) in iso_boxes(&moov) {
        if &fourcc != b"trak" {
            continue;
        }
        let Some(mdia) = find_box(trak, *b"mdia") else {
            continue;
        };
        let Some(minf) = find_box(mdia, *b"minf") else {
            continue;
        };
        let Some(stbl) = find_box(minf, *b"stbl") else {
            continue;
        };
        let Some(stsd) = find_box(stbl, *b"stsd") else {
            continue;
        };
        if stsd.len() < 8 {
            continue;
        }
        for (efourcc, entry) in iso_boxes(&stsd[8..]) {
            if &efourcc != b"hev1" && &efourcc != b"hvc1" {
                continue;
            }
            if entry.len() < 78 {
                continue;
            }
            if let Some(hvcc) = find_box(&entry[78..], *b"hvcC") {
                return Ok(hvcc.to_vec());
            }
        }
    }
    Err(Error::Unsupported(
        "mp4: no hvcC box in any video sample entry (not HEVC); native decode not applicable"
            .into(),
    ))
}

fn hevc_codec_and_resolution(path: &Path) -> Result<(Codec, Resolution)> {
    let hvcc = extract_hvcc(path)?;
    let config = crate::hevc::parse_hvcc(&hvcc)?;
    let resolution = Resolution::new(config.sps.cropped_width(), config.sps.cropped_height());
    Ok((Codec::H265, resolution))
}

fn read_moov_body(path: &Path) -> Result<Vec<u8>> {
    let mut file = File::open(path)?;
    loop {
        let mut header = [0u8; 8];
        if file.read_exact(&mut header).is_err() {
            return Err(Error::Parse(
                "mp4: reached end of file without a moov box".into(),
            ));
        }
        let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let fourcc = [header[4], header[5], header[6], header[7]];

        let (header_len, total): (u64, u64) = match size32 {
            1 => {
                let mut ext = [0u8; 8];
                file.read_exact(&mut ext)
                    .map_err(|_| Error::Parse("mp4: truncated 64-bit box size".into()))?;
                (16, u64::from_be_bytes(ext))
            }
            0 => {
                let body_start = file.stream_position()?;
                let end = file.seek(SeekFrom::End(0))?;
                file.seek(SeekFrom::Start(body_start))?;
                (8, end.saturating_sub(body_start).saturating_add(8))
            }
            n => (8, u64::from(n)),
        };
        if total < header_len {
            return Err(Error::Parse("mp4: box size smaller than its header".into()));
        }
        let body_len = total - header_len;

        if &fourcc == b"moov" {
            let body = crate::bounded::read_exact_bounded(&mut file, body_len, "mp4: moov box")?;
            return Ok(body);
        }
        let skip = i64::try_from(body_len)
            .map_err(|_| Error::Parse("mp4: box too large to skip".into()))?;
        file.seek(SeekFrom::Current(skip))?;
    }
}

fn iso_boxes(mut body: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        if body.len() < 8 {
            return None;
        }
        let size32 = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
        let fourcc = [body[4], body[5], body[6], body[7]];
        let (header_len, total) = match size32 {
            1 => {
                if body.len() < 16 {
                    body = &[];
                    return None;
                }
                let large = u64::from_be_bytes([
                    body[8], body[9], body[10], body[11], body[12], body[13], body[14], body[15],
                ]);
                (16usize, usize::try_from(large).unwrap_or(usize::MAX))
            }
            0 => (8usize, body.len()),
            n => (8usize, usize::try_from(n).unwrap_or(usize::MAX)),
        };
        if total < header_len || total > body.len() {
            body = &[];
            return None;
        }
        let box_body = &body[header_len..total];
        body = &body[total..];
        Some((fourcc, box_body))
    })
}

fn find_box(body: &[u8], fourcc: [u8; 4]) -> Option<&[u8]> {
    iso_boxes(body)
        .into_iter()
        .find(|(f, _)| *f == fourcc)
        .map(|(_, b)| b)
}

fn extract_codec_and_resolution(track: &mp4parse::Track) -> Result<(Codec, Resolution)> {
    let stsd = track
        .stsd
        .as_ref()
        .ok_or_else(|| Error::Parse("mp4: video track has no sample description (stsd)".into()))?;
    let entry = stsd
        .descriptions
        .first()
        .ok_or_else(|| Error::Parse("mp4: stsd has no sample entries".into()))?;

    match entry {
        mp4parse::SampleEntry::Video(v) => {
            let codec = codec_from_mp4parse(v.codec_type)?;
            let resolution = Resolution::new(u32::from(v.width), u32::from(v.height));
            Ok((codec, resolution))
        }
        mp4parse::SampleEntry::Audio(_) => Err(Error::Parse(
            "mp4: first sample entry of video track is audio (corrupted moov)".into(),
        )),
        mp4parse::SampleEntry::Unknown => Err(Error::Parse(
            "mp4: sample entry is an unrecognised box type".into(),
        )),
    }
}

fn codec_from_mp4parse(ct: mp4parse::CodecType) -> Result<Codec> {
    Ok(match ct {
        mp4parse::CodecType::H264 => Codec::H264,
        mp4parse::CodecType::AV1 => Codec::Av1,
        mp4parse::CodecType::VP9 => Codec::Vp9,
        mp4parse::CodecType::VP8 => Codec::Other("vp8".into()),
        mp4parse::CodecType::MP4V => Codec::Other("mpeg4".into()),
        mp4parse::CodecType::H263 => Codec::Other("h263".into()),
        mp4parse::CodecType::EncryptedVideo => {
            return Err(Error::Unsupported(
                "mp4: encrypted video track is not on the fast path".into(),
            ));
        }
        mp4parse::CodecType::Unknown => {
            return Err(Error::Unsupported(
                "mp4: unrecognised video codec (likely HEVC — fall back to FFmpeg)".into(),
            ));
        }
        other => {
            return Err(Error::Parse(format!(
                "mp4: video sample entry declared audio codec {other:?}"
            )));
        }
    })
}

fn extract_track_duration_and_samples(track: &mp4parse::Track) -> (Option<u64>, Option<u64>) {
    let timescale = track.timescale.as_ref().map(|t| t.0);
    let scaled_duration = track.duration.as_ref().map(|d| d.0);
    let duration_ms = match (timescale, scaled_duration) {
        (Some(ts), Some(d)) if ts > 0 => Some(rescale_to_ms(d, ts)),
        _ => None,
    };

    let sample_count = track.stts.as_ref().map(|stts| {
        stts.samples
            .iter()
            .map(|s| u64::from(s.sample_count))
            .sum::<u64>()
    });

    (duration_ms, sample_count)
}

fn rescale_to_ms(value: u64, timescale: u64) -> u64 {
    let v = u128::from(value);
    let ts = u128::from(timescale);
    let scaled = (v * 1000 + ts / 2) / ts;
    u64::try_from(scaled).unwrap_or(u64::MAX)
}

fn compute_fps_x1000(duration_ms: Option<u64>, frames: Option<u64>) -> Option<u32> {
    let (Some(ms), Some(n)) = (duration_ms, frames) else {
        return None;
    };
    if ms == 0 || n == 0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let fps = n as f64 * 1000.0 / ms as f64;
    fps_to_x1000(fps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mp4_box(kind: [u8; 4], payload: &[u8]) -> Vec<u8> {
        let size = u32::try_from(8 + payload.len()).unwrap();
        let mut b = size.to_be_bytes().to_vec();
        b.extend_from_slice(&kind);
        b.extend_from_slice(payload);
        b
    }

    fn collect(bytes: &[u8], cap: u64) -> Option<Vec<u8>> {
        let mut cursor = std::io::Cursor::new(bytes.to_vec());
        collect_mp4_headers(&mut cursor, bytes.len() as u64, cap).unwrap()
    }

    #[test]
    fn collects_all_top_level_boxes_except_mdat_in_file_order() {
        let ftyp = mp4_box(*b"ftyp", b"isom");
        let mdat = mp4_box(*b"mdat", &[0xAB; 64]);
        let moov = mp4_box(*b"moov", b"meta");
        let file = [ftyp.clone(), mdat, moov.clone()].concat();
        assert_eq!(collect(&file, 1 << 20), Some([ftyp, moov].concat()));
    }

    #[test]
    fn skips_large_and_trailing_mdat() {
        let ftyp = mp4_box(*b"ftyp", b"isom");
        let moov = mp4_box(*b"moov", b"meta");

        let mut big = 1u32.to_be_bytes().to_vec();
        big.extend_from_slice(b"mdat");
        big.extend_from_slice(&(16u64 + 32).to_be_bytes());
        big.extend_from_slice(&[0u8; 32]);

        let mut tail = 0u32.to_be_bytes().to_vec();
        tail.extend_from_slice(b"mdat");
        tail.extend_from_slice(&[0u8; 40]);
        let file = [ftyp.clone(), big, moov.clone(), tail].concat();
        assert_eq!(collect(&file, 1 << 20), Some([ftyp, moov].concat()));
    }

    #[test]
    fn fragmented_mp4_is_not_collected() {
        let file = [
            mp4_box(*b"ftyp", b"isom"),
            mp4_box(*b"moov", b"meta"),
            mp4_box(*b"moof", b"frag"),
            mp4_box(*b"mdat", &[0u8; 8]),
        ]
        .concat();
        assert_eq!(collect(&file, 1 << 20), None);
    }

    #[test]
    fn truncated_box_is_not_collected() {
        let mut file = [mp4_box(*b"ftyp", b"isom"), mp4_box(*b"moov", b"meta")].concat();
        file.truncate(file.len() - 2);
        assert_eq!(collect(&file, 1 << 20), None);
    }

    #[test]
    fn oversized_headers_are_not_collected() {
        let file = [mp4_box(*b"ftyp", b"isom"), mp4_box(*b"moov", &[0u8; 100])].concat();
        assert_eq!(collect(&file, 50), None);
    }

    const MP4_FIXTURES: [&str; 9] = [
        "allintra-mp4-e2e/clip_h264.mp4",
        "allintra-mp4-e2e/clip_h265.mp4",
        "av1_320x180_1s.mp4",
        "black_320x180_30fps_1s.mp4",
        "h264-native-e2e/smptebars_176_144.mp4",
        "h264-native-e2e/testsrc2_160_90.mp4",
        "h264-native-e2e/testsrc2_high_160_90.mp4",
        "hevc-native-mp4-e2e/clip.mp4",
        "hevc-native-mp4-e2e/clip2.mp4",
    ];

    #[test]
    fn header_only_parse_matches_full_read_for_fixtures() {
        for rel in MP4_FIXTURES {
            let path = fixture(rel);
            let full = mp4parse::read_mp4(&mut std::io::BufReader::new(
                std::fs::File::open(&path).unwrap(),
            ))
            .unwrap();
            let (via_entry, ..) =
                read_mp4_tolerant_cancellable_with_len(&path, Cancel::default()).unwrap();
            assert_eq!(format!("{via_entry:?}"), format!("{full:?}"), "{rel}");
        }
    }

    #[test]
    fn header_only_collection_skips_media_bytes_for_fixtures() {
        for rel in MP4_FIXTURES {
            let path = fixture(rel);
            let size = std::fs::metadata(&path).unwrap().len();
            let mut file = std::fs::File::open(&path).unwrap();
            let headers = collect_mp4_headers(&mut file, size, MP4_HEADER_CAP_BYTES)
                .unwrap()
                .unwrap_or_else(|| panic!("{rel}: plain MP4 headers must be collectable"));
            assert!(
                (headers.len() as u64) < size,
                "{rel}: {} of {size} bytes collected",
                headers.len()
            );
            assert!(
                mp4parse::read_mp4(&mut std::io::Cursor::new(headers)).is_ok(),
                "{rel}"
            );
        }
    }

    #[test]
    fn entry_reads_headers_only_for_plain_mp4() {

        struct Counting<R> {
            inner: R,
            read: std::rc::Rc<std::cell::Cell<u64>>,
        }
        impl<R: std::io::Read> std::io::Read for Counting<R> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.inner.read(buf)?;
                self.read.set(self.read.get() + n as u64);
                Ok(n)
            }
        }
        impl<R: std::io::Seek> std::io::Seek for Counting<R> {
            fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
                self.inner.seek(pos)
            }
        }
        let path = fixture("h264-native-e2e/testsrc2_160_90.mp4");
        let size = std::fs::metadata(&path).unwrap().len();
        let read = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut file = Counting {
            inner: std::fs::File::open(&path).unwrap(),
            read: std::rc::Rc::clone(&read),
        };
        let context = parse_mp4_headers_only(&mut file, size).unwrap();
        assert!(matches!(context, HeaderParse::Parsed(..)));
        assert!(read.get() < size, "read {} of {size}", read.get());
    }

    #[test]
    fn rejected_headers_fail_fast_without_a_whole_file_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad-moov.mp4");
        let mut bytes = mp4_box(*b"ftyp", b"isom\0\0\0\0isom");
        bytes.extend(mp4_box(*b"moov", &[0xff; 32]));
        bytes.extend(mp4_box(*b"mdat", &vec![0; 4096]));
        std::fs::write(&path, &bytes).unwrap();
        let err = read_mp4_tolerant(&path).unwrap_err();
        assert!(matches!(err, Error::Parse(_)), "{err:?}");
    }

    #[test]
    fn large_uncollectable_file_skips_the_whole_file_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fragmented.mp4");
        let mut bytes = mp4_box(*b"ftyp", b"isom\0\0\0\0isom");
        bytes.extend(mp4_box(*b"moof", &[0; 16]));
        std::fs::write(&path, &bytes).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(FULL_READ_FALLBACK_MAX_BYTES + 1).unwrap();
        drop(file);
        let started = std::time::Instant::now();
        let err = read_mp4_tolerant(&path).unwrap_err();
        assert!(
            matches!(&err, Error::Parse(m) if m.contains("skipping whole-file parse")),
            "{err:?}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn rescale_to_ms_round_trips_exact_values() {
        assert_eq!(rescale_to_ms(15_360, 15_360), 1000);
        assert_eq!(rescale_to_ms(0, 1000), 0);
    }

    #[test]
    fn rescale_to_ms_rounds_half_up() {
        assert_eq!(rescale_to_ms(1, 2000), 1);
        assert_eq!(rescale_to_ms(1, 3000), 0);
    }

    #[test]
    fn bitrate_uses_file_size_and_duration() {
        assert_eq!(compute_bitrate_bps(Some(1000), 2802), Some(22_416));
        assert_eq!(compute_bitrate_bps(None, 2802), None);
        assert_eq!(compute_bitrate_bps(Some(0), 2802), None);
    }

    #[test]
    fn display_matrix_identity_gate_rejects_quarter_turns() {
        const ONE_16_16: i32 = 1 << 16;
        const ONE_2_30: i32 = 1 << 30;
        let identity = mp4parse::Matrix {
            a: ONE_16_16,
            b: 0,
            u: 0,
            c: 0,
            d: ONE_16_16,
            v: 0,
            x: 0,
            y: 0,
            w: ONE_2_30,
        };
        let quarter_turn = mp4parse::Matrix {
            a: 0,
            b: -ONE_16_16,
            c: ONE_16_16,
            d: 0,
            ..identity
        };

        assert!(display_matrix_is_identity(identity));
        assert!(!display_matrix_is_identity(quarter_turn));
    }

    #[test]
    fn fps_is_none_when_either_input_missing() {
        assert_eq!(compute_fps_x1000(None, Some(30)), None);
        assert_eq!(compute_fps_x1000(Some(1000), None), None);
        assert_eq!(compute_fps_x1000(Some(0), Some(30)), None);
        assert_eq!(compute_fps_x1000(Some(1000), Some(0)), None);
    }

    #[test]
    fn fps_30fps_in_one_second_rounds_to_30_000() {
        assert_eq!(compute_fps_x1000(Some(1000), Some(30)), Some(30_000));
    }

    #[test]
    fn read_moov_body_rejects_oversized_declared_length() {
        use std::io::Write;
        use tempfile::NamedTempFile;

        let total: u32 = 8 + 1_000_000;
        let mut file = NamedTempFile::new().unwrap();
        file.write_all(&total.to_be_bytes()).unwrap();
        file.write_all(b"moov").unwrap();
        file.flush().unwrap();

        let err = read_moov_body(file.path()).unwrap_err();
        assert!(matches!(err, Error::Parse(_)));
    }

    #[test]
    fn read_moov_body_accepts_well_formed_small_box() {
        use std::io::Write;
        use tempfile::NamedTempFile;

        let total: u32 = 8 + 4;
        let mut file = NamedTempFile::new().unwrap();
        file.write_all(&total.to_be_bytes()).unwrap();
        file.write_all(b"moov").unwrap();
        file.write_all(&[1, 2, 3, 4]).unwrap();
        file.flush().unwrap();

        let body = read_moov_body(file.path()).unwrap();
        assert_eq!(body, vec![1, 2, 3, 4]);
    }

    use std::io::Write;
    use std::path::PathBuf;
    use tempfile::NamedTempFile;

    fn box_header(size: u32, fourcc: &[u8]) -> Vec<u8> {
        let mut v = size.to_be_bytes().to_vec();
        v.extend_from_slice(fourcc);
        v
    }

    fn write_tmp(bytes: &[u8]) -> NamedTempFile {
        let mut f = NamedTempFile::new().unwrap();
        f.write_all(bytes).unwrap();
        f.flush().unwrap();
        f
    }

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(name)
    }

    #[test]
    fn boundary_trims_at_first_overshoot_after_prior_boxes() {
        let mut bytes = box_header(16, b"ftyp");
        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&box_header(500_000_000, b"junk"));
        let f = write_tmp(&bytes);
        assert_eq!(recognized_top_level_boundary(f.path()).unwrap(), Some(16));
    }

    #[test]
    fn boundary_none_when_overshoot_is_the_first_box() {
        let f = write_tmp(&vec![0xFFu8; 4096]);
        assert_eq!(recognized_top_level_boundary(f.path()).unwrap(), None);
    }

    #[test]
    fn boundary_none_for_fit_declaring_trailing_box() {
        let mut bytes = box_header(16, b"ftyp");
        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&box_header(8, b"junk"));
        let f = write_tmp(&bytes);
        assert_eq!(recognized_top_level_boundary(f.path()).unwrap(), None);
    }

    #[test]
    fn boundary_none_when_size_zero_box_reached_before_overshoot() {
        let mut bytes = box_header(16, b"ftyp");
        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&box_header(0, b"mdat"));
        bytes.extend_from_slice(&[0u8; 32]);
        let f = write_tmp(&bytes);
        assert_eq!(recognized_top_level_boundary(f.path()).unwrap(), None);
    }

    #[test]
    fn boundary_none_when_declared_size_below_header() {
        let mut bytes = box_header(16, b"ftyp");
        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&box_header(4, b"junk"));
        let f = write_tmp(&bytes);
        assert_eq!(recognized_top_level_boundary(f.path()).unwrap(), None);
    }

    #[test]
    fn boundary_none_for_clean_walk_to_eof() {
        let mut bytes = box_header(16, b"ftyp");
        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&box_header(8, b"free"));
        let f = write_tmp(&bytes);
        assert_eq!(recognized_top_level_boundary(f.path()).unwrap(), None);
    }

    #[test]
    fn tolerant_read_matches_raw_on_clean_file_no_op() {
        let path = fixture("black_320x180_30fps_1s.mp4");
        let raw = mp4parse::read_mp4(&mut BufReader::new(File::open(&path).unwrap())).unwrap();
        let tol = read_mp4_tolerant(&path).unwrap();
        assert_eq!(tol.tracks.len(), raw.tracks.len());
        let raw_v = &raw.tracks[0];
        let tol_v = &tol.tracks[0];
        assert_eq!(
            format!("{:?}", tol_v.track_type),
            format!("{:?}", raw_v.track_type)
        );
        assert_eq!(
            tol_v.stsd.as_ref().unwrap().descriptions.len(),
            raw_v.stsd.as_ref().unwrap().descriptions.len()
        );
    }

    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    fn fired_cancel(flag: &AtomicBool) -> Cancel<'_> {
        flag.store(true, Ordering::Relaxed);
        Cancel {
            pause: Some(flag),
            removal: None,
            read_throttle: None,
        }
    }

    fn large_padded_bytes(mdat_len: usize) -> Vec<u8> {
        let mut bytes = box_header(16, b"ftyp");
        bytes.extend_from_slice(&[0u8; 8]);
        let total = u32::try_from(8 + mdat_len).unwrap();
        bytes.extend_from_slice(&box_header(total, b"mdat"));
        bytes.extend(std::iter::repeat_n(0xABu8, mdat_len));
        bytes
    }

    struct CountingReader<R> {
        inner: R,
        read_bytes: std::sync::Arc<AtomicU64>,
    }

    impl<R: Read> Read for CountingReader<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read_bytes.fetch_add(n as u64, Ordering::Relaxed);
            Ok(n)
        }
    }

    #[test]
    fn pre_fired_cancel_reads_zero_bytes_before_erroring() {
        let bytes = large_padded_bytes(1024 * 1024);
        let f = write_tmp(&bytes);
        let flag = AtomicBool::new(false);
        let cancel = fired_cancel(&flag);

        let counted = std::sync::Arc::new(AtomicU64::new(0));
        let file = File::open(f.path()).unwrap();
        let counting = CountingReader {
            inner: file,
            read_bytes: counted.clone(),
        };
        let mut wrapped = BufReader::with_capacity(
            crate::bounded::READ_BUF_CAPACITY,
            CancelRead::new(counting, cancel),
        );
        let result = mp4parse::read_mp4(&mut wrapped);
        assert!(result.is_err(), "a pre-fired cancel must not yield Ok");
        assert_eq!(
            counted.load(Ordering::Relaxed),
            0,
            "no bytes should reach the underlying file once cancel has fired"
        );
    }

    #[test]
    fn read_mp4_tolerant_cancellable_pre_fired_returns_cancelled_not_parse() {
        let bytes = large_padded_bytes(64 * 1024);
        let f = write_tmp(&bytes);
        let flag = AtomicBool::new(false);
        let cancel = fired_cancel(&flag);

        let err = read_mp4_tolerant_cancellable(f.path(), cancel)
            .expect_err("pre-fired cancel must not succeed");
        assert!(
            matches!(err, Error::Cancelled),
            "expected Error::Cancelled, got {err:?}"
        );
    }

    struct FireAfter<'a> {
        inner: File,
        read: u64,
        fire_at: u64,
        flag: &'a AtomicBool,
    }

    impl Read for FireAfter<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read += n as u64;
            if self.read >= self.fire_at {
                self.flag.store(true, Ordering::Relaxed);
            }
            Ok(n)
        }
    }

    impl Seek for FireAfter<'_> {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    #[test]
    fn read_mp4_tolerant_cancellable_mid_read_fire_short_circuits() {

        const PAD: u64 = 32 * 1024 * 1024;
        const FIRE_AT: u64 = 4 * 1024 * 1024;
        let mut bytes = box_header(16, b"ftyp");
        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&box_header(16, b"moof"));
        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&box_header(u32::try_from(8 + PAD).unwrap(), b"mdat"));
        let f = write_tmp(&bytes);
        let size = bytes.len() as u64 + PAD;
        std::fs::OpenOptions::new()
            .write(true)
            .open(f.path())
            .unwrap()
            .set_len(size)
            .unwrap();
        let run = |fire_at: u64| {
            let flag = AtomicBool::new(false);
            let cancel = Cancel {
                pause: Some(&flag),
                removal: None,
                read_throttle: None,
            };
            let mut reader = FireAfter {
                inner: File::open(f.path()).unwrap(),
                read: 0,
                fire_at,
                flag: &flag,
            };
            let result = read_mp4_tolerant_from(f.path(), &mut reader, size, cancel).map(|_| ());
            (result, reader.read, flag.load(Ordering::Relaxed))
        };

        let (result, read, fired) = run(u64::MAX);
        assert!(!fired);
        assert!(read >= PAD, "the full read covered the file: {read} bytes");
        assert!(
            matches!(result, Err(Error::Parse(_))),
            "expected a parse error without cancel, got {result:?}"
        );

        let (result, read, fired) = run(FIRE_AT);
        assert!(fired);
        assert!(
            read < PAD,
            "the read stopped soon after the cancel: {read} of {size} bytes"
        );
        assert!(
            matches!(result, Err(Error::Cancelled)),
            "expected Error::Cancelled, got {result:?}"
        );
    }

    #[test]
    fn read_mp4_tolerant_cancellable_never_fired_matches_non_cancellable() {
        let path = fixture("black_320x180_30fps_1s.mp4");
        let plain = read_mp4_tolerant(&path).unwrap();
        let cancellable = read_mp4_tolerant_cancellable(&path, Cancel::default()).unwrap();
        assert_eq!(cancellable.tracks.len(), plain.tracks.len());
        assert_eq!(
            format!("{:?}", cancellable.tracks[0].track_type),
            format!("{:?}", plain.tracks[0].track_type)
        );
    }

    #[test]
    fn probe_mp4_cancellable_never_fired_matches_non_cancellable() {
        let path = fixture("black_320x180_30fps_1s.mp4");
        let plain = probe_mp4(&path, ContainerKind::Mp4).unwrap();
        let cancellable =
            probe_mp4_cancellable(&path, ContainerKind::Mp4, Cancel::default()).unwrap();
        assert_eq!(cancellable, plain);
    }

    #[test]
    fn probe_mp4_cancellable_pre_fired_returns_cancelled() {
        let path = fixture("black_320x180_30fps_1s.mp4");
        let flag = AtomicBool::new(false);
        let cancel = fired_cancel(&flag);
        let err =
            probe_mp4_cancellable(&path, ContainerKind::Mp4, cancel).expect_err("must not succeed");
        assert!(
            matches!(err, Error::Cancelled),
            "expected Error::Cancelled, got {err:?}"
        );
    }
}
