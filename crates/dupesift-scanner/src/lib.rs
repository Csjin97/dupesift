#![allow(missing_docs)]
#![forbid(unsafe_code)]

mod fingerprint;
mod options;
mod walk;

pub use fingerprint::FsFingerprint;
pub use options::{ScanOptions, default_excluded_dirs, default_video_extensions};
pub use walk::{DirectoryEntry, ScanEntry, read_directory};
