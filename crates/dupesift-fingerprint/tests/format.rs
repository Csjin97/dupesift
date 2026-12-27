use dupesift_core::{Codec, VideoDuration};
use dupesift_fingerprint::format::{
    self, FORMAT_VERSION, Fingerprint, HEADER_LEN, MAGIC, PayloadKind,
};
use dupesift_fingerprint::tier1::{Tier1Fingerprint, build_tier1};
use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};

fn sample_tier1() -> Tier1Fingerprint {
    build_tier1(
        VideoDuration::from_millis(1_480),
        Codec::H264,
        &[500, 500, 480],
        &[],
    )
}

fn sample_tier2() -> Tier2Fingerprint {
    Tier2Fingerprint {
        scenes: vec![
            SceneHash {
                timestamp_ms: 0,
                phash: 0xDEAD_BEEF_0000_0001,
            },
            SceneHash {
                timestamp_ms: 500,
                phash: 0x0102_0304_0506_0708,
            },
        ],
    }
}

#[test]
fn dupesift_format_8_rejects_other_magic_and_future_versions() {
    assert_eq!(MAGIC, *b"DPSF");
    assert_eq!(FORMAT_VERSION, 8);
    let tier1 = sample_tier1();
    let bytes = format::encode_tier1_with_crops(&tier1, None).unwrap();
    assert_eq!(&bytes[HEADER_LEN..], tier1.to_bytes().unwrap());
    // Older DPSF envelopes remain decodable for offline tools while active libraries go
    // through the explicit rebuild gate.
    for prev_ver in 1..FORMAT_VERSION {
        let mut prev = bytes.clone();
        prev[4] = prev_ver;
        assert_eq!(format::decode_tier1(&prev).unwrap(), tier1);
    }
    // vidcull AVSF blobs are foreign even when their version byte is 1..=5.
    let mut avsf = bytes.clone();
    avsf[0..4].copy_from_slice(b"AVSF");
    for version in [1, 2, 3, 4, 5] {
        avsf[4] = version;
        assert!(format::decode_tier1(&avsf).is_err());
    }
    let mut future = bytes;
    future[4] = FORMAT_VERSION + 1;
    assert!(format::decode_tier1(&future).is_err());
}

#[test]
fn tier1_round_trips_through_envelope() {
    let fp = sample_tier1();
    let bytes = format::encode_tier1_with_crops(&fp, None).unwrap();
    let decoded = format::decode_tier1(&bytes).unwrap();
    assert_eq!(fp, decoded);
}

#[test]
fn tier2_round_trips_through_envelope() {
    let fp = sample_tier2();
    let bytes = format::encode_tier2(&fp).unwrap();
    let decoded = format::decode_tier2(&bytes).unwrap();
    assert_eq!(fp, decoded);
}

#[test]
fn header_carries_magic_version_and_kind() {
    let bytes = format::encode_tier1_with_crops(&sample_tier1(), None).unwrap();
    assert!(bytes.len() >= HEADER_LEN);
    assert_eq!(&bytes[0..4], &MAGIC);
    assert_eq!(bytes[4], FORMAT_VERSION);
    assert_eq!(bytes[5], PayloadKind::Tier1Global as u8);

    let bytes2 = format::encode_tier2(&sample_tier2()).unwrap();
    assert_eq!(bytes2[5], PayloadKind::Tier2Temporal as u8);
}

#[test]
fn envelope_overhead_is_exactly_the_header() {
    let fp = sample_tier1();
    let payload = fp.to_bytes().unwrap();
    let enveloped = format::encode_tier1_with_crops(&fp, None).unwrap();
    assert_eq!(enveloped.len(), HEADER_LEN + payload.len());
    assert_eq!(&enveloped[HEADER_LEN..], payload.as_slice());
}

#[test]
fn peek_header_reports_kind_and_version_without_decoding() {
    let bytes = format::encode_tier2(&sample_tier2()).unwrap();
    let header = format::peek_header(&bytes).unwrap();
    assert_eq!(header.version, FORMAT_VERSION);
    assert_eq!(header.kind, PayloadKind::Tier2Temporal);
}

