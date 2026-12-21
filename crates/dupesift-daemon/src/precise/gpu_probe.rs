//! Out-of-process check before learned inference runs on a GPU execution provider.
//!
//! A GPU provider can register and then fail every batch or crash the whole process with an
//! access violation (2026-12-01: `DirectML` on a `GeForce` GT 640 failed each batch and the server
//! exited with 0xC0000005 on the fourth file). A native crash cannot be caught in-process, so the
//! server re-runs itself as a short-lived child ([`PROBE_ARG`]) that builds a GPU and a CPU session,
//! runs a few batches and compares the outputs. Only a clean pass lets the pool use the GPU; any
//! error, mismatch, timeout or crash keeps inference on the CPU with the reason shown in status.
//! The pool runs the check on its own thread while files keep analyzing on the CPU, and retries
//! a check that never reached a verdict (`ProbeFailure.transient`) after a cooldown.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dupesift_core::Error;

use super::model::ModelManifest;
use super::runtime::ModelSession;

/// Hidden command-line switch: `dupesift-server <PROBE_ARG> <model.onnx>`.
pub const PROBE_ARG: &str = "--dupesift-gpu-inference-probe";

// Unit tests replace the child with a pool hook (`TestHooks::gpu_probe`).
#[cfg_attr(test, allow(dead_code))]
const PROBE_TIMEOUT: Duration = Duration::from_secs(120);
const PROBE_BATCHES: usize = 3;
/// Minimum per-frame cosine between GPU and CPU embeddings of the same input.
const MIN_COSINE: f64 = 0.99;

const EXIT_OK: i32 = 0;
const EXIT_SETUP: i32 = 2;
const EXIT_NO_GPU: i32 = 3;
const EXIT_INFER: i32 = 4;
const EXIT_MISMATCH: i32 = 5;
const STAGE_PREFIX: &str = "dupesift-probe-stage ";

/// In the server's `main`: runs the probe and returns its exit code when this process was started
/// as a probe child, otherwise `None`.
#[must_use]
pub fn run_child_if_requested() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != PROBE_ARG {
        return None;
    }
    let Some(model) = args.next() else {
        eprintln!("missing model path");
        return Some(EXIT_SETUP);
    };
    let (code, message) = child_probe(Path::new(&model));
    if code != EXIT_OK {
        eprintln!("{message}");
    }
    Some(code)
}

fn child_probe(model: &Path) -> (i32, String) {
    eprintln!("{STAGE_PREFIX}init");
    let manifest = match ModelManifest::resolve() {
        Ok(resolved) => resolved.manifest,
        Err(error) => return (EXIT_SETUP, format!("model manifest: {error}")),
    };
    if let Err(error) = super::runtime::init_runtime() {
        return (EXIT_SETUP, format!("runtime init: {error}"));
    }
    eprintln!("{STAGE_PREFIX}GPU session creation");
    let mut gpu = match ModelSession::new_with_contract(model, &manifest, 1, true) {
        Ok(session) if session.provider.is_gpu() => session,
        Ok(_) => return (EXIT_NO_GPU, "no GPU execution provider could start".into()),
        Err(error) => return (EXIT_SETUP, format!("GPU session: {error}")),
    };
    eprintln!("{STAGE_PREFIX}CPU session creation");
    let mut cpu = match ModelSession::new_with_contract(model, &manifest, 1, false) {
        Ok(session) => session,
        Err(error) => return (EXIT_SETUP, format!("CPU session: {error}")),
    };
    let n = super::BATCH_SIZE;
    let batch = probe_input(n * manifest.input.tensor_floats());
    let mut batches = Vec::with_capacity(PROBE_BATCHES);
    eprintln!("{STAGE_PREFIX}GPU run");
    for _ in 0..PROBE_BATCHES {
        match gpu.infer(&batch, n) {
            Ok(out) => batches.push(out),
            Err(error) => return (EXIT_INFER, format!("GPU inference failed: {error}")),
        }
    }
    // Analysis also sends partial batches (a file's last frames); a GPU that fails or is wrong
    // only on a smaller batch would otherwise pass here. Its frame is the batch's first frame,
    // so it is checked against the CPU's first embedding below.
    let one = manifest.input.tensor_floats();
    let gpu_single = match gpu.infer(&batch[..one], 1) {
        Ok(out) => out,
        Err(error) => return (EXIT_INFER, format!("GPU inference failed: {error}")),
    };
    eprintln!("{STAGE_PREFIX}CPU run");
    let cpu_out = match cpu.infer(&batch, n) {
        Ok(out) => out,
        Err(error) => return (EXIT_SETUP, format!("CPU inference: {error}")),
    };
    let dims = manifest.output.dims;
    let worst = worst_cosine(&batches, &gpu_single, &cpu_out, dims);
    if worst < MIN_COSINE {
        return (
            EXIT_MISMATCH,
            format!("GPU output differs from CPU (min cosine {worst:.4} < {MIN_COSINE})"),
        );
    }
    eprintln!("{STAGE_PREFIX}teardown");
    (EXIT_OK, String::new())
}

