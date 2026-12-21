#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrayscaleFrame {
    pub width: u32,
    pub height: u32,
    pub timestamp_ms: u64,
    pub pixels: Vec<u8>,
}
