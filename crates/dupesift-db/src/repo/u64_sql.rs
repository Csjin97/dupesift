pub(super) fn to_i64(value: u64) -> i64 {
    i64::from_ne_bytes(value.to_ne_bytes())
}

pub(super) fn from_i64(value: i64) -> u64 {
    u64::from_ne_bytes(value.to_ne_bytes())
}
