//! The pinned PCA-128 matrix for level-1 windows (`vendor/models/MANIFEST.toml` `[models.sscd_pca128]`).
//!
//! v2 is fitted on 49,995 windows from 183 open videos disjoint from evaluation
//! (`docs/research/precise-stage5-measure-2026-11.md`).
//! To replace it: add the new file under `vendor/models/`, change [`PCA_ID`], [`PCA_FILE`] and
//! [`PCA_SHA256`] together with the manifest (a unit test keeps them equal). The id is part of the
//! level-1 version, so the next pass rebuilds the index and re-verifies every pair.
//!
//! If the file is missing or invalid, level 1 falls back to full 512-d windows under a different
//! version string, so results never mix. Docker and release images include the pinned matrix.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dupesift_core::{Error, Result};
use dupesift_matcher::learned_index::{Pca, Projection};

#[cfg(test)]
use super::model::EMBEDDING_DIMS;
use super::model::{ResolvedManifest, sha256_hex};

pub const PCA_ID: &str = "sscd_pca128_v2";
pub const PCA_FILE: &str = "sscd_pca128_v2.bin";
/// SHA-256 of [`PCA_FILE`] (upper-case hex), as pinned in `vendor/models/MANIFEST.toml`.
pub const PCA_SHA256: &str = "7934C4280D965097E6F7D4B77B31655B7FAD7705B11949F6FDBB35F9D1324E84";
pub const PCA_DIMS: usize = 128;

const ENV_MODEL_DIR: &str = "DUPESIFT_MODEL_DIR";

/// Where `file` is expected: `DUPESIFT_MODEL_DIR`, else `manifest_dir`, else `models/` next to the
/// executable (release layout), else in debug builds the checkout's `vendor/models`.
#[must_use]
pub fn pca_path_for(file: &str, manifest_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(ENV_MODEL_DIR).filter(|v| !v.is_empty()) {
        return super::model::file_in_override_dir(Path::new(&dir), file);
    }
    let mut candidates = Vec::new();
    if let Some(dir) = manifest_dir {
        candidates.push(dir.join(file));
    }
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        candidates.push(exe_dir.join("models").join(file));
    }
    #[cfg(debug_assertions)]
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../vendor/models")
            .join(file),
    );
    candidates.into_iter().find(|path| path.is_file())
}

/// Loads `path` after checking `sha256` (upper-case hex) and the `(in_dims, out_dims)` layout.
pub fn load_pca_with_dims(
    path: &Path,
    id: &str,
    sha256: &str,
    in_dims: usize,
    out_dims: usize,
) -> Result<Pca> {
    let actual = sha256_hex(path)?;
    if !actual.eq_ignore_ascii_case(sha256) {
        return Err(Error::Unsupported(format!(
            "precise scan PCA matrix hash mismatch: expected {sha256}, got {actual}"
        )));
    }
    let bytes = std::fs::read(path)?;
    Pca::from_le_bytes(id, &bytes, in_dims, out_dims).map_err(Error::Unsupported)
}

/// Loads `path` after checking `sha256` (upper-case hex) and the default embedding/PCA layout.
#[cfg(test)]
pub fn load_pca(path: &Path, id: &str, sha256: &str) -> Result<Pca> {
    load_pca_with_dims(path, id, sha256, EMBEDDING_DIMS, PCA_DIMS)
}

/// The projection level 1 uses for `resolved`:
/// - `Ok(Projection::Identity)` ONLY when `manifest.pca` is omitted (`None`).
/// - When `manifest.pca` is configured (`Some`), missing file, hash mismatch, or invalid layout
///   returns `Err(Error::Unsupported(_))` instead of silently falling back to identity.
pub fn projection_for(resolved: &ResolvedManifest) -> Result<Projection> {
    let Some(pca) = &resolved.manifest.pca else {
        return Ok(Projection::Identity);
    };
    let in_dims = resolved.manifest.output.dims;
    let path = pca_path_for(&pca.file, resolved.dir.as_deref()).ok_or_else(|| {
        Error::Unsupported(format!(
            "precise scan PCA matrix '{}' not found (models/ next to the server, or DUPESIFT_MODEL_DIR)",
            pca.file
        ))
    })?;
    load_pca_with_dims(&path, &pca.id, &pca.sha256, in_dims, pca.dims)
        .map(|loaded| Projection::Pca(Arc::new(loaded)))
}

