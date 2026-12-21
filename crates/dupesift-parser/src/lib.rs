#![allow(missing_docs)]
#![forbid(unsafe_code)]

mod bounded;
pub mod cancel;
mod container_math;
pub mod decode;
pub mod fallback;
#[path = "hevc/params.rs"]
pub mod hevc;
#[path = "h264/bitstream.rs"]
mod hevc_bitstream;
pub mod mkv;
pub mod mp4;
mod probe;
pub mod sparse;

pub use cancel::Cancel;
pub use decode::{
    DecodedVideo, decode_sparse_budgets_streaming_preprobed_with_hwaccel,
    probe_and_decode_sparse_budgets_streaming_with_hwaccel,
};
pub use fallback::full_grid_len;
pub use probe::{ContainerKind, VideoMetadata, container_kind_from_path, probe};
