use crate::{NormalizedPath, Result, decode, encode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum ChangeKind {
    Upsert = 1,
    Remove = 2,
    Densify = 3,
    ForceUpsert = 4,
    PartialFingerprint = 5,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeTask {
    pub path: NormalizedPath,
    pub change: ChangeKind,
    #[serde(skip)]
    pub size_bytes: i64,
}

impl ChangeTask {
    pub fn to_payload(&self) -> Result<Vec<u8>> {
        encode(self)
    }

    pub fn from_payload(bytes: &[u8]) -> Result<Self> {
        decode(bytes)
    }
}
