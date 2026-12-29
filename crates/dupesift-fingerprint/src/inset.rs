//! Bounded one-Hz motion descriptors for an inset and its uncropped source.
use crate::tier2::TIER2_BUDGET_BYTES;

pub const CELLS: usize = 64;
pub const STRIDE: usize = 9 * CELLS;
pub const MAX_STEPS: usize = 60;
use std::borrow::Cow;

// PIP6, step count, 9 blocks per step, then a four-byte payload checksum.
// A block starts with its width and stores eight groups of eight codes,
// least significant bits first. A zero-width block has no payload.
const TAG: &[u8; 4] = b"PIP6";

fn pack(changes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(changes.len());
    out.extend_from_slice(TAG);
    out.push(u8::try_from(changes.len() / STRIDE).expect("bounded motion steps"));
    for block in changes.chunks_exact(CELLS) {
        let codes = std::array::from_fn::<_, CELLS, _>(|i| {
            let delta = i16::from(block[i]) - 128;
            u8::try_from((delta << 1) ^ (delta >> 7)).expect("zigzag byte")
        });
        let width = 8 - codes.iter().copied().max().unwrap_or(0).leading_zeros();
        out.push(u8::try_from(width).expect("byte width"));
        if width != 0 {
            for group in codes.chunks_exact(8) {
                let word = group
                    .iter()
                    .rev()
                    .fold(0u64, |acc, &v| (acc << width) | u64::from(v));
                out.extend_from_slice(&word.to_le_bytes()[..width as usize]);
            }
        }
    }
    let hash = blake3::hash(&out[4..]);
    out.extend_from_slice(&hash.as_bytes()[..4]);
    out
}

/// Validate the block boundaries without expanding motion for ordinary pHash reads.
pub(crate) fn read(trailer: &[u8], version: u8, expand: bool) -> Option<Cow<'_, [u8]>> {
    if version == 5 {
        let data = trailer.strip_prefix(b"PIP5")?;
        return ((20 * STRIDE..=MAX_STEPS * STRIDE).contains(&data.len())
            && data.len().is_multiple_of(STRIDE))
        .then_some(Cow::Borrowed(data));
    }
    if !(6..=crate::format::FORMAT_VERSION).contains(&version) {
        return None;
    }
    // Raw fallback uses a three-byte marker and one length byte, so even
    // a v5 trailer that exactly filled the budget still fits.
    if let Some(raw) = trailer.strip_prefix(b"PR6") {
        let (&steps, data) = raw.split_first()?;
        return ((20..=MAX_STEPS).contains(&usize::from(steps))
            && data.len() == usize::from(steps) * STRIDE)
            .then_some(Cow::Borrowed(data));
    }
    let bytes = trailer.strip_prefix(TAG)?;
    let (body, checksum) = bytes.split_at(bytes.len().checked_sub(4)?);
    let (&steps, mut blocks) = body.split_first()?;
    let len = usize::from(steps) * STRIDE;
    if !(20..=MAX_STEPS).contains(&usize::from(steps))
        || bytes.len() >= len
        || &blake3::hash(body).as_bytes()[..4] != checksum
    {
        return None;
    }
    let mut out = Vec::with_capacity(if expand { len } else { 0 });
    for _ in 0..len / CELLS {
        let (&width, rest) = blocks.split_first()?;
        if width > 8 {
            return None;
        }
        let n = usize::from(width);
        let (payload, tail) = rest.split_at_checked(n * 8)?;
        blocks = tail;
        if !expand {
            continue;
        }
        if n == 0 {
            out.resize(out.len() + CELLS, 128);
            continue;
        }
        for group in payload.chunks_exact(n) {
            let mut buffer = [0u8; 8];
            buffer[..n].copy_from_slice(group);
            let mut word = u64::from_le_bytes(buffer);
            for _ in 0..8 {
                let code = word.to_le_bytes()[0] & (u8::MAX >> (8 - width));
                out.push(if code & 1 == 0 {
                    128 + code / 2
                } else {
                    127 - code / 2
                });
                word >>= width;
            }
        }
    }
    blocks.is_empty().then_some(Cow::Owned(out))
}

#[derive(Default)]
pub struct MotionBuilder {
    previous: Option<(u64, Box<[u8; STRIDE]>)>,
    changes: Vec<u8>,
    stopped: bool,
}