/// Deterministic pseudo-random input in [-2, 2] (roughly the normalized image range).
fn probe_input(len: usize) -> Vec<f32> {
    let mut state: u32 = 0x9E37_79B9;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            #[allow(clippy::cast_precision_loss)]
            let unit = (state >> 8) as f32 / (1u32 << 24) as f32;
            unit.mul_add(4.0, -2.0)
        })
        .collect()
}

fn worst_cosine(batches: &[Vec<f32>], single: &[f32], cpu: &[f32], dims: usize) -> f64 {
    let first = min_cosine(single, cpu.get(..dims).unwrap_or_default(), dims);
    batches
        .iter()
        .map(|batch| min_cosine(batch, cpu, dims))
        .fold(first, f64::min)
}

/// Smallest per-row cosine similarity; 0 when the shapes disagree or a row is empty or non-finite.
fn min_cosine(a: &[f32], b: &[f32], dims: usize) -> f64 {
    if dims == 0 || a.len() != b.len() || a.is_empty() || !a.len().is_multiple_of(dims) {
        return 0.0;
    }
    a.chunks_exact(dims)
        .zip(b.chunks_exact(dims))
        .map(|(x, y)| {
            let (mut dot, mut nx, mut ny) = (0f64, 0f64, 0f64);
            for (&p, &q) in x.iter().zip(y) {
                let (p, q) = (f64::from(p), f64::from(q));
                dot += p * q;
                nx += p * p;
                ny += q * q;
            }
            let cos = dot / (nx.sqrt() * ny.sqrt());
            if cos.is_finite() { cos } else { 0.0 }
        })
        .fold(f64::INFINITY, f64::min)
}

/// Why the GPU check did not pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProbeFailure {
    pub reason: String,
    /// The check never reached a verdict (could not start, timed out, stopped for shutdown):
    /// worth retrying later. A crash, inference error or output mismatch is not.
    pub transient: bool,
}

#[cfg_attr(test, allow(dead_code))]
impl ProbeFailure {
    fn transient(reason: String) -> Self {
        Self {
            reason,
            transient: true,
        }
    }

    fn verdict(reason: String) -> Self {
        Self {
            reason,
            transient: false,
        }
    }
}

/// Runs the probe child for `model` and reports whether GPU inference may be used. Kills the
/// child and returns a transient failure as soon as `shutdown` is set.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn probe(
    model: &Path,
    shutdown: Option<&AtomicBool>,
) -> std::result::Result<(), ProbeFailure> {
    let exe = std::env::current_exe()
        .map_err(|e| ProbeFailure::transient(format!("GPU check could not start: {e}")))?;
    let mut cmd = Command::new(exe);
    cmd.arg(PROBE_ARG)
        .arg(model)
        .env("RUST_LOG", "off")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    let started = Instant::now();
    let mut child = cmd
        .spawn()
        .map_err(|e| ProbeFailure::transient(format!("GPU check could not start: {e}")))?;
    // Drain stderr concurrently so a verbose native runtime cannot fill the pipe and stall the
    // child into a false timeout.
    let stderr_reader = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).into_owned()
        })
    });
    let stop = |child: &mut std::process::Child, reason: String| {
        let _ = child.kill();
        let _ = child.wait();
        Err(reason)
    };
    let status = loop {
        if shutdown.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            break stop(&mut child, "GPU check stopped for shutdown".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if started.elapsed() >= PROBE_TIMEOUT => {
                break stop(
                    &mut child,
                    format!("GPU check timed out after {} s", PROBE_TIMEOUT.as_secs()),
                );
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => break stop(&mut child, format!("GPU check failed: {e}")),
        }
    };
    let stderr = stderr_reader
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    match status {
        Ok(status) => classify(status.code(), &stderr, model),
        Err(reason) => {
            let stage = last_stage(&stderr);
            if stage == "teardown" {
                Err(ProbeFailure::verdict(format!(
                    "GPU inference check passed, but session teardown did not finish ({reason})"
                )))
            } else {
                Err(ProbeFailure::transient(format!("{reason} during {stage}")))
            }
        }
    }
}

fn last_stage(stderr: &str) -> &str {
    stderr
        .lines()
        .rev()
        .find_map(|line| {
            line.strip_prefix(STAGE_PREFIX).filter(|s| {
                matches!(
                    *s,
                    "init"
                        | "GPU session creation"
                        | "CPU session creation"
                        | "GPU run"
                        | "CPU run"
                        | "teardown"
                )
            })
        })
        .unwrap_or("startup")
}

