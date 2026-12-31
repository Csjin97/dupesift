//! ONNX Runtime through the `ort` crate, loaded at run time (`load-dynamic`) from the pinned library
//! next to the server (`vendor/onnxruntime/MANIFEST.toml`). Nothing is downloaded.
//!
//! Sessions: graph optimization ALL, a few intra-op threads each, one session per worker thread
//! (speed study S1: 4 sessions x 2 threads beat 1 x 8 by 1.32x).
//!
//! GPU (only when the GPU setting is on), tried in order, each failure falling back to the next:
//! 1. plugin execution providers on a GPU device: the `OpenVINO` plugin next to the runtime (Linux);
//! 2. the runtime's built-in GPU provider: `DirectML` (Windows, the `DirectML` build of ONNX Runtime) or
//!    CUDA (if a future Linux core has it);
//! 3. CPU, always present in the same runtime.
//!
//! Windows ships the `DirectML` build rather than the Windows ML one: on a Radeon 780M the Windows ML
//! build (ORT 1.28.3) ran the GPU probe in 233-293 s against 1.7 s here (2026-12-23, `docs/design/precise-scan.md`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use dupesift_core::{Error, Result};
use ort::environment::Environment;
use ort::memory::DeviceType;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::{TensorElementType, TensorRef, ValueType};

use super::TryOnce;
use super::model::{InputLayout, ModelManifest};

/// The ONNX Runtime version pinned for the current platform in `vendor/onnxruntime/MANIFEST.toml`.
#[cfg(windows)]
pub const ORT_VERSION: &str = "1.24.4";
#[cfg(not(windows))]
pub const ORT_VERSION: &str = "1.32.0";
const ENV_RUNTIME_DIR: &str = "DUPESIFT_ONNXRUNTIME_DIR";

#[cfg(windows)]
const LIBRARY: &str = "onnxruntime.dll";
#[cfg(not(windows))]
const LIBRARY: &str = "libonnxruntime.so";

/// Where the runtime library is expected: `DUPESIFT_ONNXRUNTIME_DIR`, else next to the executable,
/// else in debug builds the checkout's staged copy (`vendor/onnxruntime/<platform>`).
#[must_use]
pub fn library_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(ENV_RUNTIME_DIR).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join(LIBRARY));
    }
    let mut candidates = Vec::new();
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        candidates.push(exe_dir.join(LIBRARY));
    }
    #[cfg(debug_assertions)]
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../vendor/onnxruntime")
            .join(if cfg!(windows) {
                "windows-x86_64"
            } else {
                "linux-x86_64"
            })
            .join(LIBRARY),
    );
    candidates.into_iter().find(|path| path.is_file())
}

/// Loads the runtime once per process. A failure is retried on the next call.
pub fn init_runtime() -> Result<()> {
    environment().map(|_| ())
}

/// The process's single ONNX Runtime environment (`ort` allows one), created on first use and kept
/// for the life of the process; every session and plugin registration goes through it.
fn environment() -> Result<&'static Environment> {
    static ENV: OnceLock<Environment> = OnceLock::new();
    static INIT_LOCK: Mutex<()> = Mutex::new(());
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let _guard = INIT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let path = library_path().ok_or_else(|| {
        Error::Unsupported(format!(
            "ONNX Runtime {LIBRARY} not found (set {ENV_RUNTIME_DIR} or run scripts/fetch-precise-assets.ps1)"
        ))
    })?;
    let builder = ort::init_from(&path).map_err(|e| {
        Error::Unsupported(format!(
            "loading {}: {e}",
            crate::redact::redact_fs_path(&path)
        ))
    })?;
    // ONNX Runtime telemetry (Windows ETW events) is on by default in `ort`; local analysis sends nothing.
    let env = builder
        .with_name("dupesift-precise")
        .with_telemetry(false)
        .build()
        .map_err(ort_err("ONNX Runtime environment"))?;
    let info = ort::info();
    if let Some(version) = build_info_version(info)
        && version != ORT_VERSION
    {
        tracing::warn!(
            library = %crate::redact::redact_fs_path(&path),
            expected = ORT_VERSION,
            actual = version,
            build = info,
            "ONNX Runtime build info names a different version"
        );
    }
    tracing::info!(library = %crate::redact::redact_fs_path(&path), "ONNX Runtime loaded for precise scan");
    Ok(ENV.get_or_init(|| env))
}

