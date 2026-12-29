//! Per-file embedding sequence: static-frame reuse (S3), batching, L2 normalization and int8 storage.
//!
//! Allow one approximate copy per nonblank pHash run. Refresh the third sample,
//! then reuse only identical RGB frames so small movements survive long runs.

use dupesift_core::{Error, Result};

#[cfg(test)]
use super::model::EMBEDDING_DIMS;
#[cfg(test)]
use super::preprocess::CHW_FLOATS;

/// The model call: `n` CHW tensors in, `n * 512` floats out.
pub type InferFn<'a> = dyn FnMut(&[f32], usize) -> Result<Vec<f32>> + 'a;

/// Stored value = int8 * `INT8_SCALE`. Embeddings are L2-normalized, so components lie in [-1, 1].
pub const INT8_SCALE: f32 = 1.0 / 127.0;

pub fn l2_normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > f32::EPSILON {
        for x in v {
            *x /= norm;
        }
    }
}

/// int8 bytes of one normalized embedding (`round(x * 127)`, clamped to [-127, 127]).
pub fn quantize_into(v: &[f32], out: &mut Vec<u8>) {
    out.extend(v.iter().map(|x| {
        #[allow(clippy::cast_possible_truncation)]
        let q = (x / INT8_SCALE).round().clamp(-127.0, 127.0) as i8;
        q.to_le_bytes()[0]
    }));
}

/// Float values of a stored blob, `dims` per sample.
#[cfg(test)]
#[must_use]
pub(crate) fn dequantize(blob: &[u8], scale: f32) -> Vec<f32> {
    blob.iter()
        .map(|b| f32::from(i8::from_le_bytes([*b])) * scale)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Infer,
    Copy,
}

/// Builds one file's int8 sequence.
pub struct SequenceAssembler {
    batch_size: usize,
    input_floats: usize,
    embedding_dims: usize,
    resolved: Vec<u8>,
    slots: Vec<Slot>,
    batch: Vec<f32>,
    batch_len: usize,
    last_rgb: Option<blake3::Hash>,
    phashes: Vec<u64>,
    samples: u32,
    reused: u32,
}

impl SequenceAssembler {
    #[cfg(test)]
    #[must_use]
    fn new(batch_size: usize) -> Self {
        Self::with_contract(batch_size, CHW_FLOATS, EMBEDDING_DIMS)
    }

    #[must_use]
    pub fn with_contract(batch_size: usize, input_floats: usize, embedding_dims: usize) -> Self {
        let batch_size = batch_size.max(1);
        Self {
            batch_size,
            input_floats,
            embedding_dims,
            resolved: Vec::new(),
            slots: Vec::new(),
            batch: Vec::with_capacity(batch_size * input_floats),
            batch_len: 0,
            last_rgb: None,
            phashes: Vec::new(),
            samples: 0,
            reused: 0,
        }
    }

    /// Adds one sample. `fill` writes its input tensor and runs only when the model must see the
    /// frame. Returns true when the batch is full and [`Self::flush`] should run.
    pub fn push(&mut self, phash: u64, rgb: &[u8], fill: impl FnOnce(&mut [f32])) -> bool {
        let reuse = match self.phashes.as_slice() {
            // The first copy can differ from the inferred frame. Only start
            // tracking exact RGB after refreshing that stale embedding.
            [.., a, b] if phash != 0 && *a == phash && *b == phash => {
                let hash = blake3::hash(rgb);
                self.last_rgb.replace(hash) == Some(hash)
            }
            history => {
                self.last_rgb = None;
                history.last() == Some(&phash)
            }
        };
        self.phashes.push(phash);
        self.samples += 1;
        if reuse {
            self.reused += 1;
            self.slots.push(Slot::Copy);
            return false;
        }
        let start = self.batch.len();
        self.batch.resize(start + self.input_floats, 0.0);
        fill(&mut self.batch[start..]);
        self.batch_len += 1;
        self.slots.push(Slot::Infer);
        self.batch_len >= self.batch_size
    }