impl MotionBuilder {
    pub fn push(&mut self, ms: u64, width: u32, height: u32, pixels: &[u8]) {
        if self.stopped || self.changes.len() >= MAX_STEPS * STRIDE {
            return;
        }
        if let Some((last, _)) = self.previous.as_ref() {
            let gap = ms.saturating_sub(*last);
            if gap < 900 {
                return;
            }
            if gap > 1_200 {
                self.stopped = true;
                return;
            }
        }
        let (w, h) = (width as usize, height as usize);
        if w < 24 || h < 24 || w.checked_mul(h) != Some(pixels.len()) {
            return;
        }
        let mut grid = Box::new([0; STRIDE]);
        for (view, dst) in grid.chunks_exact_mut(CELLS).enumerate() {
            let bounds = |size: usize, far: bool| {
                if view == 0 {
                    return (0, size);
                }
                let span = size / if view <= 4 { 3 } else { 2 };
                let margin = size / 32;
                (if far { size - margin - span } else { margin }, span)
            };
            let (x, dx) = bounds(w, view.wrapping_sub(1) & 1 != 0);
            let (y, dy) = bounds(h, view.wrapping_sub(1) & 2 != 0);
            for (i, cell) in dst.iter_mut().enumerate() {
                let (col, line) = (i % 8, i / 8);
                let left = x + col * dx / 8;
                let right = x + (col + 1) * dx / 8;
                let top = y + line * dy / 8;
                let bottom = y + (line + 1) * dy / 8;
                let mut sum = 0u64;
                for row in top..bottom {
                    sum += pixels[row * w + left..row * w + right]
                        .iter()
                        .map(|&b| u64::from(b))
                        .sum::<u64>();
                }
                *cell = u8::try_from(sum / ((right - left) * (bottom - top)) as u64).unwrap_or(255);
            }
        }
        if let Some((_, prev)) = self.previous.replace((ms, grid)) {
            let now = &self.previous.as_ref().expect("just replaced").1;
            self.changes
                .extend(now.iter().zip(prev.iter()).map(|(&a, &b)| {
                    u8::try_from(i16::midpoint(i16::from(a) - i16::from(b), 256)).unwrap_or(128)
                }));
        }
    }

    /// Append only to a complete partial fingerprint with crops and mirrors.
    #[must_use]
    pub fn append(self, mut blob: Vec<u8>) -> Vec<u8> {
        if self.changes.len() >= 20 * STRIDE
            && blob.len() + 4 + self.changes.len() <= TIER2_BUDGET_BYTES
        {
            let packed = pack(&self.changes);
            if packed.len() < 4 + self.changes.len() {
                blob.extend(packed);
            } else {
                blob.extend_from_slice(b"PR6");
                blob.push(u8::try_from(self.changes.len() / STRIDE).expect("bounded motion steps"));
                blob.extend(self.changes);
            }
        }
        blob
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(changes: &[u8], base: usize) -> Vec<u8> {
        MotionBuilder {
            changes: changes.to_vec(),
            ..MotionBuilder::default()
        }
        .append(vec![0; base])
    }

    #[test]
    fn mixed_widths_and_all_byte_values_round_trip() {
        for steps in [20, 21, MAX_STEPS] {
            let mut input = vec![128; steps * STRIDE];
            for (i, b) in input[..256].iter_mut().enumerate() {
                *b = u8::try_from(i).unwrap();
            }
            for width in 1..=8 {
                let start = (4 + width) * CELLS;
                input[start..start + CELLS].fill(128 - (1 << (width - 1)));
            }
            let bytes = encode(&input, 0);
            assert!(bytes.starts_with(TAG));
            assert_eq!(read(&bytes, 6, true).unwrap(), input);
            assert!(read(&bytes, 6, false).unwrap().is_empty());
            assert!(read(&bytes, 5, true).is_none());
        }
    }

    #[test]
    fn raw_fallback_and_v5_budget_boundary_preserve_samples() {
        let raw = vec![255; MAX_STEPS * STRIDE];
        let base = TIER2_BUDGET_BYTES - 4 - raw.len();
        let encoded = encode(&raw, base);
        assert_eq!(encoded.len(), TIER2_BUDGET_BYTES);
        let trailer = &encoded[base..];
        assert!(trailer.starts_with(b"PR6"));
        assert_eq!(read(trailer, 6, true).unwrap(), raw);
        assert!(read(&trailer[..trailer.len() - STRIDE], 6, true).is_none());
        assert_eq!(encode(&vec![128; raw.len()], base + 1).len(), base + 1);
        assert!(encode(&raw[..19 * STRIDE], 0).is_empty());
    }

    #[test]
    fn invalid_counts_widths_and_extra_blocks_fail_even_with_valid_checksum() {
        let original = encode(&vec![128; 20 * STRIDE], 0);
        for (pos, value) in [(4, 19), (4, 61), (5, 9), (5, 8), (5, 1)] {
            let mut bytes = original.clone();
            bytes[pos] = value;
            bytes.truncate(bytes.len() - 4);
            let hash = blake3::hash(&bytes[4..]);
            bytes.extend_from_slice(&hash.as_bytes()[..4]);
            assert!(read(&bytes, 6, true).is_none());
            assert!(read(&bytes, 6, false).is_none());
        }
    }
}