/// Which execution provider a session ended up with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Provider {
    Cpu,
    /// The runtime's built-in GPU provider: `DirectML` (Windows) or CUDA (Linux). Untested on hardware.
    BuiltinGpu,
    /// A registered plugin execution provider on a GPU device, by EP name. Untested on hardware.
    Plugin(String),
}

impl Provider {
    #[must_use]
    pub fn is_gpu(&self) -> bool {
        !matches!(self, Self::Cpu)
    }
}

/// Providers to try in order: with `gpu`, the plugin EPs then the built-in GPU provider; CPU always last.
fn attempt_order(gpu: bool, plugin_eps: &[String]) -> Vec<Provider> {
    let mut order = Vec::new();
    if gpu {
        order.extend(plugin_eps.iter().cloned().map(Provider::Plugin));
        order.push(Provider::BuiltinGpu);
    }
    order.push(Provider::Cpu);
    order
}

/// The directory the runtime library was loaded from (plugins sit next to it).
fn runtime_dir() -> Option<PathBuf> {
    library_path().and_then(|path| path.parent().map(Path::to_path_buf))
}

/// The `OpenVINO` plugin EP library (`Intel.ML.OnnxRuntime.EP.OpenVINO`) in `dir`, if present.
fn openvino_plugin_in(dir: &Path) -> Option<PathBuf> {
    Some(dir.join("libonnxruntime_providers_openvino_plugin.so")).filter(|path| path.is_file())
}

/// Plugin EP libraries to register, as (registration name, path). Only the Linux archive ships one;
/// Windows uses the runtime's built-in `DirectML`.
fn plugin_libraries() -> std::result::Result<Vec<(String, PathBuf)>, String> {
    let Some(dir) = runtime_dir() else {
        return Err("ONNX Runtime directory unavailable".into());
    };
    Ok(openvino_plugin_in(&dir)
        .map(|path| ("OpenVINO".to_owned(), path))
        .into_iter()
        .collect())
}

fn build_info_version(info: &str) -> Option<&str> {
    info.split(|character: char| !character.is_ascii_digit() && character != '.')
        .find(|token| {
            let parts: Vec<_> = token.split('.').collect();
            parts.len() == 3
                && parts
                    .iter()
                    .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        })
}

/// EP names of registered plugins that offer a GPU device. Registered once per process, on the first
/// GPU request; a failing plugin is logged and skipped.
fn plugin_gpu_eps() -> &'static [String] {
    static EPS: TryOnce<Vec<String>> = TryOnce::new();
    cached_gpu_eps(&EPS, || {
        let env = match environment() {
            Ok(env) => env,
            Err(error) => {
                tracing::warn!(%error, "ONNX Runtime environment unavailable; no plugin execution providers");
                return Ok(Vec::new());
            }
        };
        let before: HashSet<String> = env
            .devices()
            .filter_map(|device| device.ep().ok().map(str::to_owned))
            .collect();
        for (name, path) in plugin_libraries()? {
            match env.register_ep_library(name.as_str(), &path) {
                Ok(()) => {
                    tracing::info!(ep = %name, library = %crate::redact::redact_fs_path(&path), "plugin execution provider registered");
                }
                Err(error) => {
                    tracing::warn!(ep = %name, library = %crate::redact::redact_fs_path(&path), %error, "plugin execution provider failed to register");
                }
            }
        }
        let mut eps = Vec::new();
        for device in env.devices() {
            if !matches!(device.hardware_device().ty(), DeviceType::GPU) {
                continue;
            }
            if let Ok(ep) = device.ep()
                && !before.contains(ep)
                && !eps.iter().any(|known| known == ep)
            {
                eps.push(ep.to_owned());
            }
        }
        Ok(eps)
    })
}

fn cached_gpu_eps(
    cache: &TryOnce<Vec<String>>,
    discover: impl FnOnce() -> std::result::Result<Vec<String>, String>,
) -> &[String] {
    match cache.get_or_try_init(discover) {
        Ok(eps) => eps,
        Err(error) => {
            tracing::info!(%error, "GPU plugin discovery unavailable; trying built-in providers");
            &[]
        }
    }
}