    /// Runs `infer` on the pending batch (`batch_len` tensors in, `batch_len * dims` floats out)
    /// and resolves every pending sample in order.
    pub fn flush(&mut self, infer: &mut InferFn<'_>) -> Result<()> {
        let dims = self.embedding_dims;
        let mut outputs = if self.batch_len > 0 {
            let out = infer(&self.batch, self.batch_len)?;
            if out.len() != self.batch_len * dims {
                return Err(Error::Decode(format!(
                    "precise model returned {} values for {} samples (expected {})",
                    out.len(),
                    self.batch_len,
                    self.batch_len * dims
                )));
            }
            out
        } else {
            Vec::new()
        };
        let mut rows = outputs.chunks_exact_mut(dims);
        for slot in self.slots.drain(..) {
            match slot {
                Slot::Infer => {
                    let row = rows
                        .next()
                        .ok_or_else(|| Error::Decode("missing model output row".into()))?;
                    // NaN or infinity would quantize to zeros (NaN casts to 0), so the file would be
                    // stored as analysed with embeddings that match nothing. Fail the file like a
                    // malformed batch. An all-zero row keeps its existing handling (stored as zero).
                    if row.iter().any(|x| !x.is_finite()) {
                        return Err(Error::Decode(
                            "precise model returned a non-finite embedding value".into(),
                        ));
                    }
                    l2_normalize(row);
                    quantize_into(row, &mut self.resolved);
                }
                Slot::Copy => {
                    let start =
                        self.resolved.len().checked_sub(dims).ok_or_else(|| {
                            Error::Decode("reuse without a previous sample".into())
                        })?;
                    self.resolved.extend_from_within(start..);
                }
            }
        }
        self.batch.clear();
        self.batch_len = 0;
        Ok(())
    }

    /// Finishes the file: `(int8 blob, sample count, reused samples)`.
    #[cfg(test)]
    fn finish(self, infer: &mut InferFn<'_>) -> Result<(Vec<u8>, u32, u32)> {
        self.finish_with_phashes(infer)
            .map(|(blob, samples, reused, _)| (blob, samples, reused))
    }

    /// [`Self::finish`] plus the pHash of every sample (the veto's static-segment check).
    pub fn finish_with_phashes(
        mut self,
        infer: &mut InferFn<'_>,
    ) -> Result<(Vec<u8>, u32, u32, Vec<u64>)> {
        self.flush(infer)?;
        Ok((self.resolved, self.samples, self.reused, self.phashes))
    }
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss)]
mod tests {
    use super::*;

