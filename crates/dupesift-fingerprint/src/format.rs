use dupesift_core::binary;
use dupesift_core::error::{Error, Result};

use crate::tier1::{CropHashes, MirrorHashes, Tier1Fingerprint};
use crate::tier2::{
    SCENE_SELECTION_BUDGET_BYTES, TIER2_BUDGET_BYTES, Tier2Fingerprint, sample_indices,
};

pub const MAGIC: [u8; 4] = *b"DPSF";

/// dupesift fingerprint format. 1: fixed one-second uniform sampling, low-information AC energy
/// threshold 30000, per-scene crop hashes and an optional `MIR4` horizontal-mirror trailer
/// (the computation previously shipped as vidcull format 5).
/// 2: border column means exclude horizontal bars, with a transposed pillarbox
/// anchor for dark starts. The envelope layout is unchanged; partial hashes change.
/// 3: drop `-skip_loop_filter all` from the FFmpeg reference-frame decoder (keep `-skip_frame noref`)
/// so software pHash, hardware decode, and the shared learned RGB branch decode identical deblocked
/// reference frames. The envelope layout is unchanged; real-video pHash bits change.
/// 4: preserve FFmpeg `-autorotate` under hwaccel for videos with Display Matrix transforms, rebase
/// decode timestamps with `setpts=PTS-STARTPTS`, and record actual frame PTS (from `showinfo`
/// and NUT headers) instead of the synthetic `timestamps[emitted]` grid while preserving
/// `gte(t, prev_selected_t + interval)` frame selection. The envelope layout is unchanged; CFR
/// (`start_time == 0`) pHashes stay byte-identical while rotated hwaccel pixels and VFR /
/// fractional-fps / B-frame-boundary Tier-2 timestamps reflect true decoded frame PTS.
/// 5: optional PIP5 motion trailer after partial crop and mirror views.
/// 6: lossless PIP6 variable-width blocks or a length-tagged raw fallback.
/// 7: partial fingerprints track stable side bars within compilations. Same payload layout.
/// 8: recheck dark pillarbox height inside the centered image. Same payload layout.
/// 9: rebuild with explicit AUD3 audio evidence states. Visual payloads are unchanged.
/// Foreign magic and future versions are rejected. Older DPSF envelopes remain
/// readable for tools; active libraries require the explicit profile rebuild gate.
pub const FORMAT_VERSION: u8 = 9;

const CROP_BYTES: usize = std::mem::size_of::<CropHashes>();

pub const HEADER_LEN: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PayloadKind {
    Tier1Global = 1,
    Tier2Temporal = 2,
}