fn validate_io_contract(
    inputs: &[(&str, &ValueType)],
    outputs: &[(&str, &ValueType)],
    manifest: &ModelManifest,
) -> Result<()> {
    let (_, in_ty) = inputs
        .iter()
        .find(|(name, _)| *name == manifest.input.name)
        .ok_or_else(|| {
            Error::Unsupported(format!(
                "precise model input '{}' not found in ONNX graph",
                manifest.input.name
            ))
        })?;
    let ValueType::Tensor {
        ty: in_elem,
        shape: in_shape,
        ..
    } = in_ty
    else {
        return Err(Error::Unsupported(format!(
            "precise model input '{}' must be a float32 tensor",
            manifest.input.name
        )));
    };
    if *in_elem != TensorElementType::Float32 {
        return Err(Error::Unsupported(format!(
            "precise model input '{}' has dtype {:?} (expected Float32)",
            manifest.input.name, in_elem
        )));
    }
    if in_shape.len() != 4 {
        return Err(Error::Unsupported(format!(
            "precise model input '{}' has rank {} (expected 4)",
            manifest.input.name,
            in_shape.len()
        )));
    }
    let side = i64::from(manifest.input.size);
    let expected_dims: [i64; 3] = match manifest.input.layout {
        InputLayout::Nchw => [3, side, side],
        InputLayout::Nhwc => [side, side, 3],
    };
    if in_shape[0] > 0 && in_shape[0] != 1 {
        // Static batch size other than dynamic (-1) can fail on partial batches.
        return Err(Error::Unsupported(format!(
            "precise model input '{}' has static batch dim {} (expected dynamic -1)",
            manifest.input.name, in_shape[0]
        )));
    }
    for (axis, (&actual, expected)) in in_shape[1..4].iter().zip(expected_dims).enumerate() {
        if actual > 0 && actual != expected {
            return Err(Error::Unsupported(format!(
                "precise model input '{}' axis {} is {} (expected {} for {:?} {}x{})",
                manifest.input.name,
                axis + 1,
                actual,
                expected,
                manifest.input.layout,
                manifest.input.size,
                manifest.input.size
            )));
        }
    }

    let (_, out_ty) = outputs
        .iter()
        .find(|(name, _)| *name == manifest.output.name)
        .ok_or_else(|| {
            Error::Unsupported(format!(
                "precise model output '{}' not found in ONNX graph",
                manifest.output.name
            ))
        })?;
    let ValueType::Tensor {
        ty: out_elem,
        shape: out_shape,
        ..
    } = out_ty
    else {
        return Err(Error::Unsupported(format!(
            "precise model output '{}' must be a float32 tensor",
            manifest.output.name
        )));
    };
    if *out_elem != TensorElementType::Float32 {
        return Err(Error::Unsupported(format!(
            "precise model output '{}' has dtype {:?} (expected Float32)",
            manifest.output.name, out_elem
        )));
    }
    if out_shape.len() != 2 {
        return Err(Error::Unsupported(format!(
            "precise model output '{}' has rank {} (expected 2)",
            manifest.output.name,
            out_shape.len()
        )));
    }
    let expected_out = i64::try_from(manifest.output.dims).unwrap_or(i64::MAX);
    if out_shape[1] > 0 && out_shape[1] != expected_out {
        return Err(Error::Unsupported(format!(
            "precise model output '{}' has dims {} (expected {})",
            manifest.output.name, out_shape[1], expected_out
        )));
    }
    Ok(())
}

pub struct ModelSession {
    #[expect(
        clippy::box_collection,
        reason = "keep the opt-in cache out of every session slot and its enclosing worker enum"
    )]
    bindings: Option<Box<std::collections::HashMap<usize, ort::session::IoBinding>>>,
    session: Session,
    pub provider: Provider,
    input_name: String,
    output_name: String,
    input_size: u32,
    input_layout: InputLayout,
    input_floats: usize,
    output_dims: usize,
}

fn ort_err<R>(context: &str) -> impl FnOnce(ort::Error<R>) -> Error + '_ {
    move |e| Error::Unsupported(format!("{context}: {e}"))
}

impl ModelSession {
    /// One session with `intra_threads` threads and the given [`ModelManifest`] contract. `gpu`
    /// tries the GPU providers first (module docs), and any failure falls back to the next one,
    /// ending on CPU.
    pub fn new_with_contract(
        model: &Path,
        manifest: &ModelManifest,
        intra_threads: usize,
        gpu: bool,
    ) -> Result<Self> {
        init_runtime()?;
        let plugins = if gpu { plugin_gpu_eps() } else { &[] };
        let order = attempt_order(gpu, plugins);
        let (cpu, gpu_attempts) = order.split_last().expect("CPU is always last");
        for provider in gpu_attempts {
            match Self::build(model, manifest, intra_threads, provider) {
                Ok(session) => return Ok(session),
                Err(error) => {
                    tracing::warn!(?provider, %error, "precise scan GPU provider unavailable; trying the next");
                }
            }
        }
        Self::build(model, manifest, intra_threads, cpu)
    }