/// The projection level 1 uses for the default manifest (test helper; falls back to identity
/// only when the default manifest has no staged matrix in unit test environments).
#[cfg(test)]
#[must_use]
pub fn projection() -> Projection {
    let resolved = super::model::ModelManifest::resolve().unwrap_or_else(|_| ResolvedManifest {
        manifest: super::model::ModelManifest::default_contract(),
        dir: None,
    });
    projection_for(&resolved).unwrap_or(Projection::Identity)
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss)]
mod tests {
    use super::*;

    fn manifest_field(name: &str) -> String {
        let manifest = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/models/MANIFEST.toml"),
        )
        .expect("vendor/models/MANIFEST.toml");
        manifest
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once('=')?;
                (key.trim() == name).then(|| value.trim().trim_matches('"').to_owned())
            })
            .unwrap_or_else(|| panic!("manifest field {name}"))
    }

    #[test]
    fn pin_matches_the_vendor_manifest() {
        assert_eq!(manifest_field("pca_id"), PCA_ID);
        assert_eq!(manifest_field("pca_file"), PCA_FILE);
        assert_eq!(manifest_field("pca_sha256"), PCA_SHA256);
    }

    #[test]
    fn the_vendored_matrix_loads_and_projects_to_unit_vectors() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../vendor/models")
            .join(PCA_FILE);
        let pca = load_pca(&path, PCA_ID, PCA_SHA256).expect("vendored PCA matrix");
        assert_eq!((pca.in_dims, pca.out_dims), (EMBEDDING_DIMS, PCA_DIMS));
        let window: Vec<f32> = (0..EMBEDDING_DIMS)
            .map(|i| ((i * 37 % 101) as f32 - 50.0) / 500.0)
            .collect();
        let z = pca.project(&window);
        let norm: f32 = z.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-3, "{norm}");
    }

    #[test]
    fn hash_or_layout_mismatch_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PCA_FILE);
        std::fs::write(&path, vec![0u8; 64]).unwrap();
        let err = load_pca(&path, PCA_ID, PCA_SHA256).unwrap_err();
        assert!(err.to_string().contains("hash mismatch"), "{err}");
        // Right hash for these bytes, wrong size: layout error.
        let sha = sha256_hex(&path).unwrap();
        assert!(load_pca(&path, PCA_ID, &sha).is_err());
        // A synthetic matrix of the right layout loads.
        let floats = EMBEDDING_DIMS + EMBEDDING_DIMS * PCA_DIMS;
        let bytes: Vec<u8> = (0..floats)
            .flat_map(|i| (((i % 7) as f32) * 0.01).to_le_bytes())
            .collect();
        std::fs::write(&path, bytes).unwrap();
        let sha = sha256_hex(&path).unwrap();
        assert_eq!(load_pca(&path, "synthetic", &sha).unwrap().id, "synthetic");
    }

    #[test]
    fn projection_for_allows_identity_only_when_pca_omitted_and_rejects_missing_or_bad_pca() {
        let dir = tempfile::tempdir().unwrap();

        // 1) Omitted PCA -> Ok(Identity)
        let mut no_pca = super::super::model::ModelManifest::default_contract();
        no_pca.pca = None;
        let resolved_none = ResolvedManifest {
            manifest: no_pca,
            dir: Some(dir.path().to_path_buf()),
        };
        assert!(matches!(
            projection_for(&resolved_none).unwrap(),
            Projection::Identity
        ));

        // 2) Configured PCA file missing -> Err(Unsupported), NOT silent Identity
        let mut missing_pca = super::super::model::ModelManifest::default_contract();
        missing_pca.pca.as_mut().unwrap().file = "nonexistent_pca_for_test.bin".into();
        let resolved_missing = ResolvedManifest {
            manifest: missing_pca,
            dir: Some(dir.path().to_path_buf()),
        };
        let err = projection_for(&resolved_missing).unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)), "{err}");

        // 3) Configured PCA file present but corrupt hash -> Err(Unsupported)
        let bad_file = dir.path().join("bad_pca.bin");
        std::fs::write(&bad_file, vec![0u8; 64]).unwrap();
        let mut corrupt_pca = super::super::model::ModelManifest::default_contract();
        corrupt_pca.pca.as_mut().unwrap().file = "bad_pca.bin".into();
        let resolved_corrupt = ResolvedManifest {
            manifest: corrupt_pca,
            dir: Some(dir.path().to_path_buf()),
        };
        let err = projection_for(&resolved_corrupt).unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)), "{err}");
    }
}