impl PayloadKind {
    fn from_byte(b: u8) -> Result<Self> {
        match b {
            1 => Ok(Self::Tier1Global),
            2 => Ok(Self::Tier2Temporal),
            other => Err(Error::Serialization(format!(
                "unknown fingerprint payload kind: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub version: u8,
    pub kind: PayloadKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fingerprint {
    Tier1(Tier1Fingerprint),
    Tier2(Tier2Fingerprint),
}

pub fn encode_tier1_with_crops(
    fp: &Tier1Fingerprint,
    crops: Option<CropHashes>,
) -> Result<Vec<u8>> {
    let mut payload = fp.to_bytes()?;
    if let Some(crops) = crops {
        push_crops(&mut payload, &[crops]);
    }
    Ok(wrap(PayloadKind::Tier1Global, &payload))
}

pub fn encode_tier2(fp: &Tier2Fingerprint) -> Result<Vec<u8>> {
    encode_tier2_with_crops(fp, &[]).map(|(bytes, _)| bytes)
}

/// Tier-2 blob을 메타 예산 안에 직렬화하고 장면별 가운데 영역 해시를 더한다. `crops`는 비어 있거나 장면 수와
/// 같아야 하고, 예산 때문에 장면을 줄이면 같은 장면의 해시만 남긴다.
pub fn encode_tier2_with_crops(
    fp: &Tier2Fingerprint,
    crops: &[CropHashes],
) -> Result<(Vec<u8>, usize)> {
    if !crops.is_empty() && crops.len() != fp.len() {
        return Err(Error::Serialization(format!(
            "crop hash count {} does not match scene count {}",
            crops.len(),
            fp.len()
        )));
    }
    let per_scene_crop = if crops.is_empty() { 0 } else { CROP_BYTES };
    let encode = |indices: &[usize]| -> Result<Vec<u8>> {
        let sampled = Tier2Fingerprint {
            scenes: indices.iter().map(|&i| fp.scenes[i]).collect(),
        };
        let mut payload = sampled.to_bytes()?;
        if per_scene_crop > 0 {
            let kept: Vec<CropHashes> = indices.iter().map(|&i| crops[i]).collect();
            push_crops(&mut payload, &kept);
        }
        Ok(payload)
    };
    let all: Vec<usize> = (0..fp.len()).collect();
    let payload = encode(&all)?;
    if HEADER_LEN + payload.len() <= SCENE_SELECTION_BUDGET_BYTES {
        return Ok((wrap(PayloadKind::Tier2Temporal, &payload), fp.len()));
    }
    let mut low = 0usize;
    let mut high = fp.len();
    let mut best = Vec::new();
    let mut best_count = 0usize;
    while low <= high {
        let mid = low + (high - low) / 2;
        let indices = sample_indices(fp.len(), mid);
        let payload = encode(&indices)?;
        if HEADER_LEN + payload.len() <= SCENE_SELECTION_BUDGET_BYTES {
            best = payload;
            best_count = indices.len();
            low = mid.saturating_add(1);
        } else {
            if mid == 0 {
                break;
            }
            high = mid - 1;
        }
    }
    Ok((wrap(PayloadKind::Tier2Temporal, &best), best_count))
}

fn push_crops(payload: &mut Vec<u8>, crops: &[CropHashes]) {
    for hash in crops.iter().flatten() {
        payload.extend_from_slice(&hash.to_le_bytes());
    }
}

const MIRROR_TAG: &[u8; 4] = b"MIR4";

pub fn encode_tier1_with_views(
    fp: &Tier1Fingerprint,
    crops: Option<CropHashes>,
    mirrors: Option<MirrorHashes>,
) -> Result<Vec<u8>> {
    let mut bytes = encode_tier1_with_crops(fp, crops)?;
    if let Some(mirrors) = mirrors {
        push_mirrors(&mut bytes, &[mirrors]);
    }
    Ok(bytes)
}

pub fn encode_tier2_with_views(
    fp: &Tier2Fingerprint,
    crops: &[CropHashes],
    mirrors: &[MirrorHashes],
) -> Result<(Vec<u8>, usize)> {
    if !mirrors.is_empty() && mirrors.len() != fp.len() {
        return Err(Error::Serialization(
            "mirror hash count does not match scene count".into(),
        ));
    }
    let (mut bytes, count) = encode_tier2_with_crops(fp, crops)?;
    if !mirrors.is_empty() {
        let kept: Vec<_> = sample_indices(fp.len(), count)
            .into_iter()
            .map(|i| mirrors[i])
            .collect();
        push_mirrors(&mut bytes, &kept);
    }
    if bytes.len() > TIER2_BUDGET_BYTES {
        return Err(Error::Serialization(
            "mirror fingerprint exceeds combined metadata budget".into(),
        ));
    }
    Ok((bytes, count))
}

fn push_mirrors(bytes: &mut Vec<u8>, mirrors: &[MirrorHashes]) {
    bytes.extend_from_slice(MIRROR_TAG);
    for hash in mirrors.iter().flatten() {
        bytes.extend_from_slice(&hash.to_le_bytes());
    }
}

fn read_views(rest: &[u8], count: usize) -> Result<(Vec<CropHashes>, Vec<MirrorHashes>)> {
    if rest.is_empty() || rest.len() == count * CROP_BYTES {
        return Ok((read_crops(rest, count)?, Vec::new()));
    }
    let mirror_bytes = count
        .checked_mul(24)
        .and_then(|v| v.checked_add(4))
        .ok_or_else(|| Error::Serialization("mirror trailer length overflow".into()))?;
    let crop_len = rest
        .len()
        .checked_sub(mirror_bytes)
        .ok_or_else(|| Error::Serialization("truncated mirror trailer".into()))?;
    if (crop_len != 0 && crop_len != count * CROP_BYTES)
        || rest.get(crop_len..crop_len + 4) != Some(MIRROR_TAG.as_slice())
    {
        return Err(Error::Serialization("invalid mirror trailer".into()));
    }
    let crops = read_crops(&rest[..crop_len], count)?;
    let mirrors = rest[crop_len + 4..]
        .chunks_exact(24)
        .map(|chunk| {
            std::array::from_fn(|i| {
                u64::from_le_bytes(chunk[i * 8..(i + 1) * 8].try_into().expect("8-byte hash"))
            })
        })
        .collect();
    Ok((crops, mirrors))
}

/// 지문 뒤에 남은 바이트를 해시 `count`묶음으로 읽는다. 비어 있으면(1 형식이거나 해시 없이 저장) 빈 목록.
fn read_crops(rest: &[u8], count: usize) -> Result<Vec<CropHashes>> {
    if rest.is_empty() {
        return Ok(Vec::new());
    }
    if rest.len() != count * CROP_BYTES {
        return Err(Error::Serialization(format!(
            "crop hash trailer is {} byte(s), expected {}",
            rest.len(),
            count * CROP_BYTES
        )));
    }
    Ok(rest
        .chunks_exact(CROP_BYTES)
        .map(|chunk| {
            let mut out = CropHashes::default();
            for (hash, bytes) in out.iter_mut().zip(chunk.chunks_exact(8)) {
                *hash = u64::from_le_bytes(bytes.try_into().expect("8-byte chunk"));
            }
            out
        })
        .collect())
}

pub fn peek_header(bytes: &[u8]) -> Result<Header> {
    split(bytes).map(|(header, _)| header)
}

pub fn decode(bytes: &[u8]) -> Result<Fingerprint> {
    let (header, payload) = split(bytes)?;
    match header.kind {
        PayloadKind::Tier1Global => Ok(Fingerprint::Tier1(Tier1Fingerprint::from_bytes(payload)?)),
        PayloadKind::Tier2Temporal => {
            Ok(Fingerprint::Tier2(Tier2Fingerprint::from_bytes(payload)?))
        }
    }
}

pub fn decode_tier1(bytes: &[u8]) -> Result<Tier1Fingerprint> {
    let (_, payload) = expect(bytes, PayloadKind::Tier1Global)?;
    Tier1Fingerprint::from_bytes(payload)
}

pub fn decode_tier2(bytes: &[u8]) -> Result<Tier2Fingerprint> {
    let (_, payload) = expect(bytes, PayloadKind::Tier2Temporal)?;
    Tier2Fingerprint::from_bytes(payload)
}

/// Tier-1 지문과 가운데 영역 평균 해시(없으면 `None`).
pub fn decode_tier1_with_crops(bytes: &[u8]) -> Result<(Tier1Fingerprint, Option<CropHashes>)> {
    let (fp, crops, _) = decode_tier1_with_views(bytes)?;
    Ok((fp, crops))
}

pub fn decode_tier1_with_views(
    bytes: &[u8],
) -> Result<(Tier1Fingerprint, Option<CropHashes>, Option<MirrorHashes>)> {
    let (_, payload) = expect(bytes, PayloadKind::Tier1Global)?;
    let (fp, rest) = binary::decode_prefix::<Tier1Fingerprint>(payload)?;
    let (crops, mirrors) = read_views(rest, 1)?;
    Ok((fp, crops.first().copied(), mirrors.first().copied()))
}

/// Tier-2 지문과 장면별 가운데 영역 해시(없으면 빈 목록, 있으면 장면 수와 같다).
pub fn decode_tier2_with_crops(bytes: &[u8]) -> Result<(Tier2Fingerprint, Vec<CropHashes>)> {
    let (fp, crops, _) = decode_tier2_with_views(bytes)?;
    Ok((fp, crops))
}

pub fn decode_tier2_with_views(
    bytes: &[u8],
) -> Result<(Tier2Fingerprint, Vec<CropHashes>, Vec<MirrorHashes>)> {
    let (header, payload) = expect(bytes, PayloadKind::Tier2Temporal)?;
    let (fp, rest) = binary::decode_prefix::<Tier2Fingerprint>(payload)?;
    let (views, _) = split_motion(rest, fp.len(), header.version, false)?;
    let (crops, mirrors) = read_views(views, fp.len())?;
    Ok((fp, crops, mirrors))
}

fn split_motion(
    rest: &[u8],
    count: usize,
    version: u8,
    expand: bool,
) -> Result<(&[u8], std::borrow::Cow<'_, [u8]>)> {
    let end = count * (CROP_BYTES + 24) + 4;
    if rest.len() <= end {
        return Ok((rest, std::borrow::Cow::Borrowed(&[])));
    }
    let (views, trailer) = rest.split_at(end);
    let data = crate::inset::read(trailer, version, expand)
        .ok_or_else(|| Error::Serialization("invalid motion trailer".into()))?;
    Ok((views, data))
}

pub fn decode_motion(bytes: &[u8]) -> Result<std::borrow::Cow<'_, [u8]>> {
    let (header, payload) = expect(bytes, PayloadKind::Tier2Temporal)?;
    let (fp, rest) = binary::decode_prefix::<Tier2Fingerprint>(payload)?;
    let (views, data) = split_motion(rest, fp.len(), header.version, true)?;
    if !data.is_empty()
        && views.get(fp.len() * CROP_BYTES..fp.len() * CROP_BYTES + 4) != Some(MIRROR_TAG)
    {
        return Err(Error::Serialization("missing mirror trailer".into()));
    }
    Ok(data)
}

/// Scene count of a Tier-2 blob (`decode_tier2_with_views(bytes)?.0.len()` for a valid blob) from
/// the header and the scene list's length prefix only, without decoding scenes or views. The rest
/// of the payload is not validated; callers that need the scenes still decode them in full.
pub fn tier2_scene_count(bytes: &[u8]) -> Result<usize> {
    let (_, payload) = expect(bytes, PayloadKind::Tier2Temporal)?;
    let (count, _) = binary::decode_prefix::<usize>(payload)?;
    Ok(count)
}

fn wrap(kind: PayloadKind, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(&MAGIC);
    out.push(FORMAT_VERSION);
    out.push(kind as u8);
    out.extend_from_slice(payload);
    out
}

fn split(bytes: &[u8]) -> Result<(Header, &[u8])> {
    if bytes.len() < HEADER_LEN {
        return Err(Error::Serialization(format!(
            "fingerprint blob too short: {} byte(s), need at least {HEADER_LEN}",
            bytes.len()
        )));
    }
    if bytes[0..4] != MAGIC {
        return Err(Error::Serialization(format!(
            "bad fingerprint magic: {:02x?}",
            &bytes[0..4]
        )));
    }
    let version = bytes[4];
    if version == 0 || version > FORMAT_VERSION {
        return Err(Error::Unsupported(format!(
            "fingerprint format version {version} is not supported by this build (max {FORMAT_VERSION})"
        )));
    }
    let kind = PayloadKind::from_byte(bytes[5])?;
    Ok((Header { version, kind }, &bytes[HEADER_LEN..]))
}

fn expect(bytes: &[u8], want: PayloadKind) -> Result<(Header, &[u8])> {
    let (header, payload) = split(bytes)?;
    if header.kind != want {
        return Err(Error::Serialization(format!(
            "expected {want:?} payload, found {:?}",
            header.kind
        )));
    }
    Ok((header, payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tier1::GopSignature;

    #[test]
    fn mirror_trailer_keeps_crop_scene_selection() {
        use crate::tier2::SceneHash;
        let fp = Tier2Fingerprint {
            scenes: (0..20_000)
                .map(|i| SceneHash {
                    timestamp_ms: i * 1000,
                    phash: 0xf0f0_f0f0_f0f0_f0f0 ^ i,
                })
                .collect(),
        };
        let crops: Vec<_> = fp.scenes.iter().map(|s| [s.phash; 2]).collect();
        let mirrors: Vec<_> = fp.scenes.iter().map(|s| [!s.phash; 3]).collect();
        let (old, old_count) = encode_tier2_with_crops(&fp, &crops).unwrap();
        assert!(old.len() <= SCENE_SELECTION_BUDGET_BYTES);
        let (legacy, old_crops, empty) = decode_tier2_with_views(&old).unwrap();
        assert!(empty.is_empty());
        let (bytes, count) = encode_tier2_with_views(&fp, &crops, &mirrors).unwrap();
        assert_eq!(count, old_count);
        assert!(bytes.len() <= TIER2_BUDGET_BYTES);
        let (actual, actual_crops, actual_mirrors) = decode_tier2_with_views(&bytes).unwrap();
        assert_eq!(actual, legacy);
        assert_eq!(actual_crops, old_crops);
        for (scene, hashes) in actual.scenes.iter().zip(actual_mirrors) {
            assert_eq!(hashes, [!scene.phash; 3]);
        }
        assert_eq!(
            decode_tier2_with_crops(&bytes).unwrap(),
            (actual, actual_crops)
        );
        let mut truncated = bytes.clone();
        truncated.pop();
        assert!(decode_tier2_with_views(&truncated).is_err());
        assert!(encode_tier2_with_views(&fp, &crops, &mirrors[1..]).is_err());
    }

    /// The length-prefix read gives the same scene count as a full decode (one- and multi-byte
    /// prefixes, with and without crop and mirror trailers, budget-sampled blobs).
    #[test]
    fn tier2_scene_count_matches_the_full_decode() {
        use crate::tier2::SceneHash;
        for n in [0u64, 1, 127, 128, 300, 20_000] {
            let fp = Tier2Fingerprint {
                scenes: (0..n)
                    .map(|i| SceneHash {
                        timestamp_ms: i * 1000,
                        phash: 0x0f0f_0f0f_0f0f_0f0f ^ i,
                    })
                    .collect(),
            };
            let crops: Vec<_> = fp.scenes.iter().map(|s| [s.phash; 2]).collect();
            let mirrors: Vec<_> = fp.scenes.iter().map(|s| [!s.phash; 3]).collect();
            for bytes in [
                encode_tier2_with_crops(&fp, &[]).unwrap().0,
                encode_tier2_with_crops(&fp, &crops).unwrap().0,
                encode_tier2_with_views(&fp, &crops, &mirrors).unwrap().0,
            ] {
                assert_eq!(
                    tier2_scene_count(&bytes).unwrap(),
                    decode_tier2_with_views(&bytes).unwrap().0.len(),
                    "{n} scenes"
                );
            }
        }
        let tier1 = wrap(PayloadKind::Tier1Global, &[0]);
        assert!(tier2_scene_count(&tier1).is_err());
        assert!(tier2_scene_count(&MAGIC).is_err());
    }

    #[test]
    fn payload_kind_round_trips_through_byte() {
        for kind in [PayloadKind::Tier1Global, PayloadKind::Tier2Temporal] {
            assert_eq!(PayloadKind::from_byte(kind as u8).unwrap(), kind);
        }
    }

    #[test]
    fn payload_kind_rejects_unknown_byte() {
        assert!(PayloadKind::from_byte(0).is_err());
        assert!(PayloadKind::from_byte(3).is_err());
    }

    #[test]
    fn split_round_trips_wrap() {
        let wrapped = wrap(PayloadKind::Tier2Temporal, &[1, 2, 3]);
        let (header, payload) = split(&wrapped).unwrap();
        assert_eq!(header.version, FORMAT_VERSION);
        assert_eq!(header.kind, PayloadKind::Tier2Temporal);
        assert_eq!(payload, &[1, 2, 3]);
    }

    #[test]
    fn encode_decode_tier1_round_trip() {
        use dupesift_core::types::Codec;
        let fp = Tier1Fingerprint {
            duration_ms: 1000,
            codec: Codec::H264,
            gop: GopSignature {
                keyframe_count: 5,
                mean_gop_ms: 200,
                max_gop_ms: 300,
            },
            global_phash: 0x1234_5678_9ABC_DEF0,
        };
        let encoded = encode_tier1_with_crops(&fp, None).unwrap();

        let header = peek_header(&encoded).unwrap();
        assert_eq!(header.version, FORMAT_VERSION);
        assert_eq!(header.kind, PayloadKind::Tier1Global);

        let decoded = decode(&encoded).unwrap();
        match decoded {
            Fingerprint::Tier1(decoded_fp) => assert_eq!(decoded_fp, fp),
            Fingerprint::Tier2(_) => panic!("Expected Tier1 fingerprint"),
        }

        let decoded_tier1 = decode_tier1(&encoded).unwrap();
        assert_eq!(decoded_tier1, fp);
    }

    #[test]
    fn encode_decode_tier2_round_trip() {
        use crate::tier2::SceneHash;
        let fp = Tier2Fingerprint {
            scenes: vec![
                SceneHash {
                    timestamp_ms: 100,
                    phash: 1,
                },
                SceneHash {
                    timestamp_ms: 200,
                    phash: 2,
                },
            ],
        };
        let encoded = encode_tier2(&fp).unwrap();

        let header = peek_header(&encoded).unwrap();
        assert_eq!(header.version, FORMAT_VERSION);
        assert_eq!(header.kind, PayloadKind::Tier2Temporal);

        let decoded = decode(&encoded).unwrap();
        match decoded {
            Fingerprint::Tier2(decoded_fp) => assert_eq!(decoded_fp.scenes.len(), 2),
            Fingerprint::Tier1(_) => panic!("Expected Tier2 fingerprint"),
        }

        let decoded_tier2 = decode_tier2(&encoded).unwrap();
        assert_eq!(decoded_tier2.scenes.len(), 2);
    }

    #[test]
    fn tier2_encoding_enforces_budget_and_spans_long_video() {
        use crate::tier2::SceneHash;
        let fp = Tier2Fingerprint {
            scenes: (0..20_000)
                .map(|i| SceneHash {
                    timestamp_ms: i * 2_500,
                    phash: if i % 2 == 0 { 0 } else { u64::MAX },
                })
                .collect(),
        };
        let (encoded, stored_scenes) = encode_tier2_with_crops(&fp, &[]).unwrap();
        assert!(encoded.len() <= SCENE_SELECTION_BUDGET_BYTES);
        assert!(stored_scenes < fp.len());
        let decoded = decode_tier2(&encoded).unwrap();
        assert_eq!(decoded.scenes.first(), fp.scenes.first());
        assert_eq!(decoded.scenes.last(), fp.scenes.last());
    }

    #[test]
    fn crop_hashes_round_trip_and_follow_scene_compaction() {
        use crate::tier2::SceneHash;
        let fp = Tier2Fingerprint {
            scenes: (0..20_000)
                .map(|i| SceneHash {
                    timestamp_ms: i * 1_000,
                    phash: i.wrapping_mul(0x9E37_79B9_7F4A_7C15),
                })
                .collect(),
        };
        let crops: Vec<CropHashes> = (0..20_000).map(|i| [i, !i]).collect();
        let (encoded, stored) = encode_tier2_with_crops(&fp, &crops).unwrap();
        assert!(encoded.len() <= SCENE_SELECTION_BUDGET_BYTES);
        assert!(stored < fp.len());
        let (decoded, decoded_crops) = decode_tier2_with_crops(&encoded).unwrap();
        assert_eq!(decoded.len(), stored);
        assert_eq!(decoded_crops.len(), stored);
        for (scene, crop) in decoded.scenes.iter().zip(&decoded_crops) {
            let i = scene.timestamp_ms / 1_000;
            assert_eq!(*crop, [i, !i], "crop hashes stay with their scene");
        }
        // 해시를 몰라도 기존 지문은 그대로 읽힌다.
        assert_eq!(decode_tier2(&encoded).unwrap(), decoded);
        assert!(encode_tier2_with_crops(&fp, &crops[1..]).is_err());

        let (plain, _) = encode_tier2_with_crops(&decoded, &[]).unwrap();
        assert!(decode_tier2_with_crops(&plain).unwrap().1.is_empty());
    }

    #[test]
    fn tier1_crop_and_mirror_hashes_round_trip() {
        use dupesift_core::types::Codec;
        let fp = Tier1Fingerprint {
            duration_ms: 1000,
            codec: Codec::H264,
            gop: GopSignature {
                keyframe_count: 5,
                mean_gop_ms: 200,
                max_gop_ms: 300,
            },
            global_phash: 7,
        };
        let encoded = encode_tier1_with_crops(&fp, Some([1, 2])).unwrap();
        assert_eq!(
            decode_tier1_with_crops(&encoded).unwrap(),
            (fp.clone(), Some([1, 2]))
        );
        assert_eq!(decode_tier1(&encoded).unwrap(), fp);

        let mirrors = Some([3, 4, 5]);
        let reflected = encode_tier1_with_views(&fp, Some([1, 2]), mirrors).unwrap();
        assert_eq!(
            decode_tier1_with_views(&reflected).unwrap(),
            (fp.clone(), Some([1, 2]), mirrors)
        );
        assert_eq!(decode_tier1(&reflected).unwrap(), fp);
        let plain = encode_tier1_with_crops(&fp, None).unwrap();
        assert_eq!(decode_tier1_with_crops(&plain).unwrap(), (fp, None));
    }

    #[test]
    fn peek_header_error_paths() {
        assert!(peek_header(&[0; 5]).is_err());

        let bad_magic = [0x00, 0x00, 0x00, 0x00, 0x01, 0x01];
        assert!(peek_header(&bad_magic).is_err());

        let zero_ver = [0x44, 0x50, 0x53, 0x46, 0x00, 0x01];
        assert!(peek_header(&zero_ver).is_err());

        let future_ver = [0x44, 0x50, 0x53, 0x46, FORMAT_VERSION + 1, 0x01];
        assert!(peek_header(&future_ver).is_err());

        let bad_kind = [0x44, 0x50, 0x53, 0x46, 0x01, 0x03];
        assert!(peek_header(&bad_kind).is_err());
    }
}
