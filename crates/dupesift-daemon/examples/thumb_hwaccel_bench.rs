//! 썸네일 하드웨어 가속 벤치. 분위수 인덱스와 평균 계산에만 쓰는 캐스팅이라
//! 정밀도·절단 경고는 측정 의미에 영향이 없다.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines
)]
#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dupesift_core::types::Blake3Hash;
use dupesift_daemon::thumbnails::{ThumbnailFrame, ThumbnailProvider};
use dupesift_parser::fallback::{FfmpegBinaries, decode_thumb_frame_at_cancel, probe_fallback};
use dupesift_synth::render_source;
use tempfile::tempdir;

#[derive(Debug, Clone)]
struct BenchmarkResult {
    scenario: &'static str,
    samples_ms: Vec<f64>,
    success_count: usize,
    error_count: usize,
    completed_before_cancel: usize,
}

impl BenchmarkResult {
    fn new(scenario: &'static str) -> Self {
        Self {
            scenario,
            samples_ms: Vec::new(),
            success_count: 0,
            error_count: 0,
            completed_before_cancel: 0,
        }
    }

    fn record_success(&mut self, elapsed: Duration) {
        self.samples_ms.push(elapsed.as_secs_f64() * 1000.0);
        self.success_count += 1;
    }

    fn record_error(&mut self) {
        self.error_count += 1;
    }

    fn record_completed_before_cancel(&mut self) {
        self.completed_before_cancel += 1;
    }

    fn min_ms(&self) -> f64 {
        self.samples_ms
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min)
    }

    fn max_ms(&self) -> f64 {
        self.samples_ms
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max)
    }

    fn avg_ms(&self) -> f64 {
        if self.samples_ms.is_empty() {
            return 0.0;
        }
        self.samples_ms.iter().sum::<f64>() / self.samples_ms.len() as f64
    }

    fn median_ms(&self) -> f64 {
        if self.samples_ms.is_empty() {
            return 0.0;
        }
        let mut sorted = self.samples_ms.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        sorted[sorted.len() / 2]
    }

    fn p95_ms(&self) -> f64 {
        if self.samples_ms.is_empty() {
            return 0.0;
        }
        let mut sorted = self.samples_ms.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = sorted.len();
        // Nearest-Rank method: rank = ceil(0.95 * N), 0-based index = rank - 1
        let rank = ((n as f64) * 0.95).ceil() as usize;
        let idx = rank.saturating_sub(1).min(n - 1);
        sorted[idx]
    }
}

fn probe_hwaccel_support(bins: &FfmpegBinaries) -> Vec<String> {
    let output = Command::new(bins.ffmpeg()).arg("-hwaccels").output();
    match output {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            text.lines()
                .skip(1) // Skip header "Hardware acceleration methods:"
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        }
        _ => Vec::new(),
    }
}

