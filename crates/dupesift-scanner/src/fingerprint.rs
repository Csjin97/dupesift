#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FsFingerprint {
    pub size_bytes: u64,
    pub mtime_ns: i128,
    pub inode: Option<u64>,
}
