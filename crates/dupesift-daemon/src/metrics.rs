use std::sync::{Mutex, PoisonError};
use std::time::Instant;

#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessMetrics {
    pub cpu_permille: u32,
    pub rss_bytes: u64,
}

pub struct MetricsCollector {
    inner: Mutex<State>,
}

struct State {
    prev_system: Option<SystemCpuTimes>,
    /// Windows: cycle-based utility (Task Manager's figure). `GetSystemTimes` is tick-sampled and read
    /// 31% while 6 parallel FFmpeg decodes kept the CPU ~76% busy (2026-11-13); it stays the fallback.
    #[cfg(windows)]
    utility: Option<imp::ProcessorUtility>,
}

#[derive(Debug, Clone, Copy)]
struct SystemCpuTimes {
    idle: u64,
    total: u64,
}

impl Default for MetricsCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl MetricsCollector {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(State {
                prev_system: imp::system_cpu_times(),
                #[cfg(windows)]
                utility: imp::ProcessorUtility::open(),
            }),
        }
    }

    #[must_use]
    pub fn sample(&self) -> ProcessMetrics {
        let current = imp::system_cpu_times();
        let rss_bytes = imp::rss_bytes();

        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);

        let cpu_permille = system_busy_permille(state.prev_system, current);
        #[cfg(windows)]
        let cpu_permille = state
            .utility
            .as_mut()
            .and_then(imp::ProcessorUtility::permille)
            .unwrap_or(cpu_permille);

        state.prev_system = current;

        ProcessMetrics {
            cpu_permille,
            rss_bytes,
        }
    }
}

fn system_busy_permille(prev: Option<SystemCpuTimes>, current: Option<SystemCpuTimes>) -> u32 {
    let (Some(prev), Some(current)) = (prev, current) else {
        return 0;
    };
    let total_delta = current.total.saturating_sub(prev.total);
    if total_delta == 0 {
        return 0;
    }
    let idle_delta = current.idle.saturating_sub(prev.idle);
    let busy_delta = total_delta.saturating_sub(idle_delta);
    let permille = (u128::from(busy_delta) * 1000 / u128::from(total_delta)).min(1000);
    #[allow(clippy::cast_possible_truncation)]
    let permille = permille as u32;
    permille
}