fn check_active_hwaccel_binding(bins: &FfmpegBinaries, path: &Path, ts_ms: u64) -> String {
    // Run a quick probe with verbose log to see whether ffmpeg binds to a GPU device
    let ss_sec = format!("{:.3}", (ts_ms as f64) / 1000.0);
    let output = Command::new(bins.ffmpeg())
        .args(["-v", "verbose", "-ss", &ss_sec, "-hwaccel", "auto", "-i"])
        .arg(path.as_os_str())
        .args(["-frames:v", "1", "-f", "null", "-"])
        .output();

    match output {
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let mut detected = Vec::new();
            for line in stderr.lines() {
                if line.contains("Loaded libavcodec")
                    || line.contains("Device creation failed")
                    || line.contains("Selected hwaccel")
                    || line.contains("hwaccel")
                    || line.contains("cuda")
                    || line.contains("dxva2")
                    || line.contains("d3d11va")
                    || line.contains("qsv")
                {
                    detected.push(line.trim().to_owned());
                }
            }
            if detected.is_empty() {
                "No specific hardware accel log detected (auto fallback to software or silent)"
                    .to_owned()
            } else {
                detected.join(" | ")
            }
        }
        Err(e) => format!("Failed to probe hwaccel binding: {e}"),
    }
}

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let mut explicit_path: Option<PathBuf> = None;
    let mut iterations: usize = 20;

    for arg in args {
        if let Ok(num) = arg.to_string_lossy().parse::<usize>() {
            iterations = num;
        } else {
            let path = PathBuf::from(&arg);
            if path.exists() {
                explicit_path = Some(path);
            }
        }
    }

    let bins = FfmpegBinaries::resolve()
        .or_else(|_| {
            let vendor_dir = Path::new("vendor/ffmpeg/windows-x86_64");
            if vendor_dir.join("ffmpeg.exe").is_file() {
                Ok(FfmpegBinaries::from_dir(vendor_dir))
            } else {
                Err(dupesift_core::Error::Unsupported(
                    "ffmpeg not found in PATH or vendor/ffmpeg/windows-x86_64".into(),
                ))
            }
        })
        .expect("FFmpeg binaries must be resolvable to run benchmark");

    let _temp_guard;
    let video_path = if let Some(p) = explicit_path {
        p
    } else {
        println!(
            "[+] No video provided. Generating synthetic 1080p test video with dupesift-synth..."
        );
        let dir = tempdir().expect("create temp dir");
        let clip = render_source(
            &bins,
            dir.path(),
            "bench_clip",
            "testsrc",
            5000,
            1920,
            1080,
            30,
            10,
        )
        .expect("render test clip");
        _temp_guard = dir;
        clip
    };

    let meta = probe_fallback(&bins, &video_path).unwrap_or_else(|e| {
        eprintln!("probe_fallback failed for {}: {e}", video_path.display());
        std::process::exit(1);
    });

    let dur_ms = meta
        .duration
        .map_or(0, dupesift_core::VideoDuration::as_millis);
    let width = meta.resolution.width;
    let height = meta.resolution.height;
    let target_ts_ms = (dur_ms / 10).min(5000);

    println!("============================================================");
    println!("  dupesift Thumbnail HW Acceleration & Fallback Benchmark");
    println!("============================================================");
    println!("Video file        : {}", video_path.display());
    println!("Resolution        : {width}x{height}");
    println!("Duration          : {dur_ms} ms");
    println!("Target Timestamp  : {target_ts_ms} ms");
    println!("Iterations        : {iterations}");

    let hwaccels = probe_hwaccel_support(&bins);
    println!(
        "Supported HWAccels: {}",
        if hwaccels.is_empty() {
            "None reported".to_owned()
        } else {
            hwaccels.join(", ")
        }
    );
    let hw_probe_log = check_active_hwaccel_binding(&bins, &video_path, target_ts_ms);
    println!("HW Binding Probe  : {hw_probe_log}");
    println!("============================================================\n");

    let provider_temp = tempdir().expect("create provider cache dir");
    let provider = Arc::new(ThumbnailProvider::new(
        provider_temp.path().to_path_buf(),
        Some(bins.clone()),
    ));
    let test_hash = Blake3Hash::from_bytes([42u8; 32]);

    // 1. Pure Software Decode via ThumbnailProvider (hwaccel = 0)
    println!(
        "[1/4] Measuring Pure Software Decode via ThumbnailProvider (hwaccel = false, {iterations} iterations)..."
    );
    dupesift_daemon::thumbnails::set_hwaccel_enabled(false);
    let mut sw_bench = BenchmarkResult::new("Pure Software (hwaccel=off)");
    let mut sw_uri = None;
    for _ in 0..iterations {
        provider.clear_cache().ok();
        let t0 = Instant::now();
        if let Some(uri) = provider.data_uri(
            &video_path,
            &test_hash,
            ThumbnailFrame::for_request(None, 0),
        ) {
            sw_bench.record_success(t0.elapsed());
            if sw_uri.is_none() {
                sw_uri = Some(uri);
            }
        } else {
            eprintln!("  SW provider thumbnail error");
            sw_bench.record_error();
        }
    }

    // 2. Hardware Accelerated Decode via ThumbnailProvider (hwaccel = 1)
    println!(
        "[2/4] Measuring Hardware Accelerated Decode via ThumbnailProvider (hwaccel = true, {iterations} iterations)..."
    );
    dupesift_daemon::thumbnails::set_hwaccel_enabled(true);
    let mut hw_bench = BenchmarkResult::new("Hardware Accelerated (hwaccel=on)");
    let mut hw_uri = None;
    for _ in 0..iterations {
        provider.clear_cache().ok();
        let t0 = Instant::now();
        if let Some(uri) = provider.data_uri(
            &video_path,
            &test_hash,
            ThumbnailFrame::for_request(None, 0),
        ) {
            hw_bench.record_success(t0.elapsed());
            if hw_uri.is_none() {
                hw_uri = Some(uri);
            }
        } else {
            eprintln!("  HW provider thumbnail error");
            hw_bench.record_error();
        }
    }

    // 3. Injected HW Failure -> Software Fallback on the SAME valid video file
    println!(
        "[3/4] Measuring HW Failure -> Software Fallback on the SAME file ({iterations} iterations)..."
    );
    let mut fallback_bench = BenchmarkResult::new("Injected HW Fail -> SW Fallback");
    for _ in 0..iterations {
        provider.clear_cache().ok();
        let t0 = Instant::now();
        // Emulate ThumbnailProvider's internal decode_and_encode match block:
        // Inject failure on the SAME valid file by calling invalid hwaccel device first
        let injected_hw_attempt = {
            let ss_sec = format!("{:.3}", (target_ts_ms as f64) / 1000.0);
            Command::new(bins.ffmpeg())
                .args([
                    "-v",
                    "error",
                    "-nostdin",
                    "-ss",
                    &ss_sec,
                    "-hwaccel",
                    "injected_invalid_device", // Injected device failure on valid file
                    "-i",
                ])
                .arg(video_path.as_os_str())
                .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "gray", "-"])
                .output()
        };

        // HW attempt fails on this file -> fall back to software decoder on the same file
        let is_hw_err = match injected_hw_attempt {
            Ok(out) => !out.status.success() || out.stdout.is_empty(),
            Err(_) => true,
        };

        let final_res = if is_hw_err {
            // ThumbnailProvider's fallback path:
            decode_thumb_frame_at_cancel(
                &bins,
                &video_path,
                target_ts_ms,
                width,
                height,
                false,
                dupesift_parser::cancel::Cancel::default(),
            )
        } else {
            Err(dupesift_core::Error::Decode(
                "HW failure injection failed to trigger".into(),
            ))
        };

        match final_res {
            Ok(_) => fallback_bench.record_success(t0.elapsed()),
            Err(e) => {
                eprintln!("  Fallback path error: {e}");
                fallback_bench.record_error();
            }
        }
    }

    // 4. In-Flight Cancellation via ThumbnailProvider::cancel_inflight
    println!(
        "[4/4] Measuring In-Flight Cancellation Latency via ThumbnailProvider::cancel_inflight ({iterations} iterations)..."
    );
    let mut cancel_bench = BenchmarkResult::new("In-Flight Cancellation (API)");
    for _ in 0..iterations {
        provider.clear_cache().ok();
        let p_clone = Arc::clone(&provider);
        let v_clone = video_path.clone();
        let h_clone = test_hash;
        let (started_tx, started_rx) = std::sync::mpsc::channel();

        let handle = std::thread::spawn(move || {
            started_tx.send(()).ok();
            p_clone.data_uri(&v_clone, &h_clone, ThumbnailFrame::for_request(None, 0))
        });

        started_rx.recv().ok();
        // Allow the child ffmpeg process to start execution before firing cancellation
        std::thread::sleep(Duration::from_millis(2));

        let cancel_fired_at = Instant::now();
        // Call the actual production cancel_inflight() API
        provider.cancel_inflight();

        let res = handle.join().expect("thread join");
        let cancel_latency = cancel_fired_at.elapsed();

        match res {
            None => {
                // Successfully aborted during in-flight execution
                cancel_bench.record_success(cancel_latency);
            }
            Some(_) => {
                // Finished decoding before cancellation signal reached child process
                cancel_bench.record_completed_before_cancel();
            }
        }
    }

    // 5. Output Parity Verification
    if let (Some(sw), Some(hw)) = (&sw_uri, &hw_uri) {
        println!("\nThumbnail Integrity Check (via ThumbnailProvider):");
        println!("  SW Data URI Size  : {} bytes", sw.len());
        println!("  HW Data URI Size  : {} bytes", hw.len());
        println!("  Data URI Match    : {}", sw == hw);
    }

    // 6. Summary Report
    println!(
        "\n==================================================================================================="
    );
    println!(
        "                                      BENCHMARK SUMMARY REPORT                                     "
    );
    println!(
        "==================================================================================================="
    );
    println!(
        "{:<35} | {:<7} | {:<7} | {:<7} | {:<7} | {:<7} | {:<8} | {:<5}",
        "Scenario", "Avg(ms)", "Med(ms)", "Min(ms)", "P95(ms)", "Max(ms)", "Success", "Fail"
    );
    println!(
        "---------------------------------------------------------------------------------------------------"
    );
    for bench in [&sw_bench, &hw_bench, &fallback_bench, &cancel_bench] {
        println!(
            "{:<35} | {:>7.2} | {:>7.2} | {:>7.2} | {:>7.2} | {:>7.2} | {:>8} | {:>5}",
            bench.scenario,
            bench.avg_ms(),
            bench.median_ms(),
            bench.min_ms(),
            bench.p95_ms(),
            bench.max_ms(),
            bench.success_count,
            bench.error_count
        );
    }
    println!(
        "==================================================================================================="
    );

    let sw_avg = sw_bench.avg_ms();
    let fb_avg = fallback_bench.avg_ms();

    if fallback_bench.success_count > 0 && sw_avg > 0.0 {
        let penalty = fb_avg - sw_avg;
        let penalty_ratio = fb_avg / sw_avg;
        println!(
            "[*] Measured Fallback Overhead : +{penalty:.2} ms (Avg {penalty_ratio:.2}x latency compared to pure SW)"
        );
    }
    if cancel_bench.success_count > 0 {
        println!(
            "[*] In-Flight Cancel Latency   : Avg {:.2} ms (Min {:.2} ms, P95 {:.2} ms, Max {:.2} ms, Aborted: {}, Pre-completed: {})",
            cancel_bench.avg_ms(),
            cancel_bench.min_ms(),
            cancel_bench.p95_ms(),
            cancel_bench.max_ms(),
            cancel_bench.success_count,
            cancel_bench.completed_before_cancel
        );
    }
    println!(
        "===================================================================================================\n"
    );
}