#[test]
fn generic_decode_dispatches_to_the_right_variant() {
    let t1 = format::encode_tier1_with_crops(&sample_tier1(), None).unwrap();
    let t2 = format::encode_tier2(&sample_tier2()).unwrap();

    match format::decode(&t1).unwrap() {
        Fingerprint::Tier1(fp) => assert_eq!(fp, sample_tier1()),
        Fingerprint::Tier2(_) => panic!("tier1 blob decoded as tier2"),
    }
    match format::decode(&t2).unwrap() {
        Fingerprint::Tier2(fp) => assert_eq!(fp, sample_tier2()),
        Fingerprint::Tier1(_) => panic!("tier2 blob decoded as tier1"),
    }
}

#[test]
fn typed_decode_rejects_the_other_kind() {
    let t2 = format::encode_tier2(&sample_tier2()).unwrap();
    assert!(format::decode_tier1(&t2).is_err());

    let t1 = format::encode_tier1_with_crops(&sample_tier1(), None).unwrap();
    assert!(format::decode_tier2(&t1).is_err());
}

#[test]
fn rejects_bad_magic() {
    let mut bytes = format::encode_tier1_with_crops(&sample_tier1(), None).unwrap();
    bytes[0] ^= 0xFF;
    assert!(format::decode(&bytes).is_err());
    assert!(format::peek_header(&bytes).is_err());
}

#[test]
fn rejects_blob_shorter_than_header() {
    for n in 0..HEADER_LEN {
        let short = vec![0u8; n];
        assert!(
            format::peek_header(&short).is_err(),
            "len {n} should be too short for a header"
        );
        assert!(format::decode(&short).is_err());
    }
}

#[test]
fn rejects_future_format_version() {
    let mut bytes = format::encode_tier1_with_crops(&sample_tier1(), None).unwrap();
    bytes[4] = FORMAT_VERSION + 1;
    let err = format::decode(&bytes).expect_err("future version must be rejected");
    let msg = err.to_string();
    assert!(
        msg.contains(&(FORMAT_VERSION + 1).to_string()),
        "error should name the unsupported version: {msg}"
    );
    assert!(format::peek_header(&bytes).is_err());
}

#[test]
fn rejects_zero_version() {
    let mut bytes = format::encode_tier1_with_crops(&sample_tier1(), None).unwrap();
    bytes[4] = 0;
    assert!(format::decode(&bytes).is_err());
}

#[test]
fn rejects_unknown_payload_kind() {
    let mut bytes = format::encode_tier1_with_crops(&sample_tier1(), None).unwrap();
    bytes[5] = 0xEE;
    assert!(format::decode(&bytes).is_err());
    assert!(format::peek_header(&bytes).is_err());
}

#[test]
fn corrupt_payload_surfaces_an_error() {
    let mut bytes = format::encode_tier2(&sample_tier2()).unwrap();
    bytes.truncate(HEADER_LEN + 1);
    assert!(format::decode_tier2(&bytes).is_err());
}

#[test]
fn golden_motion_v8_bounded_and_truncation_rejected() {
    use dupesift_fingerprint::inset::{MAX_STEPS, MotionBuilder, STRIDE};
    let fp = sample_tier2();
    let (base, _) =
        format::encode_tier2_with_views(&fp, &[Default::default(); 2], &[Default::default(); 2])
            .unwrap();
    let mut builder = MotionBuilder::default();
    for t in 0..100u8 {
        builder.push(u64::from(t) * 1000, 24, 24, &[t * 2; 576]);
    }
    let mut bytes = builder.append(base.clone());
    assert_eq!(&bytes[base.len()..base.len() + 4], b"PIP6");
    let trailer = &bytes[base.len() + 4..];
    assert_eq!(trailer[0], 60);
    // Delta +1 maps to code 2, yielding 0b10101010 in each packed byte.
    assert_eq!(trailer.len(), 1 + 540 * 17 + 4);
    for block in trailer[1..trailer.len() - 4].chunks_exact(17) {
        assert_eq!(block[0], 2);
        assert_eq!(&block[1..], &[0xaa; 16]);
    }
    for version in 6..FORMAT_VERSION {
        let mut prev = bytes.clone();
        prev[4] = version;
        assert_eq!(
            format::decode_motion(&prev).unwrap(),
            format::decode_motion(&bytes).unwrap()
        );
    }
    let mut old = base.clone();
    old[4] = 5;
    old.extend_from_slice(b"PIP5");
    old.extend(vec![129; MAX_STEPS * STRIDE]);
    assert_eq!(
        format::decode_motion(&old).unwrap(),
        format::decode_motion(&bytes).unwrap()
    );
    let mut damaged = bytes.clone();
    damaged[base.len() + 6] ^= 1;
    assert!(format::decode_motion(&damaged).is_err());
    assert!(format::decode_tier2_with_views(&damaged).is_err());
    assert_eq!(
        format::decode_motion(&bytes).unwrap(),
        vec![129; MAX_STEPS * STRIDE]
    );
    assert_eq!(format::decode_tier2_with_views(&bytes).unwrap().0, fp);
    bytes.pop();
    assert!(format::decode_motion(&bytes).is_err());
    assert!(format::decode_tier2_with_views(&bytes).is_err());
}