    fn build(
        model: &Path,
        manifest: &ModelManifest,
        intra_threads: usize,
        provider: &Provider,
    ) -> Result<Self> {
        let env = environment()?;
        let mut builder = Session::builder(env)
            .map_err(ort_err("session builder"))?
            .with_optimization_level(GraphOptimizationLevel::All)
            .map_err(ort_err("optimization level"))?
            .with_intra_threads(intra_threads.max(1))
            .map_err(ort_err("intra threads"))?
            .with_inter_threads(1)
            .map_err(ort_err("inter threads"))?;
        // CPU inference competes with decoding and other sessions. Let ORT
        // redistribute the remaining work as worker availability changes.
        if !provider.is_gpu() && intra_threads > 1 {
            builder = builder
                .with_dynamic_block_base(4)
                .map_err(ort_err("dynamic CPU blocks"))?;
        }
        if let Some(spin) = super::eval::EvalOverrides::from_env().spin {
            builder = builder
                .with_intra_op_spinning(spin)
                .map_err(ort_err("intra-op spinning"))?;
        }
        if provider.is_gpu() {
            builder = builder
                // DirectML requires sequential execution without memory patterns; kept for every GPU EP.
                .with_parallel_execution(false)
                .map_err(ort_err("execution mode"))?
                .with_memory_pattern(false)
                .map_err(ort_err("memory pattern"))?;
        }
        match provider {
            Provider::Cpu => {}
            Provider::BuiltinGpu => {
                builder = builder
                    .with_execution_providers([builtin_gpu_provider()])
                    .map_err(ort_err("GPU execution provider"))?;
            }
            Provider::Plugin(ep) => {
                let devices: Vec<_> = env
                    .devices()
                    .filter(|device| {
                        device.ep().is_ok_and(|name| name == ep)
                            && matches!(device.hardware_device().ty(), DeviceType::GPU)
                    })
                    .collect();
                if devices.is_empty() {
                    return Err(Error::Unsupported(format!("{ep}: no GPU device")));
                }
                builder = builder
                    .with_devices(devices, None)
                    .map_err(ort_err("plugin execution provider"))?;
            }
        }
        let session = builder
            .commit_from_file(model)
            .map_err(ort_err("loading precise scan model"))?;
        let inputs: Vec<(&str, &ValueType)> = session
            .inputs()
            .iter()
            .map(|outlet| (outlet.name(), outlet.dtype()))
            .collect();
        let outputs: Vec<(&str, &ValueType)> = session
            .outputs()
            .iter()
            .map(|outlet| (outlet.name(), outlet.dtype()))
            .collect();
        validate_io_contract(&inputs, &outputs, manifest)?;
        let bind = cfg!(windows)
            && *provider == Provider::BuiltinGpu
            && std::env::var_os("DUPESIFT_TRIAL_BIND").is_some();
        if bind {
            tracing::info!("DirectML output reuse trial enabled");
        }
        Ok(Self {
            bindings: bind.then(Box::default),
            session,
            provider: provider.clone(),
            input_name: manifest.input.name.clone(),
            output_name: manifest.output.name.clone(),
            input_size: manifest.input.size,
            input_layout: manifest.input.layout,
            input_floats: manifest.input.tensor_floats(),
            output_dims: manifest.output.dims,
        })
    }

    /// Runs `n` preprocessed tensors and returns `n * output_dims` floats.
    pub fn infer(&mut self, batch: &[f32], n: usize) -> Result<Vec<f32>> {
        self.infer_with_options(batch, n, None)
    }

