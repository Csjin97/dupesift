//! Precise-scan model contract, manifest loading, integrity verification and file discovery.
//!
//! Model parameters (id, ONNX file/SHA-256, input size/layout/normalization/name, output name/dims,
//! and optional PCA projection) are loaded from `model.json` next to the ONNX file. When no
//! `model.json` exists in the search path, [`ModelManifest::default_contract`] provides the pinned
//! product student contract so existing layouts continue to work identically. Every stored
//! embedding carries `model_id` and every relation carries `relation_version`, so changing
//! `model_id` in `model.json` invalidates old embeddings and forces full re-extraction and
//! regrading.

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use dupesift_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Default precise-scan model identity stored with every embedding.
pub const MODEL_ID: &str = "student_medium256_ep30_v1-reuse2";
/// Extraction policy is part of the persisted key even for custom ONNX models.
const EMBEDDING_SUFFIX: &str = "-reuse2";
pub const MODEL_FILE: &str = "student_medium256_ep30_v1.onnx";
/// SHA-256 of [`MODEL_FILE`] (upper-case hex), as pinned in `vendor/models/MANIFEST.toml`.
pub const MODEL_SHA256: &str = "BA2F4CC45D90D4DBBB12A8F0BB164899C76413F15B1214123FDAA899EC4BF4A5";
/// Default square RGB input side for the shipped precise-scan student model.
pub const INPUT_SIZE: u32 = 256;
/// Default precise-scan embedding dimension.
pub const EMBEDDING_DIMS: usize = 512;
/// Default ONNX input tensor name.
pub const INPUT_NAME: &str = "input";
/// Default ONNX output tensor name.
pub const OUTPUT_NAME: &str = "output";
/// One sample per second of video.
pub const SAMPLE_INTERVAL_MS: u64 = 1_000;
/// Manifest filename expected next to the ONNX model.
pub const MANIFEST_FILE: &str = "model.json";
/// Supported `model.json` schema version.
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;
/// Upper bound on input side to prevent pixel-buffer overflow on malformed manifests.
const MAX_INPUT_SIZE: u32 = 2_048;

const ENV_MODEL_DIR: &str = "DUPESIFT_MODEL_DIR";

/// Tensor channel layout expected by the ONNX model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputLayout {
    Nchw,
    Nhwc,
}

/// Input frame and tensor contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputSpec {
    pub name: String,
    pub size: u32,
    pub layout: InputLayout,
    pub mean: [f32; 3],
    pub std: [f32; 3],
}

impl InputSpec {
    /// Pixels of one input plane (`size * size`).
    #[must_use]
    pub const fn plane(&self) -> usize {
        self.size as usize * self.size as usize
    }

    /// Bytes of one `rgb24` frame (`size * size * 3`).
    #[must_use]
    pub const fn rgb_frame_bytes(&self) -> usize {
        self.plane() * 3
    }

    /// Floats of one preprocessed input tensor (`size * size * 3`).
    #[must_use]
    pub const fn tensor_floats(&self) -> usize {
        self.plane() * 3
    }
}

/// Output descriptor contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputSpec {
    pub name: String,
    pub dims: usize,
}

/// Optional PCA projection for level-1 windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcaSpec {
    pub id: String,
    pub file: String,
    pub sha256: String,
    pub dims: usize,
}

/// Full runtime contract for a precise-scan embedding model (`model.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelManifest {
    pub schema_version: u32,
    pub model_id: String,
    pub onnx_file: String,
    pub onnx_sha256: String,
    pub input: InputSpec,
    pub output: OutputSpec,
    #[serde(default)]
    pub pca: Option<PcaSpec>,
}

/// A resolved manifest together with the directory it came from (if loaded from disk).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedManifest {
    pub manifest: ModelManifest,
    pub dir: Option<PathBuf>,
}

impl ModelManifest {
    /// Built-in default contract matching the shipped `vendor/models/model.json` and
    /// `vendor/models/MANIFEST.toml`.
    #[must_use]
    pub fn default_contract() -> Self {
        Self {
            schema_version: MANIFEST_SCHEMA_VERSION,
            model_id: MODEL_ID.to_owned(),
            onnx_file: MODEL_FILE.to_owned(),
            onnx_sha256: MODEL_SHA256.to_owned(),
            input: InputSpec {
                name: INPUT_NAME.to_owned(),
                size: INPUT_SIZE,
                layout: InputLayout::Nchw,
                mean: super::preprocess::IMAGENET_MEAN,
                std: super::preprocess::IMAGENET_STD,
            },
            output: OutputSpec {
                name: OUTPUT_NAME.to_owned(),
                dims: EMBEDDING_DIMS,
            },
            pca: Some(PcaSpec {
                id: super::pca::PCA_ID.to_owned(),
                file: super::pca::PCA_FILE.to_owned(),
                sha256: super::pca::PCA_SHA256.to_owned(),
                dims: super::pca::PCA_DIMS,
            }),
        }
    }