#[test]
fn golden_empty_tier1_bytes() {
    let fp = build_tier1(VideoDuration::from_millis(0), Codec::H264, &[], &[]);
    let bytes = format::encode_tier1_with_crops(&fp, None).unwrap();
    let expected = [
        0x44, 0x50, 0x53, 0x46, 0x08, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    assert_eq!(bytes, expected);
    assert_eq!(format::decode_tier1(&bytes).unwrap(), fp);
}

#[test]
fn golden_empty_tier2_bytes() {
    let fp = Tier2Fingerprint::default();
    let bytes = format::encode_tier2(&fp).unwrap();
    let expected = [0x44, 0x50, 0x53, 0x46, 0x08, 0x02, 0x00];
    assert_eq!(bytes, expected);
    assert_eq!(format::decode_tier2(&bytes).unwrap(), fp);
}

/// 64x36 고정 프레임 4장(가로 기울기, 세로 기울기, 체커, 반전 가로 기울기). 서로 다른 장면이 되게 한다.
fn golden_frame_pixels() -> Vec<Vec<u8>> {
    let (w, h) = (64usize, 36usize);
    let mut out = Vec::new();
    for kind in 0..4 {
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let v = match kind {
                    0 => x * 255 / (w - 1),
                    1 => y * 255 / (h - 1),
                    2 => {
                        if (x / 8 + y / 6) % 2 == 0 {
                            230
                        } else {
                            20
                        }
                    }
                    _ => 255 - x * 255 / (w - 1),
                };
                px.push(u8::try_from(v).expect("pixel fits"));
            }
        }
        out.push(px);
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// 고정 프레임에서 만든 비어 있지 않은 Tier1·Tier2의 인코딩 바이트. pHash(SIMD 포함)·장면 분할·
/// 직렬화 중 하나라도 바뀌면 기존 DB 지문과의 비교가 틀어지므로, 바꿀 때만 이 값을 의도적으로 갱신한다.
/// CPU 기능과 무관하게 같은 값이어야 한다.
#[test]
fn golden_nonempty_tier1_and_tier2_bytes() {
    use dupesift_fingerprint::tier1::GrayFrame;
    use dupesift_fingerprint::tier2::{Tier2Builder, TimedFrame};

    let pixels = golden_frame_pixels();
    let frames: Vec<GrayFrame<'_>> = pixels
        .iter()
        .map(|p| GrayFrame {
            width: 64,
            height: 36,
            pixels: p,
        })
        .collect();
    let tier1 = build_tier1(
        VideoDuration::from_millis(10_000),
        Codec::H264,
        &[2_500, 2_500, 2_500, 2_500],
        &frames,
    );
    let mut builder = Tier2Builder::new();
    for (frame, timestamp_ms) in frames.iter().zip([0_u64, 2_500, 5_000, 7_500]) {
        builder.push(&TimedFrame {
            timestamp_ms,
            frame: *frame,
        });
    }
    let tier2 = builder.finish();

    let tier1_bytes = format::encode_tier1_with_crops(&tier1, None).unwrap();
    let tier2_bytes = format::encode_tier2(&tier2).unwrap();
    assert_eq!(
        hex(&tier1_bytes),
        "445053460801904e0004c413c41382c4d682daabf5bed701",
        "tier1 golden"
    );
    assert_eq!(
        hex(&tier2_bytes),
        "4450534608020400aad5aaedadb59591aa01c413c3fc8fe089e5b594d70188278285f686d0bbd5eebb01cc3ad5abd786d2cacae2d501",
        "tier2 golden"
    );
    assert_eq!(format::decode_tier1(&tier1_bytes).unwrap(), tier1);
    assert_eq!(format::decode_tier2(&tier2_bytes).unwrap(), tier2);
}