/// Available physical memory, capped by a Linux container quota when one is present.
#[must_use]
pub fn available_physical_memory_bytes() -> Option<u64> {
    imp::available_physical_memory_bytes()
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use super::SystemCpuTimes;
    use windows_sys::Win32::System::Performance::{
        PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW,
        PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetSystemTimes};

    /// Not exported by `windows-sys`: let utility exceed 100% under clock boost (we cap it ourselves).
    const PDH_FMT_NOCAP100: u32 = 0x8000;

    /// PDH query for `\Processor Information(_Total)\% Processor Utility`. Each read covers the time
    /// since the previous collect, like the `GetSystemTimes` deltas it replaces.
    pub struct ProcessorUtility {
        query: PDH_HQUERY,
        counter: PDH_HCOUNTER,
    }

    // SAFETY: PDH query and counter handles are not tied to the creating thread; the collector only
    // touches them under its mutex, so they are never used concurrently.
    unsafe impl Send for ProcessorUtility {}

    impl ProcessorUtility {
        pub fn open() -> Option<Self> {
            let path: Vec<u16> = r"\Processor Information(_Total)\% Processor Utility"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut query: PDH_HQUERY = std::ptr::null_mut();
            let mut counter: PDH_HCOUNTER = std::ptr::null_mut();
            // SAFETY: out-pointers are live locals; `path` is NUL-terminated and outlives the call.
            unsafe {
                if PdhOpenQueryW(std::ptr::null(), 0, &raw mut query) != 0 {
                    return None;
                }
                if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &raw mut counter) != 0 {
                    PdhCloseQuery(query);
                    return None;
                }
                // A rate counter needs a first sample before it can report.
                PdhCollectQueryData(query);
                Some(Self { query, counter })
            }
        }

        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        pub fn permille(&mut self) -> Option<u32> {
            let mut value = PDH_FMT_COUNTERVALUE::default();
            // SAFETY: handles came from a successful open and stay valid until drop; `value` is a live local.
            let ok = unsafe {
                PdhCollectQueryData(self.query) == 0
                    && PdhGetFormattedCounterValue(
                        self.counter,
                        PDH_FMT_DOUBLE | PDH_FMT_NOCAP100,
                        std::ptr::null_mut(),
                        &raw mut value,
                    ) == 0
            };
            // SAFETY: PDH_FMT_DOUBLE fills the `doubleValue` member.
            let percent = unsafe { value.Anonymous.doubleValue };
            (ok && percent.is_finite()).then(|| (percent * 10.0).round().clamp(0.0, 1000.0) as u32)
        }
    }

    impl Drop for ProcessorUtility {
        fn drop(&mut self) {
            // SAFETY: the query handle came from PdhOpenQueryW and is closed once.
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }

    #[allow(clippy::cast_sign_loss)]
    pub fn system_cpu_times() -> Option<SystemCpuTimes> {
        let mut idle = 0i64;
        let mut kernel = 0i64;
        let mut user = 0i64;
        // SAFETY: `idle`/`kernel`/`user`는 스택에 살아있는 유효한 `i64` 로컬 변수이고,
        // GetSystemTimes는 각 포인터가 가리키는 FILETIME 크기(8바이트)만큼만 쓴다 —
        // i64와 크기·정렬이 일치해 out-of-bounds 쓰기가 없다.
        let ok = unsafe {
            GetSystemTimes(
                std::ptr::addr_of_mut!(idle).cast(),
                std::ptr::addr_of_mut!(kernel).cast(),
                std::ptr::addr_of_mut!(user).cast(),
            )
        };
        if ok == 0 {
            return None;
        }
        let total = (kernel as u64).saturating_add(user as u64);
        Some(SystemCpuTimes {
            idle: idle as u64,
            total,
        })
    }

    #[allow(clippy::cast_possible_truncation)]
    pub fn rss_bytes() -> u64 {
        // SAFETY: PROCESS_MEMORY_COUNTERS는 정수 필드로만 이뤄진 POD 구조체라
        // 전부 0인 비트 패턴도 유효한 값이다.
        let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: GetCurrentProcess()는 항상 유효한 pseudo-handle을 돌려주고 닫을
        // 필요가 없다. `counters`는 유효한 로컬 변수이고 `cb`에 그 크기를 미리
        // 채워뒀으므로 GetProcessMemoryInfo가 그 범위 안에서만 쓴다.
        let ok = unsafe {
            GetProcessMemoryInfo(
                GetCurrentProcess(),
                std::ptr::addr_of_mut!(counters),
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            )
        };
        if ok == 0 {
            return 0;
        }
        counters.WorkingSetSize as u64
    }

    pub fn available_physical_memory_bytes() -> Option<u64> {
        // SAFETY: the structure contains only integer fields, so an all-zero value is valid;
        // `dwLength` is set before passing its live address to GlobalMemoryStatusEx.
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength =
            u32::try_from(std::mem::size_of::<MEMORYSTATUSEX>()).expect("MEMORYSTATUSEX fits u32");
        // SAFETY: `status` is a valid out-parameter with the matching API structure size.
        let ok = unsafe { GlobalMemoryStatusEx(std::ptr::addr_of_mut!(status)) };
        (ok != 0).then_some(status.ullAvailPhys)
    }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod imp {
    use super::SystemCpuTimes;

    pub fn system_cpu_times() -> Option<SystemCpuTimes> {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let first = stat.lines().next()?;
        let mut fields = first.split_ascii_whitespace();
        if fields.next()? != "cpu" {
            return None;
        }
        let values: Vec<u64> = fields.filter_map(|f| f.parse::<u64>().ok()).collect();
        if values.len() < 4 {
            return None;
        }
        let total: u64 = values.iter().copied().fold(0u64, u64::saturating_add);
        let idle = values[3].saturating_add(values.get(4).copied().unwrap_or(0));
        Some(SystemCpuTimes { idle, total })
    }

    #[allow(clippy::cast_sign_loss)]
    pub fn rss_bytes() -> u64 {
        let Ok(statm) = std::fs::read_to_string("/proc/self/statm") else {
            return 0;
        };
        let Some(resident_pages) = statm
            .split_ascii_whitespace()
            .nth(1)
            .and_then(|field| field.parse::<u64>().ok())
        else {
            return 0;
        };
        // SAFETY: sysconf(_SC_PAGESIZE)는 포인터를 넘기지 않는 순수 조회 호출이라
        // 항상 안전하다 — 실패 시 -1을 돌려주며, 아래에서 그 경우를 처리한다.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if page_size <= 0 {
            return 0;
        }
        resident_pages.saturating_mul(page_size as u64)
    }

    pub fn available_physical_memory_bytes() -> Option<u64> {
        let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
        let available_kib = meminfo.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key == "MemAvailable").then(|| {
                value
                    .split_ascii_whitespace()
                    .next()
                    .and_then(|n| n.parse::<u64>().ok())
            })?
        })?;
        let available = available_kib.saturating_mul(1024);
        Some(cgroup_memory_available().map_or(available, |quota| available.min(quota)))
    }

    fn cgroup_memory_available() -> Option<u64> {
        for (limit_path, current_path) in [
            ("/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory.current"),
            (
                "/sys/fs/cgroup/memory/memory.limit_in_bytes",
                "/sys/fs/cgroup/memory/memory.usage_in_bytes",
            ),
        ] {
            let Ok(limit) = std::fs::read_to_string(limit_path) else {
                continue;
            };
            let Ok(limit) = limit.trim().parse::<u64>() else {
                continue;
            };
            let current = std::fs::read_to_string(current_path)
                .ok()?
                .trim()
                .parse::<u64>()
                .ok()?;
            return Some(limit.saturating_sub(current));
        }
        None
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::SystemCpuTimes;

    pub fn system_cpu_times() -> Option<SystemCpuTimes> {
        None
    }

    pub fn rss_bytes() -> u64 {
        0
    }

    pub fn available_physical_memory_bytes() -> Option<u64> {
        None
    }
}

