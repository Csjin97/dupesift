use dupesift_core::{
    Blake3Hash, Codec, FileId, NormalizedPath, Resolution, VideoDuration, decode, encode,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileRecord {
    id: FileId,
    path: NormalizedPath,
    content_hash: Blake3Hash,
    duration: VideoDuration,
    resolution: Resolution,
    codec: Codec,
}

fn sample_record() -> FileRecord {
    let mut hash_bytes = [0u8; 32];
    for (i, b) in hash_bytes.iter_mut().enumerate() {
        *b = u8::try_from(i * 7 % 251).expect("fits in u8");
    }
    FileRecord {
        id: FileId(987_654),
        path: NormalizedPath::new(r"D:\library\holiday\beach.mp4"),
        content_hash: Blake3Hash::from_bytes(hash_bytes),
        duration: VideoDuration::from_secs_f64(125.5),
        resolution: Resolution::new(3840, 2160),
        codec: Codec::H265,
    }
}

#[test]
fn composite_record_round_trips_through_public_api() {
    let original = sample_record();
    let bytes = encode(&original).expect("encode");
    let decoded: FileRecord = decode(&bytes).expect("decode");
    assert_eq!(decoded, original);
}