fn classify(code: Option<i32>, stderr: &str, model: &Path) -> Result<(), ProbeFailure> {
    let stage = last_stage(stderr);
    let detail = first_line(stderr, model);
    match code {
        Some(EXIT_OK) if stage == "teardown" => Ok(()),
        Some(EXIT_SETUP | EXIT_NO_GPU | EXIT_INFER | EXIT_MISMATCH) if !detail.is_empty() => {
            Err(ProbeFailure::verdict(detail))
        }
        _ => {
            let status = code.map_or_else(
                || "terminated".to_owned(),
                |code| format!("exit 0x{:08X}", u32::from_ne_bytes(code.to_ne_bytes())),
            );
            let reason = if stage == "teardown" {
                format!("GPU inference check passed, but session teardown failed ({status})")
            } else {
                format!("GPU check failed during {stage} ({status})")
            };
            Err(ProbeFailure::verdict(reason))
        }
    }
}

/// First non-empty stderr line, with private paths redacted and length bounded like
/// `precise_unavailable_reason`.
fn first_line(text: &str, model: &Path) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with(STAGE_PREFIX))
        .unwrap_or("");
    if line.is_empty() {
        return String::new();
    }
    super::format_unavailable_reason(&Error::Unsupported(line.to_owned()), Some(model))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_checks_every_batch() {
        let cpu = vec![1.0, 0.0];
        let batches = [vec![0.0, 1.0], cpu.clone(), cpu.clone()];
        assert!(worst_cosine(&batches, &cpu, &cpu, 2) < MIN_COSINE);
    }

    #[test]
    fn successful_exit_requires_completed_comparison() {
        assert!(classify(Some(EXIT_OK), "", Path::new("model")).is_err());
    }

    #[test]
    fn min_cosine_flags_mismatch_and_bad_shapes() {
        let a = [1.0, 0.0, 0.0, 1.0];
        assert!((min_cosine(&a, &a, 2) - 1.0).abs() < 1e-9);
        let b = [1.0, 0.0, 1.0, 0.0];
        assert!(min_cosine(&a, &b, 2) < 0.01);
        assert!(min_cosine(&a, &a[..2], 2) < 0.01);
        assert!(min_cosine(&[0.0, 0.0], &[0.0, 0.0], 2) < 0.01);
    }

    #[test]
    fn probe_input_is_deterministic_and_bounded() {
        let x = probe_input(1000);
        assert_eq!(x, probe_input(1000));
        assert!(x.iter().all(|v| (-2.0..=2.0).contains(v)));
    }

    #[test]
    fn child_reason_is_first_line_with_model_path_redacted() {
        let model = Path::new("/synthetic/private-user/model.onnx");
        let reason = first_line(
            "\n  GPU inference failed: /synthetic/private-user/model.onnx bad\nmore\n",
            model,
        );
        assert!(reason.contains("GPU inference failed"));
        assert!(!reason.contains("private-user"));
        assert!(first_line("  \n", model).is_empty());
    }

    #[test]
    fn non_probe_args_are_ignored() {
        assert!(run_child_if_requested().is_none());
    }

    #[test]
    fn fake_child_access_violation_distinguishes_run_from_teardown() {
        let model = Path::new("model.onnx");
        let av = Some(-1_073_741_819);
        for (last_stage, expected) in [
            ("GPU run", "failed during GPU run"),
            ("teardown", "check passed, but session teardown failed"),
        ] {
            let stderr = format!("{STAGE_PREFIX}init\n{STAGE_PREFIX}{last_stage}\n");
            let failure = classify(av, &stderr, model).unwrap_err();
            assert!(failure.reason.contains(expected));
            assert!(failure.reason.contains("0xC0000005"));
            assert!(!failure.transient);
            assert_eq!(
                classify(Some(EXIT_OK), &stderr, model).is_ok(),
                last_stage == "teardown"
            );
        }
    }

    #[test]
    #[ignore = "set DUPESIFT_TEST_SERVER and DUPESIFT_TEST_MODEL; requires a working GPU"]
    fn real_gpu_probe_exits_cleanly_after_comparison() {
        let mut command = Command::new(std::env::var_os("DUPESIFT_TEST_SERVER").unwrap());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x4000);
        }
        let result = command
            .arg(PROBE_ARG)
            .arg(std::env::var_os("DUPESIFT_TEST_MODEL").unwrap())
            .output()
            .unwrap();
        assert!(result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr)
                .lines()
                .any(|s| s == "dupesift-probe-stage teardown")
        );
    }
}