    /// Parses and validates a `model.json` string.
    pub fn from_json_str(text: &str) -> Result<Self> {
        let manifest: Self = serde_json::from_str(text)
            .map_err(|e| Error::Unsupported(format!("invalid precise model manifest: {e}")))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Reads, parses and validates a `model.json` file.
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| {
            Error::Unsupported(format!(
                "reading precise model manifest {}: {e}",
                crate::redact::redact_fs_path(path)
            ))
        })?;
        let mut manifest = Self::from_json_str(&text)?;
        manifest.model_id.push_str(EMBEDDING_SUFFIX);
        Ok(manifest)
    }

    /// Checks every invariant required by the decoder, preprocessor, ONNX runtime and matcher.
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != MANIFEST_SCHEMA_VERSION {
            return Err(Error::Unsupported(format!(
                "unsupported precise model manifest schema_version {} (expected {MANIFEST_SCHEMA_VERSION})",
                self.schema_version
            )));
        }
        validate_identifier("model_id", &self.model_id)?;
        validate_safe_filename("onnx_file", &self.onnx_file)?;
        validate_sha256("onnx_sha256", &self.onnx_sha256)?;
        if self.input.name.trim().is_empty() {
            return Err(Error::Unsupported("input.name must not be empty".into()));
        }
        if self.input.size == 0 || self.input.size > MAX_INPUT_SIZE {
            return Err(Error::Unsupported(format!(
                "input.size {} out of range 1..={MAX_INPUT_SIZE}",
                self.input.size
            )));
        }
        for (c, (&m, &s)) in self.input.mean.iter().zip(&self.input.std).enumerate() {
            if !m.is_finite() {
                return Err(Error::Unsupported(format!(
                    "input.mean[{c}] must be finite"
                )));
            }
            if !s.is_finite() || s <= 0.0 {
                return Err(Error::Unsupported(format!(
                    "input.std[{c}] must be finite and positive"
                )));
            }
        }
        if self.output.name.trim().is_empty() {
            return Err(Error::Unsupported("output.name must not be empty".into()));
        }
        if self.output.dims == 0 || !self.output.dims.is_multiple_of(8) {
            return Err(Error::Unsupported(format!(
                "output.dims {} must be a positive multiple of 8",
                self.output.dims
            )));
        }
        if let Some(pca) = &self.pca {
            validate_identifier("pca.id", &pca.id)?;
            validate_safe_filename("pca.file", &pca.file)?;
            validate_sha256("pca.sha256", &pca.sha256)?;
            if pca.dims == 0 || !pca.dims.is_multiple_of(8) || pca.dims > self.output.dims {
                return Err(Error::Unsupported(format!(
                    "pca.dims {} must be a positive multiple of 8 and <= output.dims ({})",
                    pca.dims, self.output.dims
                )));
            }
        }
        Ok(())
    }

    /// Resolves the active manifest from `DUPESIFT_MODEL_DIR`, `<exe>/models/model.json`, or (in
    /// debug builds) `vendor/models/model.json`. If a `model.json` file exists and is invalid,
    /// returns an error; if no `model.json` is present, falls back to [`Self::default_contract`].
    pub fn resolve() -> Result<ResolvedManifest> {
        if let Some(dir) = std::env::var_os(ENV_MODEL_DIR).filter(|v| !v.is_empty()) {
            let dir = PathBuf::from(dir);
            return Self::resolve_in_dir(&dir);
        }
        let mut candidates = Vec::new();
        if let Some(exe_dir) = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
        {
            candidates.push(exe_dir.join("models"));
        }
        // Release binaries must not carry the build machine's checkout path.
        #[cfg(debug_assertions)]
        candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/models"));
        for dir in candidates {
            let path = dir.join(MANIFEST_FILE);
            if path.is_file() {
                return Ok(ResolvedManifest {
                    manifest: Self::load(&path)?,
                    dir: Some(dir),
                });
            }
        }
        Ok(ResolvedManifest {
            manifest: Self::default_contract(),
            dir: None,
        })
    }

    /// Resolves `model.json` inside `dir`, falling back to [`Self::default_contract`] when absent.
    pub fn resolve_in_dir(dir: &Path) -> Result<ResolvedManifest> {
        let path = dir.join(MANIFEST_FILE);
        if path.is_file() {
            Ok(ResolvedManifest {
                manifest: Self::load(&path)?,
                dir: Some(dir.to_path_buf()),
            })
        } else {
            Ok(ResolvedManifest {
                manifest: Self::default_contract(),
                dir: Some(dir.to_path_buf()),
            })
        }
    }
}

