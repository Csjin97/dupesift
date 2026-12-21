//! Immutable evaluation snapshots, with whole-sequence bootstrap sampling.
use std::path::Path;

use dupesift_db::open_raw_readonly;
use dupesift_matcher::learned::{Windows, window_vectors};
use dupesift_matcher::learned_index::Projection;

use super::{DIMS, LearnedSequence, REAL_IN_DIMS, WINDOW_HOP, WINDOW_SAMPLES, mix};

struct Track {
    windows: Windows,
    blob: Vec<u8>,
    scale: f32,
    hashes: Option<Vec<u64>>,
}

pub(super) struct Pool {
    tracks: Vec<Track>,
    donors: Vec<usize>,
}

impl Pool {
    pub(super) fn load(paths: &[String]) -> Self {
        let projection = Projection::Pca(super::load_pca().into());
        let mut tracks = Vec::new();
        let mut model = None;
        for path in paths {
            let conn = open_raw_readonly(Path::new(path)).expect("open read-only snapshot");
            let mut stmt = conn
                .prepare(
                    "SELECT e.model_id, e.dims, e.scale, e.sample_count, e.blob, e.phashes
                     FROM learned_embeddings e JOIN files f ON f.id=e.file_id
                     WHERE e.status='DONE' AND f.deleted_at IS NULL ORDER BY e.file_id",
                )
                .expect("snapshot query");
            let mut rows = stmt.query([]).expect("read embeddings");
            let before = tracks.len();
            while let Some(row) = rows.next().expect("read row") {
                let id: String = row.get(0).expect("model");
                assert_eq!(model.get_or_insert_with(|| id.clone()), &id, "mixed models");
                let dims = usize::try_from(row.get::<_, i64>(1).expect("dimensions")).unwrap();
                let scale: f32 = row.get(2).expect("scale");
                let count = usize::try_from(row.get::<_, i64>(3).expect("samples")).unwrap();
                let blob: Vec<u8> = row.get(4).expect("embedding");
                assert_eq!(dims, REAL_IN_DIMS);
                assert!(scale.is_finite() && scale > 0.0 && count > 0);
                assert_eq!(Some(blob.len()), count.checked_mul(dims));
                let hashes = row
                    .get::<_, Option<Vec<u8>>>(5)
                    .expect("hashes")
                    .map(|bytes| {
                        let hashes =
                            dupesift_db::repo::decode_phashes(&bytes).expect("hash encoding");
                        assert_eq!(hashes.len(), count);
                        hashes
                    });
                tracks.push(Track {
                    windows: window_vectors(&blob, dims, scale, &projection),
                    blob,
                    scale,
                    hashes,
                });
            }
            assert!(tracks.len() > before, "no completed embeddings in snapshot");
        }
        println!("snapshot model {} tracks {}", model.unwrap(), tracks.len());
        Self::new(tracks)
    }

    fn new(tracks: Vec<Track>) -> Self {
        let donors: Vec<_> = (0..tracks.len())
            .filter(|&i| tracks[i].windows.len() >= 32)
            .collect();
        assert!(
            donors.len() >= 2,
            "need two tracks with at least 32 windows"
        );
        Self { tracks, donors }
    }

    // Sample actual lengths with replacement. Only the two members of each
    // injected control need sufficient room; never inject into its own donor.
    fn track(&self, file: u64) -> usize {
        let pick = |n: usize| usize::try_from(mix(file) % n as u64).unwrap();
        match file % 10 {
            4 => self.donors[pick(self.donors.len())],
            9 => {
                let donor = self.track(file - 5);
                let index = pick(self.donors.len());
                if self.donors[index] == donor {
                    self.donors[(index + 1) % self.donors.len()]
                } else {
                    self.donors[index]
                }
            }
            _ => pick(self.tracks.len()),
        }
    }

    pub(super) fn windows(&self, file: u64) -> &Windows {
        &self.tracks[self.track(file)].windows
    }