    /// Runs `n` preprocessed tensors with optional `ort::session::RunOptions` (allowing another
    /// thread to call `RunOptions::terminate()` on stall/cancel).
    pub fn infer_with_options(
        &mut self,
        batch: &[f32],
        n: usize,
        run_options: Option<&ort::session::RunOptions>,
    ) -> Result<Vec<f32>> {
        if batch.len() != n * self.input_floats {
            return Err(Error::Decode(format!(
                "precise batch has {} floats for {n} frames (expected {})",
                batch.len(),
                n * self.input_floats
            )));
        }
        let batch_n = i64::try_from(n).unwrap_or(i64::MAX);
        let side = i64::from(self.input_size);
        let shape = match self.input_layout {
            InputLayout::Nchw => [batch_n, 3, side, side],
            InputLayout::Nhwc => [batch_n, side, side, 3],
        };
        let input = TensorRef::from_array_view((shape, batch)).map_err(ort_err("input tensor"))?;
        let inference_err = |e: ort::Error| Error::Decode(format!("precise inference: {e}"));
        if let Some(cache) = &mut self.bindings
            && (1..=super::BATCH_SIZE).contains(&n)
        {
            let binding = match cache.entry(n) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let mut io = self.session.create_binding().map_err(inference_err)?;
                    let out = ort::value::Tensor::<f32>::new(
                        &ort::memory::Allocator::default(),
                        [n, self.output_dims],
                    )
                    .map_err(inference_err)?;
                    io.bind_output(&self.output_name, out)
                        .map_err(inference_err)?;
                    entry.insert(io)
                }
            };
            // Bind fresh input for every call. Only the CPU output survives between runs.
            let result = (|| {
                binding
                    .bind_input(&self.input_name, &input)
                    .map_err(inference_err)?;
                binding.synchronize_inputs().map_err(inference_err)?;
                let outputs = match run_options {
                    Some(opts) => self.session.run_binding_with_options(binding, opts),
                    None => self.session.run_binding(binding),
                }
                .map_err(inference_err)?;
                binding.synchronize_outputs().map_err(inference_err)?;
                Self::read_output(&outputs, &self.output_name, n, self.output_dims)
            })();
            binding.clear_inputs();
            if result.is_err() {
                cache.remove(&n);
            }
            return result;
        }
        let outputs = match run_options {
            Some(opts) => self
                .session
                .run_with_options(ort::inputs![self.input_name.as_str() => input], opts),
            None => self
                .session
                .run(ort::inputs![self.input_name.as_str() => input]),
        }
        .map_err(inference_err)?;
        Self::read_output(&outputs, &self.output_name, n, self.output_dims)
    }

    fn read_output(
        outputs: &ort::session::SessionOutputs<'_>,
        output_name: &str,
        n: usize,
        output_dims: usize,
    ) -> Result<Vec<f32>> {
        let output = outputs.get(output_name).ok_or_else(|| {
            Error::Unsupported(format!("precise model output '{output_name}' not found"))
        })?;
        // GPU providers may return the output in host-accessible device memory (the OpenVINO
        // plugin's `OpenVINO_shared_GPU`); reading it needs ort's `api-23` (Cargo.toml).
        let (_, values) = output
            .try_extract_tensor::<f32>()
            .map_err(|e| Error::Unsupported(format!("precise output: {e}")))?;
        if values.len() != n * output_dims {
            return Err(Error::Unsupported(format!(
                "precise output has {} values for {n} frames (expected {})",
                values.len(),
                n * output_dims
            )));
        }
        Ok(values.to_vec())
    }
}

#[cfg(windows)]
fn builtin_gpu_provider() -> ort::ep::ExecutionProviderDispatch {
    ort::ep::DirectML::default().build().error_on_failure()
}