    /// Fake model: the embedding of a frame is its first CHW value in every dimension, plus the
    /// dimension index, so rows are distinguishable and the call count is observable.
    fn fake_model(calls: &mut Vec<usize>) -> impl FnMut(&[f32], usize) -> Result<Vec<f32>> + '_ {
        move |batch, n| {
            calls.push(n);
            Ok((0..n)
                .flat_map(|i| {
                    let base = batch[i * CHW_FLOATS];
                    (0..EMBEDDING_DIMS).map(move |d| base + d as f32 * 0.001)
                })
                .collect())
        }
    }

    fn fill(value: f32) -> impl FnOnce(&mut [f32]) {
        move |t: &mut [f32]| t.fill(value)
    }

    #[test]
    fn int8_round_trip_stays_within_half_a_step() {
        let mut v: Vec<f32> = (0..EMBEDDING_DIMS)
            .map(|i| (i as f32 * 0.37).sin())
            .collect();
        l2_normalize(&mut v);
        let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5);
        let mut blob = Vec::new();
        quantize_into(&v, &mut blob);
        assert_eq!(blob.len(), EMBEDDING_DIMS);
        let back = dequantize(&blob, INT8_SCALE);
        for (a, b) in v.iter().zip(&back) {
            assert!((a - b).abs() <= INT8_SCALE / 2.0 + 1e-6, "{a} vs {b}");
        }
        let cosine: f32 = v.iter().zip(&back).map(|(a, b)| a * b).sum::<f32>()
            / back.iter().map(|x| x * x).sum::<f32>().sqrt();
        // 512 dims of about 0.044 each: half-step rounding costs about 0.1% cosine.
        assert!(cosine > 0.998, "cosine {cosine}");
        // Extremes clamp to the symmetric range.
        let mut ends = Vec::new();
        quantize_into(&[1.0, -1.0, 2.0, -2.0], &mut ends);
        assert_eq!(dequantize(&ends, 1.0), vec![127.0, -127.0, 127.0, -127.0]);
    }

    #[test]
    fn non_finite_model_output_fails_the_file() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut model = move |_: &[f32], n: usize| -> Result<Vec<f32>> {
                let mut out = vec![0.5; n * EMBEDDING_DIMS];
                out[EMBEDDING_DIMS + 3] = bad;
                Ok(out)
            };
            let mut seq = SequenceAssembler::new(16);
            seq.push(1, b"a", fill(1.0));
            seq.push(2, b"b", fill(2.0));
            let err = seq.finish(&mut model).unwrap_err();
            assert!(err.to_string().contains("non-finite"), "{bad}: {err}");
        }
    }

    #[test]
    fn equal_phash_alone_only_reuses_the_first_repeat() {
        let mut calls = Vec::new();
        let mut model = fake_model(&mut calls);
        let mut seq = SequenceAssembler::new(16);
        let mut fills = 0;
        for (phash, value) in [(1, 1.0), (1, 5.0), (1, 9.0), (2, 2.0), (1, 3.0)] {
            seq.push(phash, &f32::to_le_bytes(value), |t| {
                fills += 1;
                t.fill(value);
            });
        }
        let (blob, samples, reused, phashes) = seq.finish_with_phashes(&mut model).unwrap();
        assert_eq!((samples, reused), (5, 1));
        assert_eq!(phashes, vec![1, 1, 1, 2, 1], "every sample keeps its pHash");
        assert_eq!(fills, 4, "reused samples are never preprocessed");
        drop(model);
        assert_eq!(calls, vec![4]);
        let rows: Vec<&[u8]> = blob.chunks_exact(EMBEDDING_DIMS).collect();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0], rows[1]);
        assert_ne!(rows[1], rows[2]);
        assert_ne!(rows[2], rows[3]);
        assert_ne!(
            rows[3], rows[4],
            "a pHash equal to an older sample is not reused"
        );
    }

    #[test]
    fn longer_runs_refresh_on_rgb_changes_and_keep_blank_reuse_across_flushes() {
        let mut seq = SequenceAssembler::new(1);
        let mut calls = Vec::new();
        let mut model = fake_model(&mut calls);
        for (hash, pixel, infer) in [
            (7, 1, true),
            (7, 2, false),
            (7, 2, true),
            (7, 2, false),
            (7, 3, true),
            (7, 3, false),
            (0, 0, true),
            (0, 1, false),
            (0, 2, false),
            (7, 3, true),
            (7, 3, false),
            (7, 3, true),
        ] {
            let full = seq.push(hash, &[pixel; 3], fill(f32::from(pixel)));
            assert_eq!(full, infer);
            if full {
                seq.flush(&mut model).unwrap();
            }
        }
        let (_, samples, reused) = seq.finish(&mut model).unwrap();
        assert_eq!((samples, reused), (12, 6));
    }

    #[test]
    fn reuse_preserves_the_same_bytes_as_inferring_every_frame() {
        let mut reuse_calls = Vec::new();
        let mut reuse_model = fake_model(&mut reuse_calls);
        let mut reused = SequenceAssembler::new(16);
        for (phash, value) in [(1, 1.0), (1, 1.0), (2, 2.0), (2, 2.0)] {
            reused.push(phash, &[], fill(value));
        }
        let (reused_blob, reused_samples, reused_count) = reused.finish(&mut reuse_model).unwrap();
        drop(reuse_model);

        let mut full_calls = Vec::new();
        let mut full_model = fake_model(&mut full_calls);
        let mut inferred = SequenceAssembler::new(16);
        // Unique pHashes force all four model calls while preserving each identical frame's tensor.
        for (phash, value) in [(1, 1.0), (11, 1.0), (2, 2.0), (22, 2.0)] {
            inferred.push(phash, &[], fill(value));
        }
        let (full_blob, full_samples, full_reused) = inferred.finish(&mut full_model).unwrap();
        drop(full_model);

        assert_eq!((reused_samples, reused_count), (4, 2));
        assert_eq!((full_samples, full_reused), (4, 0));
        assert_eq!(reused_blob, full_blob);
        assert_eq!(reuse_calls, vec![2]);
        assert_eq!(full_calls, vec![4]);
    }

    #[test]
    fn batches_flush_at_the_size_and_copies_cross_batch_boundaries() {
        let mut calls = Vec::new();
        let mut model = fake_model(&mut calls);
        let mut seq = SequenceAssembler::new(2);
        assert!(!seq.push(10, &[], fill(1.0)));
        assert!(
            seq.push(11, &[], fill(2.0)),
            "second inferred sample fills the batch"
        );
        seq.flush(&mut model).unwrap();
        // The copy refers to the last sample of the flushed batch.
        assert!(!seq.push(11, &[], fill(99.0)));
        assert!(!seq.push(12, &[], fill(3.0)));
        let (blob, samples, reused) = seq.finish(&mut model).unwrap();
        drop(model);
        assert_eq!(calls, vec![2, 1]);
        assert_eq!((samples, reused), (4, 1));
        let rows: Vec<&[u8]> = blob.chunks_exact(EMBEDDING_DIMS).collect();
        assert_eq!(rows[1], rows[2]);
    }

    #[test]
    fn wrong_model_output_size_is_an_error_not_a_partial_sequence() {
        let mut seq = SequenceAssembler::new(4);
        seq.push(1, &[], fill(1.0));
        let mut short = |_: &[f32], _: usize| Ok(vec![0.0; 3]);
        assert!(seq.finish(&mut short).is_err());
    }

    #[test]
    fn empty_file_finishes_without_inference() {
        let mut calls = Vec::new();
        let mut model = fake_model(&mut calls);
        let (blob, samples, reused) = SequenceAssembler::new(8).finish(&mut model).unwrap();
        drop(model);
        assert!(blob.is_empty());
        assert_eq!((samples, reused), (0, 0));
        assert!(calls.is_empty());
    }

    #[test]
    fn in_place_flush_matches_row_by_row_normalization_and_quantization() {
        let raw_rows: Vec<Vec<f32>> = vec![
            (0..EMBEDDING_DIMS)
                .map(|d| (d as f32 * 0.19).sin() * 3.5)
                .collect(),
            vec![0.0; EMBEDDING_DIMS],
            (0..EMBEDDING_DIMS)
                .map(|d| if d % 2 == 0 { 10.0 } else { -10.0 })
                .collect(),
        ];
        let mut expected = Vec::new();
        for (idx, row) in raw_rows.iter().enumerate() {
            let mut copy = row.clone();
            l2_normalize(&mut copy);
            quantize_into(&copy, &mut expected);
            if idx == 0 {
                // Sample 1 copies sample 0.
                quantize_into(&copy, &mut expected);
            }
        }
        let flat: Vec<f32> = raw_rows.iter().flatten().copied().collect();
        let mut seq = SequenceAssembler::new(4);
        seq.push(1, &[], fill(1.0));
        seq.push(1, &[], fill(9.0));
        seq.push(2, &[], fill(2.0));
        seq.push(3, &[], fill(3.0));
        let mut model = |_: &[f32], n: usize| {
            assert_eq!(n, 3);
            Ok(flat.clone())
        };
        let (blob, samples, reused) = seq.finish(&mut model).unwrap();
        assert_eq!((samples, reused), (4, 1));
        assert_eq!(blob, expected);
    }
}