    pub(super) fn copied(&self, file: u64) -> usize {
        if file % 20 == 19 {
            30
        } else {
            // A 25-window opening could be most of a short real video.
            25.min(self.windows(file).len().min(self.windows(file - 5).len()) / 3)
        }
    }

    // Level 1 sees noisy projected windows. Verify the corresponding clean
    // sample interval at native resolution, including the final window's tail.
    pub(super) fn sequence(&self, file: u64) -> LearnedSequence {
        let track = &self.tracks[self.track(file)];
        if file % 10 != 9 {
            return LearnedSequence::from_int8(
                &track.blob,
                REAL_IN_DIMS,
                track.scale,
                track.hashes.clone(),
            );
        }
        let donor = &self.tracks[self.track(file - 5)];
        let first = usize::from(file % 20 == 19) * WINDOW_HOP;
        let end = first + (self.copied(file) - 1) * WINDOW_HOP + WINDOW_SAMPLES;
        let mut blob = track.blob.clone();
        let scale = track.scale.max(donor.scale);
        for (i, byte) in blob.iter_mut().enumerate() {
            let (raw, factor) = if (first..end).contains(&(i / REAL_IN_DIMS)) {
                (donor.blob[i + WINDOW_HOP * REAL_IN_DIMS], donor.scale)
            } else {
                (*byte, track.scale)
            };
            let value = f32::from(i8::from_le_bytes([raw])) * (factor / scale);
            #[allow(clippy::cast_possible_truncation)]
            let quantized = value.round() as i8;
            *byte = quantized.to_le_bytes()[0];
        }
        let hashes = track
            .hashes
            .as_ref()
            .zip(donor.hashes.as_ref())
            .map(|(a, b)| {
                let mut out = a.clone();
                out[first..end].copy_from_slice(&b[first + WINDOW_HOP..end + WINDOW_HOP]);
                out
            });
        LearnedSequence::from_int8(&blob, REAL_IN_DIMS, scale, hashes)
    }

    pub(super) fn rows(&self, file: u64) -> Vec<f32> {
        let track = self.windows(file);
        track
            .values
            .chunks_exact(DIMS)
            .zip(&track.scales)
            .flat_map(|(row, &scale)| row.iter().map(move |&x| f32::from(x) * scale))
            .collect()
    }

    // Count any shared provenance, including a third file drawn from the
    // same track as an injected fragment. This is not evidence of a false hit.
    pub(super) fn overlaps(&self, a: u64, b: u64) -> bool {
        let origins = |f| {
            [
                self.track(f),
                self.track(if f % 10 == 9 { f - 5 } else { f }),
            ]
        };
        origins(a).iter().any(|i| origins(b).contains(i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_keeps_lengths_and_distinct_control_sources() {
        let pool = Pool::new(
            [1, 32, 61]
                .map(|n| Track {
                    windows: Windows {
                        values: vec![1; n * DIMS],
                        scales: vec![0.25; n],
                    },
                    blob: vec![1; (n * WINDOW_HOP + 4) * REAL_IN_DIMS],
                    scale: 0.25,
                    hashes: None,
                })
                .into(),
        );
        assert!((0..100).any(|f| pool.windows(f).len() == 1));
        assert_eq!(pool.copied(19), 30);
        assert!(pool.copied(9) * 3 <= pool.windows(9).len());
        for f in [9, 19] {
            assert_eq!(
                pool.sequence(f).len(),
                pool.windows(f).len() * WINDOW_HOP + 4
            );
        }
        for f in (9..1000).step_by(10) {
            assert_ne!(pool.track(f), pool.track(f - 5));
            assert!(pool.overlaps(f, f - 5));
            assert!(pool.windows(f).len() >= 32);
            assert_eq!(pool.rows(f).len(), pool.windows(f).len() * DIMS);
        }
    }
}