#[cfg(not(windows))]
fn builtin_gpu_provider() -> ort::ep::ExecutionProviderDispatch {
    ort::ep::CUDA::default().build().error_on_failure()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a staged product model and a working DirectML adapter"]
    fn dml_reused_output_tracks_changed_inputs_and_partial_batches() {
        let model = super::super::model::model_path().unwrap();
        let manifest = ModelManifest::default_contract();
        let mut s = ModelSession::new_with_contract(&model, &manifest, 2, true).unwrap();
        assert_eq!(s.provider, Provider::BuiltinGpu);
        let opts = ort::session::RunOptions::new().unwrap();
        let mut bindings = Box::default();
        for (i, n) in [2, 2, 1, 16, 2, 16].into_iter().enumerate() {
            let x: Vec<_> = (0..n * manifest.input.tensor_floats())
                .map(|k| f32::from(u8::try_from((k + i * 31) % 241).unwrap()) / 241.0 - 0.5)
                .collect();
            s.bindings = None;
            let expected = s.infer(&x, n).unwrap();
            s.bindings = Some(bindings);
            let actual = s.infer_with_options(&x, n, Some(&opts)).unwrap();
            assert!(
                actual
                    .iter()
                    .zip(&expected)
                    .all(|(a, b)| a.to_bits() == b.to_bits())
            );
            bindings = s.bindings.take().unwrap();
        }
        assert_eq!(bindings.len(), 3);
        s.bindings = Some(bindings);
        let inputs = [
            vec![0.25; 2 * manifest.input.tensor_floats()],
            vec![-0.5; 2 * manifest.input.tensor_floats()],
        ];
        let expected = inputs.each_ref().map(|x| s.infer(x, 2).unwrap());
        assert_ne!(expected[0], expected[1]);
        for i in 0..10_000 {
            let k = i % 2;
            let got = s.infer_with_options(&inputs[k], 2, Some(&opts)).unwrap();
            assert_eq!(got, expected[k]);
        }
    }

    /// On a machine with a GPU provider, the GPU output must be readable (the `OpenVINO` plugin
    /// returns host-accessible device memory, which api-22 rejected as "not CPU accessible") and
    /// agree with a CPU session; skipped without a GPU or when the GPU cannot run the model.
    #[test]
    fn gpu_output_is_readable_and_matches_cpu_when_available() {
        // Missing assets fail under DUPESIFT_REQUIRE_PRECISE (set by the runner when they are staged).
        let require = std::env::var_os("DUPESIFT_REQUIRE_PRECISE").is_some();
        let Some(model) = super::super::model::model_path() else {
            assert!(
                !require,
                "DUPESIFT_REQUIRE_PRECISE is set but the model was not found"
            );
            eprintln!("SKIP gpu output: model not staged");
            return;
        };
        if library_path().is_none() {
            assert!(
                !require,
                "DUPESIFT_REQUIRE_PRECISE is set but ONNX Runtime was not found"
            );
            eprintln!("SKIP gpu output: ONNX Runtime not staged");
            return;
        }
        let manifest = ModelManifest::default_contract();
        let mut session = ModelSession::new_with_contract(&model, &manifest, 1, true).unwrap();
        if !session.provider.is_gpu() {
            eprintln!("SKIP gpu output: no GPU provider");
            return;
        }
        let batch: Vec<f32> = (0..2 * manifest.input.tensor_floats())
            .map(|i| f32::from(u8::try_from(i % 241).unwrap()) / 241.0 - 0.5)
            .collect();
        let got = match session.infer(&batch, 2) {
            Ok(out) => out,
            // Only a failing run means the GPU cannot run the model (gpu_probe keeps such GPUs on
            // the CPU); a run that succeeded but whose output cannot be read or has the wrong
            // shape ("precise output…", "precise model output…") is the regression guarded here.
            Err(error) if error.to_string().contains("precise inference:") => {
                eprintln!("SKIP gpu output: GPU cannot run the model: {error}");
                return;
            }
            Err(error) => panic!("GPU output not usable: {error}"),
        };
        let mut cpu = ModelSession::new_with_contract(&model, &manifest, 1, false).unwrap();
        let want = cpu.infer(&batch, 2).unwrap();
        assert_eq!(got.len(), want.len());
        // Same bar as gpu_probe: GPU and CPU embeddings of each frame agree in direction.
        for (g, c) in got
            .chunks(manifest.output.dims)
            .zip(want.chunks(manifest.output.dims))
        {
            let dot: f64 = g
                .iter()
                .zip(c)
                .map(|(a, b)| f64::from(*a) * f64::from(*b))
                .sum();
            let norm = |v: &[f32]| v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
            let cosine = dot / (norm(g) * norm(c));
            assert!(cosine >= 0.99, "GPU vs CPU cosine {cosine}");
        }
        eprintln!("gpu output compared with CPU on {:?}", session.provider);
    }

    #[test]
    fn plugin_discovery_retries_load_failure_then_reuses_success() {
        let cache = TryOnce::new();
        assert!(cached_gpu_eps(&cache, || Err("temporary load failure".into())).is_empty());
        assert_eq!(
            cached_gpu_eps(&cache, || Ok(vec!["test EP".into()])),
            ["test EP"]
        );
        assert_eq!(
            cached_gpu_eps(&cache, || panic!("already registered")),
            ["test EP"]
        );
    }

    #[test]
    fn cpu_only_without_the_gpu_setting() {
        let plugins = ["OpenVINOExecutionProvider".to_owned()];
        assert_eq!(attempt_order(false, &plugins), [Provider::Cpu]);
    }

    #[test]
    fn plugins_then_builtin_gpu_then_cpu() {
        let plugins = [
            "NvTensorRTRTXExecutionProvider".to_owned(),
            "OpenVINOExecutionProvider".to_owned(),
        ];
        assert_eq!(
            attempt_order(true, &plugins),
            [
                Provider::Plugin(plugins[0].clone()),
                Provider::Plugin(plugins[1].clone()),
                Provider::BuiltinGpu,
                Provider::Cpu,
            ]
        );
        assert_eq!(
            attempt_order(true, &[]),
            [Provider::BuiltinGpu, Provider::Cpu]
        );
        assert!(!Provider::Cpu.is_gpu());
        assert!(Provider::BuiltinGpu.is_gpu());
    }

    #[test]
    fn openvino_plugin_found_only_when_present() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert_eq!(openvino_plugin_in(dir.path()), None);
        let plugin = dir
            .path()
            .join("libonnxruntime_providers_openvino_plugin.so");
        std::fs::write(&plugin, b"").expect("write");
        assert_eq!(openvino_plugin_in(dir.path()), Some(plugin));
    }

    #[test]
    fn build_info_version_requires_an_explicit_semver() {
        assert_eq!(
            build_info_version("ORT Build Info: git-branch=HEAD, git-commit-id=0d68ff6b3b"),
            None
        );
        assert_eq!(
            build_info_version("ORT Build Info: git-branch=rel-1.32.0, build type=Release"),
            Some("1.32.0")
        );
        assert_eq!(build_info_version("ONNX Runtime v1.24.4"), Some("1.24.4"));
        assert_eq!(
            build_info_version("ORT Build Info: git-commit-id=123.456"),
            None
        );
    }

    #[test]
    fn io_contract_validation_accepts_matching_and_rejects_mismatches_as_unsupported() {
        use ort::value::{Shape, SymbolicDimensions};

        let tensor = |ty: TensorElementType, dims: &[i64]| ValueType::Tensor {
            ty,
            shape: Shape::new(dims.iter().copied()),
            dimension_symbols: SymbolicDimensions::new(vec![String::new(); dims.len()]),
        };

        let manifest = ModelManifest::default_contract();
        let ok_in = tensor(TensorElementType::Float32, &[-1, 3, 256, 256]);
        let ok_out = tensor(TensorElementType::Float32, &[-1, 512]);
        validate_io_contract(&[("input", &ok_in)], &[("output", &ok_out)], &manifest)
            .expect("matching default student contract");

        // Wrong input name -> Unsupported
        let err = validate_io_contract(&[("images", &ok_in)], &[("output", &ok_out)], &manifest)
            .unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)), "{err}");

        // Wrong output name -> Unsupported
        let err =
            validate_io_contract(&[("input", &ok_in)], &[("emb", &ok_out)], &manifest).unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)), "{err}");

        // Wrong dtype -> Unsupported
        let fp16_in = tensor(TensorElementType::Float16, &[-1, 3, 256, 256]);
        let err = validate_io_contract(&[("input", &fp16_in)], &[("output", &ok_out)], &manifest)
            .unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)), "{err}");

        // Wrong layout / size (NHWC vs NCHW) -> Unsupported
        let nhwc_in = tensor(TensorElementType::Float32, &[-1, 256, 256, 3]);
        let err = validate_io_contract(&[("input", &nhwc_in)], &[("output", &ok_out)], &manifest)
            .unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)), "{err}");

        // Wrong output dims -> Unsupported
        let out_256 = tensor(TensorElementType::Float32, &[-1, 256]);
        let err = validate_io_contract(&[("input", &ok_in)], &[("output", &out_256)], &manifest)
            .unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)), "{err}");

        // NHWC student manifest matches NHWC tensor
        let mut student = manifest;
        student.input.name = "images".into();
        student.input.size = 224;
        student.input.layout = InputLayout::Nhwc;
        student.output.name = "emb".into();
        student.output.dims = 256;
        let stu_in = tensor(TensorElementType::Float32, &[-1, 224, 224, 3]);
        validate_io_contract(&[("images", &stu_in)], &[("emb", &out_256)], &student)
            .expect("matching NHWC student contract");
    }
}