pub struct ThroughputTracker {
    inner: Mutex<ThroughputState>,
}

#[allow(clippy::struct_field_names)]
struct ThroughputState {
    prev_bytes: Option<u64>,
    prev_time: Instant,
}

impl Default for ThroughputTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ThroughputTracker {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(ThroughputState {
                prev_bytes: None,
                prev_time: Instant::now(),
            }),
        }
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    #[must_use]
    pub fn update(&self, total_bytes: u64) -> u64 {
        let now = Instant::now();
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(prev_bytes) = state.prev_bytes else {
            state.prev_bytes = Some(total_bytes);
            state.prev_time = now;
            return 0;
        };
        let elapsed = now.duration_since(state.prev_time);
        let delta_bytes = total_bytes.saturating_sub(prev_bytes);
        let bps = if elapsed.as_millis() > 0 {
            (delta_bytes as f64 / elapsed.as_secs_f64()) as u64
        } else {
            0
        };
        state.prev_bytes = Some(total_bytes);
        state.prev_time = now;
        bps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_collector_returns_valid_values() {
        let c = MetricsCollector::new();
        std::thread::sleep(std::time::Duration::from_millis(10));
        let m = c.sample();
        assert!(m.cpu_permille <= 1000);
        #[cfg(any(windows, target_os = "linux"))]
        assert!(m.rss_bytes > 0, "rss_bytes must be measured, not stubbed");
    }

    #[cfg(windows)]
    #[test]
    fn processor_utility_opens_and_reads_permille() {
        let mut u = imp::ProcessorUtility::open().expect("PDH processor utility counter opens");
        std::thread::sleep(std::time::Duration::from_millis(200));
        let p = u.permille().expect("second collect reports a value");
        assert!(p <= 1000);
    }

    fn snap(idle: u64, total: u64) -> SystemCpuTimes {
        SystemCpuTimes { idle, total }
    }

    #[test]
    fn system_busy_permille_computes_idle_complement() {
        let prev = snap(0, 0);

        assert_eq!(
            system_busy_permille(Some(prev), Some(snap(0, 100))),
            1000,
            "no idle progress over the interval is 100% busy",
        );
        assert_eq!(
            system_busy_permille(Some(prev), Some(snap(100, 100))),
            0,
            "all-idle interval is 0% busy",
        );
        assert_eq!(
            system_busy_permille(Some(prev), Some(snap(50, 100))),
            500,
            "half the ticks busy is 500‰",
        );
    }

    #[test]
    fn system_busy_permille_is_zero_without_baseline_or_progress() {
        let s = snap(10, 50);
        assert_eq!(system_busy_permille(None, Some(s)), 0, "no baseline → 0");
        assert_eq!(system_busy_permille(Some(s), None), 0, "unsupported → 0");
        assert_eq!(
            system_busy_permille(Some(s), Some(s)),
            0,
            "no tick progress → 0 (no divide-by-zero)",
        );
    }

    #[test]
    fn system_busy_permille_clamps_anomalous_idle_overshoot() {
        let prev = snap(100, 100);
        let current = snap(250, 200);
        assert_eq!(
            system_busy_permille(Some(prev), Some(current)),
            0,
            "idle overshoot clamps busy to 0, never underflows",
        );
    }

    #[test]
    fn throughput_tracker_basic() {
        let t = ThroughputTracker::new();
        assert_eq!(
            t.update(10_000_000),
            0,
            "first sample establishes a baseline"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
        let bps = t.update(11_000_000);
        assert!(bps > 0, "expected non-zero throughput, got {bps}");
    }

    #[test]
    fn throughput_tracker_does_not_count_preexisting_bytes() {
        let t = ThroughputTracker::new();
        assert_eq!(t.update(50_000_000_000), 0);
    }

    #[test]
    fn child_cpu_ticks_are_included_in_system_busy_permille() {
        let prev = snap(800, 1000);
        let current = snap(800, 1200);

        let permille = system_busy_permille(Some(prev), Some(current));
        assert_eq!(
            permille, 1000,
            "child-process busy ticks must be reflected: idle_delta=0, \
             total_delta=200 → 1000‰ (self-only reversion would yield 0‰)"
        );
    }

    #[test]
    fn partial_child_busy_gives_nonzero_system_permille() {
        let prev = snap(0, 0);
        let current = snap(400, 1000);

        let permille = system_busy_permille(Some(prev), Some(current));
        assert_eq!(
            permille, 600,
            "600/1000 busy ticks should yield 600‰; \
             self-only reversion would see daemon-self_delta=0 → 0‰"
        );
    }
}
