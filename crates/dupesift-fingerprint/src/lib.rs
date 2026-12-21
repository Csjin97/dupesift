#![allow(missing_docs)]
#![forbid(unsafe_code)]

pub mod cache;
pub mod content_hash;
mod dct_basis;
pub mod format;
pub mod inset;
pub mod normalize;
mod simd;
pub mod tier1;
pub mod tier2;

pub use cache::{CacheKey, CachedHash, ContentHashCache, hash_file_cached};
pub use content_hash::{
    CHUNK_SIZE, hash_file, hash_file_cancellable, hash_file_cancellable_observed, hash_reader,
    hash_reader_cancellable, hash_reader_cancellable_observed,
};
pub use content_hash::{
    QUICK_HASH_VERSION, QUICK_HASH_WHOLE_FILE_MAX, quick_and_full_hash_file, quick_hash_file,
};
pub use format::{
    FORMAT_VERSION, Fingerprint, HEADER_LEN, Header, MAGIC, PayloadKind, decode_tier1_with_crops,
    decode_tier2_with_crops, encode_tier1_with_crops, encode_tier2_with_crops,
    encode_tier2_with_scene_count,
};
pub use normalize::{BorderTracker, DEFAULT_BAR_LIMIT, trim_uniform_borders};
pub use tier1::{
    CROP_PERCENTS, CropHashes, FrameHashes, GopSignature, GrayFrame, MirrorHashes, Region,
    Tier1Builder, Tier1Fingerprint, build_tier1, dct_energy, hamming_distance,
    hamming_distance_batch, laplacian_variance, region_views,
};
pub use tier2::{
    SEQUENCE_STABILITY_THRESHOLD, SceneHash, TIER2_BUDGET_BYTES, Tier2Builder, Tier2Fingerprint,
    TimedFrame, build_tier2, sample_indices, sequence_similarity, temporal_flow_similarity,
    temporal_flow_similarity_scenes,
};