fn validate_identifier(field: &str, value: &str) -> Result<()> {
    if value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || c == '/' || c == '\\')
    {
        return Err(Error::Unsupported(format!(
            "{field} must be non-empty and contain no whitespace or slashes"
        )));
    }
    Ok(())
}

fn validate_safe_filename(field: &str, value: &str) -> Result<()> {
    let path = Path::new(value);
    let mut comps = path.components();
    let single_normal =
        matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none();
    if value.is_empty() || !single_normal {
        return Err(Error::Unsupported(format!(
            "{field} must be a single filename without directory components"
        )));
    }
    Ok(())
}

fn validate_sha256(field: &str, value: &str) -> Result<()> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Unsupported(format!(
            "{field} must be a 64-character hex SHA-256 digest"
        )));
    }
    Ok(())
}

/// `file` in the `DUPESIFT_MODEL_DIR` override. The override is authoritative (no fallback to
/// other locations), but a missing file is `None` so callers report their "not found" error
/// instead of a raw I/O error from opening a path that does not exist.
pub(crate) fn file_in_override_dir(dir: &Path, file: &str) -> Option<PathBuf> {
    Some(dir.join(file)).filter(|path| path.is_file())
}

/// Where the ONNX file for `resolved` is expected: `DUPESIFT_MODEL_DIR`, else `resolved.dir`
/// (directly or under `files/`), else `models/` next to the executable, else in debug builds
/// `vendor/models` (then `vendor/models/files`).
#[must_use]
pub fn model_path_for(resolved: &ResolvedManifest) -> Option<PathBuf> {
    let file = &resolved.manifest.onnx_file;
    if let Some(dir) = std::env::var_os(ENV_MODEL_DIR).filter(|v| !v.is_empty()) {
        return file_in_override_dir(Path::new(&dir), file);
    }
    let mut candidates = Vec::new();
    if let Some(dir) = &resolved.dir {
        candidates.push(dir.join(file));
        candidates.push(dir.join("files").join(file));
    }
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        candidates.push(exe_dir.join("models").join(file));
    }
    // Release binaries must not carry the build machine's checkout path.
    #[cfg(debug_assertions)]
    {
        candidates.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../vendor/models")
                .join(file),
        );
        candidates.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../vendor/models/files")
                .join(file),
        );
    }
    candidates.into_iter().find(|path| path.is_file())
}

/// Where the default precise-scan model file is expected.
#[cfg(test)]
#[must_use]
pub(crate) fn model_path() -> Option<PathBuf> {
    let resolved = ModelManifest::resolve().unwrap_or_else(|_| ResolvedManifest {
        manifest: ModelManifest::default_contract(),
        dir: None,
    });
    model_path_for(&resolved)
}

/// Checks `path` against `expected_sha256` (case-insensitive hex).
pub fn verify_model_sha256(path: &Path, expected_sha256: &str) -> Result<()> {
    let actual = sha256_hex(path)?;
    if actual.eq_ignore_ascii_case(expected_sha256) {
        Ok(())
    } else {
        Err(Error::Unsupported(format!(
            "precise scan model hash mismatch: expected {expected_sha256}, got {actual}"
        )))
    }
}

/// Checks the file against [`MODEL_SHA256`] before it is loaded, so a damaged or swapped model never
/// produces embeddings that would be stored under [`MODEL_ID`].
#[cfg(test)]
pub(crate) fn verify_model(path: &Path) -> Result<()> {
    verify_model_sha256(path, MODEL_SHA256)
}

pub(crate) fn sha256_hex(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02X}");
            hex
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `DUPESIFT_MODEL_DIR` stays authoritative, but a missing model or PCA file is `None` so the
    /// caller's "not found (`models/` next to the server, or `DUPESIFT_MODEL_DIR`)" error is shown.
    /// The model branch returned the missing path either way (duplicated `return Some(direct)`).
    #[test]
    fn override_dir_reports_a_missing_file_as_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(file_in_override_dir(dir.path(), "model.onnx"), None);
        std::fs::write(dir.path().join("model.onnx"), b"synthetic").unwrap();
        assert_eq!(
            file_in_override_dir(dir.path(), "model.onnx"),
            Some(dir.path().join("model.onnx"))
        );
    }

    #[test]
    fn model_pin_matches_the_vendor_manifest() {
        let manifest = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/models/MANIFEST.toml"),
        )
        .expect("vendor/models/MANIFEST.toml");
        let field = |name: &str| {
            manifest
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once('=')?;
                    (key.trim() == name).then(|| value.trim().trim_matches('"').to_owned())
                })
                .unwrap_or_else(|| panic!("manifest field {name}"))
        };
        assert_eq!(field("sha256"), MODEL_SHA256);
        assert_eq!(field("model_id") + EMBEDDING_SUFFIX, MODEL_ID);
        assert_eq!(field("file"), MODEL_FILE);
    }

    #[test]
    fn shipped_model_json_matches_default_contract_and_vendor_manifest() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/models/model.json");
        let loaded = ModelManifest::load(&path).expect("vendor/models/model.json");
        assert_eq!(loaded, ModelManifest::default_contract());
    }

    #[test]
    fn manifest_accepts_custom_student_and_no_pca() {
        let json = r#"{
            "schema_version": 1,
            "model_id": "student_mnv4_s_224_d256_v1",
            "onnx_file": "student.onnx",
            "onnx_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "input": {
                "name": "images",
                "size": 224,
                "layout": "nhwc",
                "mean": [0.5, 0.5, 0.5],
                "std": [0.5, 0.5, 0.5]
            },
            "output": {
                "name": "embeddings",
                "dims": 256
            },
            "pca": null
        }"#;
        let m = ModelManifest::from_json_str(json).expect("valid student manifest");
        assert_eq!(m.model_id, "student_mnv4_s_224_d256_v1");
        assert_eq!(m.input.size, 224);
        assert_eq!(m.input.layout, InputLayout::Nhwc);
        assert_eq!(m.input.name, "images");
        assert_eq!(m.output.name, "embeddings");
        assert_eq!(m.output.dims, 256);
        assert!(m.pca.is_none());
    }

    #[test]
    fn manifest_validation_rejects_bad_contracts() {
        let base = ModelManifest::default_contract();

        let mut bad = base.clone();
        bad.schema_version = 2;
        assert!(bad.validate().is_err(), "wrong schema_version");

        let mut bad = base.clone();
        bad.model_id = "bad/id".into();
        assert!(bad.validate().is_err(), "slash in model_id");

        let mut bad = base.clone();
        bad.onnx_file = "../escape.onnx".into();
        assert!(bad.validate().is_err(), "path traversal in onnx_file");

        let mut bad = base.clone();
        bad.onnx_sha256 = "short".into();
        assert!(bad.validate().is_err(), "short sha256");

        let mut bad = base.clone();
        bad.input.size = 0;
        assert!(bad.validate().is_err(), "zero input size");

        let mut bad = base.clone();
        bad.input.std = [0.229, 0.0, 0.225];
        assert!(bad.validate().is_err(), "zero std");

        let mut bad = base.clone();
        bad.output.dims = 510;
        assert!(bad.validate().is_err(), "non-multiple-of-8 output dims");

        let mut bad = base.clone();
        bad.pca.as_mut().unwrap().dims = 600;
        assert!(bad.validate().is_err(), "pca dims > output dims");

        assert!(
            ModelManifest::from_json_str(r#"{"schema_version":1,"input":{"layout":"bgr"}}"#)
                .is_err(),
            "unknown layout"
        );
    }

    #[test]
    fn resolve_in_dir_loads_manifest_and_falls_back_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        let fallback = ModelManifest::resolve_in_dir(dir.path()).unwrap();
        assert_eq!(fallback.manifest, ModelManifest::default_contract());

        let mut custom = ModelManifest::default_contract();
        custom.model_id = "custom_student_v1".into();
        std::fs::write(
            dir.path().join(MANIFEST_FILE),
            serde_json::to_string_pretty(&custom).unwrap(),
        )
        .unwrap();
        let loaded = ModelManifest::resolve_in_dir(dir.path()).unwrap();
        assert_eq!(loaded.manifest.model_id, "custom_student_v1-reuse2");

        std::fs::write(dir.path().join(MANIFEST_FILE), "{not json").unwrap();
        assert!(ModelManifest::resolve_in_dir(dir.path()).is_err());
    }

    #[test]
    fn hash_check_rejects_other_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MODEL_FILE);
        std::fs::write(&path, b"not the model").unwrap();
        let err = verify_model(&path).expect_err("other bytes must be rejected");
        assert!(err.to_string().contains("hash mismatch"), "{err}");
    }
}
