use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::OnceLock;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use dupesift_core::{Error, Result};

use crate::cancel::Cancel;

const POLL_INTERVAL: Duration = Duration::from_millis(50);
const STDERR_LIMIT: usize = 256 * 1024;
/// How long a killed child's pipe readers may take to see EOF before they are detached.
const KILLED_READER_GRACE: Duration = Duration::from_secs(1);

fn read_stderr(mut reader: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take(STDERR_LIMIT as u64)
        .read_to_end(&mut bytes)?;
    io::copy(&mut reader, &mut io::sink())?;
    Ok(bytes)
}

pub(crate) const PROBE_TIMEOUT_SECS: u64 = 60;

pub(crate) const DECODE_FRAME_TIMEOUT_SECS: u64 = 180;

pub(crate) const BATCH_DECODE_TIMEOUT_SECS: u64 = 600;

pub const RENDER_TIMEOUT_SECS: u64 = 600;

pub const TIMEOUT_TOKEN: &str = "timed out after";

static FFMPEG_CHILD_SPAWNED: OnceLock<fn(&Child)> = OnceLock::new();

/// Registers a product observer for FFmpeg children spawned by the parser.
///
/// `FFprobe` and unrelated subprocesses do not invoke `observer`. The first registration wins.
pub fn set_ffmpeg_child_spawned_observer(observer: fn(&Child)) {
    let _ = FFMPEG_CHILD_SPAWNED.set(observer);
}

#[derive(Debug)]
struct ExecutionBudgetState {
    active: usize,
    active_since: Option<Instant>,
    consumed: Duration,
}

/// 파일별 FFmpeg 자식 프로세스가 실제 실행된 wall time만 센다.
/// 여러 자식의 겹친 구간은 한 번만 세며 decode gate 대기는 예산에서 제외한다.
#[derive(Debug, Clone)]
pub struct FfmpegExecutionBudget {
    limit: Duration,
    state: Arc<Mutex<ExecutionBudgetState>>,
}

impl FfmpegExecutionBudget {
    #[must_use]
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            state: Arc::new(Mutex::new(ExecutionBudgetState {
                active: 0,
                active_since: None,
                consumed: Duration::ZERO,
            })),
        }
    }

    fn enter(&self) -> FfmpegExecutionGuard<'_> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.active == 0 {
            state.active_since = Some(Instant::now());
        }
        state.active += 1;
        FfmpegExecutionGuard { budget: self }
    }

    #[must_use]
    pub fn elapsed(&self) -> Duration {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.consumed
            + state
                .active_since
                .filter(|_| state.active > 0)
                .map_or(Duration::ZERO, |started| started.elapsed())
    }

    #[must_use]
    pub fn exhausted(&self) -> bool {
        self.elapsed() >= self.limit
    }
}

struct FfmpegExecutionGuard<'a> {
    budget: &'a FfmpegExecutionBudget,
}

impl Drop for FfmpegExecutionGuard<'_> {
    fn drop(&mut self) {
        let mut state = self
            .budget
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.active = state.active.saturating_sub(1);
        if state.active == 0
            && let Some(started) = state.active_since.take()
        {
            state.consumed = state.consumed.saturating_add(started.elapsed());
        }
    }
}

/// 설정으로 정한 파일당 FFmpeg 실행 시간 상한(ms). 0이면 아직 설정되지 않았다.
static CONFIGURED_FILE_BUDGET_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// 파일당 FFmpeg 실행 시간 상한을 설정값으로 바꾼다. 다음에 시작하는 파일부터 적용된다.
pub fn set_file_execution_budget(budget: Duration) {
    let ms = u64::try_from(budget.as_millis()).unwrap_or(u64::MAX).max(1);
    CONFIGURED_FILE_BUDGET_MS.store(ms, std::sync::atomic::Ordering::Relaxed);
}

/// 파일당 FFmpeg 실행 시간 상한. 옵션 화면의 "파일당 디코드 시간 상한" 설정값을 쓰고, 아직 설정되지
/// 않았으면 기본값을 쓴다.
#[must_use]
pub fn file_execution_budget() -> Duration {
    match CONFIGURED_FILE_BUDGET_MS.load(std::sync::atomic::Ordering::Relaxed) {
        0 => Duration::from_secs(u64::from(dupesift_core::DEFAULT_DECODE_FILE_BUDGET_MINUTES) * 60),
        ms => Duration::from_millis(ms),
    }
}

/// The per-file decode time limit shared by every attempt on one file: a hardware run, its
/// software redo, a colour-matrix retry and the timestamp-grid fallback all draw from the same
/// limit, as the Options setting ("per-file decode time limit") describes. Each attempt starts
/// with [`remaining`](Self::remaining) and [`charge`](Self::charge)s the decoder time it used
/// (disk-rate and queue waits excluded, as before).
#[derive(Debug)]
pub struct FileBudgetClock {
    limit: Duration,
    spent_ns: std::sync::atomic::AtomicU64,
}

impl FileBudgetClock {
    #[must_use]
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            spent_ns: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// A clock with the configured per-file limit ([`file_execution_budget`]).
    #[must_use]
    pub fn for_file() -> Self {
        Self::new(file_execution_budget())
    }

    #[must_use]
    pub fn remaining(&self) -> Duration {
        self.limit.saturating_sub(Duration::from_nanos(
            self.spent_ns.load(std::sync::atomic::Ordering::Relaxed),
        ))
    }

    pub fn charge(&self, used: Duration) {
        let ns = u64::try_from(used.as_nanos()).unwrap_or(u64::MAX);
        let _ = self.spent_ns.fetch_update(
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
            |spent| Some(spent.saturating_add(ns)),
        );
    }
}

/// Charges a [`FileBudgetClock`], when dropped, with the time since `started` minus the waits
/// counted in `excluded` (nanoseconds). Being a guard, it also charges attempts that return
/// early with an error.
pub struct BudgetCharge<'a> {
    clock: &'a FileBudgetClock,
    started: std::time::Instant,
    excluded: &'a [&'a std::sync::atomic::AtomicU64],
}

impl<'a> BudgetCharge<'a> {
    #[must_use]
    pub fn new(
        clock: &'a FileBudgetClock,
        started: std::time::Instant,
        excluded: &'a [&'a std::sync::atomic::AtomicU64],
    ) -> Self {
        Self {
            clock,
            started,
            excluded,
        }
    }
}

impl Drop for BudgetCharge<'_> {
    fn drop(&mut self) {
        let waited = self.excluded.iter().fold(0u64, |sum, ns| {
            sum.saturating_add(ns.load(std::sync::atomic::Ordering::Relaxed))
        });
        self.clock.charge(
            self.started
                .elapsed()
                .saturating_sub(Duration::from_nanos(waited)),
        );
    }
}

fn normalize_program_symbol(program: &std::ffi::OsStr) -> String {
    Path::new(program).file_name().map_or_else(
        || "unknown".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Keeps an FFmpeg/FFprobe child from opening a console window on Windows (`CREATE_NO_WINDOW`).
/// Every child spawn that does not go through [`run_with_timeout`] must call this. No-op elsewhere.
pub fn hide_console_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn is_ffmpeg_program(program: &std::ffi::OsStr) -> bool {
    Path::new(program).file_name().is_some_and(|name| {
        name.eq_ignore_ascii_case("ffmpeg") || name.eq_ignore_ascii_case("ffmpeg.exe")
    })
}

/// Waits for `child` to exit without holding its mutex across blocking waits, so a watchdog can
/// still take the lock and kill a child that hangs after closing stdout. Cancel and a missed
/// exit deadline (`max_wait`) kill through `kill` ("cancelled" / "stalled").
pub fn wait_child_without_holding_lock(
    child: &Mutex<Child>,
    cancel: Cancel<'_>,
    kill: &dyn Fn(&'static str),
    poll: Duration,
    max_wait: Duration,
) -> io::Result<std::process::ExitStatus> {
    let wait_started = Instant::now();
    let poll = poll.max(Duration::from_millis(1));
    let mut kill_sent = false;
    loop {
        let exited = child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_wait()?;
        if let Some(status) = exited {
            return Ok(status);
        }
        if cancel.fired() {
            kill("cancelled");
        } else if !kill_sent && wait_started.elapsed() > max_wait {
            kill_sent = true;
            kill("stalled");
        }
        std::thread::sleep(poll);
    }
}

/// Spawns an FFmpeg/FFprobe child after applying the common console and observer policy.
pub fn spawn_fallback_child(cmd: &mut Command) -> io::Result<Child> {
    hide_console_window(cmd);
    let child = cmd.spawn()?;
    if is_ffmpeg_program(cmd.get_program())
        && let Some(observer) = FFMPEG_CHILD_SPAWNED.get()
    {
        observer(&child);
    }
    Ok(child)
}

pub fn run_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
    caller: &'static str,
) -> Result<Output> {
    run_with_timeout_cancellable(cmd, timeout, Cancel::default(), caller)
}

pub fn run_with_timeout_cancellable(
    cmd: &mut Command,
    timeout: Duration,
    cancel: Cancel<'_>,
    caller: &'static str,
) -> Result<Output> {
    run_with_timeout_cancellable_budgeted(cmd, timeout, cancel, caller, None)
}

pub fn run_with_timeout_cancellable_fn(
    cmd: &mut Command,
    timeout: Duration,
    cancelled: &(dyn Fn() -> bool + Sync),
    caller: &'static str,
) -> Result<Output> {
    run_with_timeout_impl(cmd, timeout, cancelled, caller, None)
}

pub fn run_with_timeout_cancellable_budgeted(
    cmd: &mut Command,
    timeout: Duration,
    cancel: Cancel<'_>,
    caller: &'static str,
    execution_budget: Option<&FfmpegExecutionBudget>,
) -> Result<Output> {
    run_with_timeout_impl(cmd, timeout, &|| cancel.fired(), caller, execution_budget)
}

fn run_with_timeout_impl(
    cmd: &mut Command,
    timeout: Duration,
    cancelled: &(dyn Fn() -> bool + Sync),
    caller: &'static str,
    execution_budget: Option<&FfmpegExecutionBudget>,
) -> Result<Output> {
    let program_symbol = normalize_program_symbol(cmd.get_program());
    #[cfg(windows)]
    let no_window = true;
    #[cfg(not(windows))]
    let no_window = false;
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let spawn_result = spawn_fallback_child(cmd);
    let mut child = match spawn_result {
        Ok(child) => {
            tracing::debug!(
                program = %program_symbol,
                caller,
                pid = child.id(),
                no_window,
                "fallback subprocess spawned"
            );
            child
        }
        Err(err) => {
            tracing::debug!(
                program = %program_symbol,
                caller,
                no_window,
                error = %err,
                "fallback subprocess spawn failed"
            );
            return Err(Error::Io(err));
        }
    };
    let _execution = execution_budget.map(FfmpegExecutionBudget::enter);

    let mut stdout_reader = child.stdout.take().expect("stdout is piped");
    let stderr_reader = child.stderr.take().expect("stderr is piped");

    let stdout_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        stdout_reader.read_to_end(&mut buf).map(|_| buf)
    });
    let stderr_thread = std::thread::spawn(move || read_stderr(stderr_reader));

    let status = poll_until_done(&mut child, timeout, cancelled, execution_budget);
    if let Err(error) = status {
        // The child was killed. A grandchild that inherited the pipes can keep them open long
        // after that, so wait for the readers only briefly and detach them if they are still
        // blocked; they end on their own when the last pipe holder exits.
        let wait_until = Instant::now() + KILLED_READER_GRACE;
        while !(stdout_thread.is_finished() && stderr_thread.is_finished())
            && Instant::now() < wait_until
        {
            std::thread::sleep(POLL_INTERVAL);
        }
        if stdout_thread.is_finished() {
            let _ = stdout_thread.join();
        }
        if stderr_thread.is_finished() {
            let _ = stderr_thread.join();
        }
        return Err(error);
    }
    let stdout = stdout_thread.join();
    let stderr = stderr_thread.join();

    Ok(Output {
        status: status?,
        stdout: stdout.map_err(|_| io::Error::other("stdout reader panicked"))??,
        stderr: stderr.map_err(|_| io::Error::other("stderr reader panicked"))??,
    })
}

fn poll_until_done(
    child: &mut Child,
    timeout: Duration,
    cancelled: &(dyn Fn() -> bool + Sync),
    execution_budget: Option<&FfmpegExecutionBudget>,
) -> Result<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Io(error));
            }
        }
        if cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Cancelled);
        }
        if execution_budget.is_some_and(FfmpegExecutionBudget::exhausted) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Decode(format!(
                "ffmpeg {TIMEOUT_TOKEN} {:.1} s of actual subprocess execution; child killed and reaped",
                execution_budget.map_or(0.0, |budget| budget.limit.as_secs_f64())
            )));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Decode(format!(
                "ffmpeg/ffprobe {TIMEOUT_TOKEN} {:.1} s — child killed and reaped",
                timeout.as_secs_f64()
            )));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    /// Attempts on one file share its limit: a second attempt starts with what the first left,
    /// and excluded waits are not charged.
    #[test]
    fn file_budget_is_shared_across_attempts_and_skips_waits() {
        let clock = FileBudgetClock::new(Duration::from_secs(60));
        clock.charge(Duration::from_secs(50));
        assert_eq!(clock.remaining(), Duration::from_secs(10));
        clock.charge(Duration::from_secs(50));
        assert_eq!(clock.remaining(), Duration::ZERO);

        let clock = FileBudgetClock::new(Duration::from_secs(60));
        let waited = std::sync::atomic::AtomicU64::new(10_000_000_000);
        let excluded = [&waited];
        let started = std::time::Instant::now()
            .checked_sub(Duration::from_secs(30))
            .expect("clock far enough from boot");
        drop(BudgetCharge::new(&clock, started, &excluded));
        let left = clock.remaining();
        // 30 s ran, 10 s of it was an excluded wait: about 40 s remain.
        assert!(
            left <= Duration::from_secs(40) && left > Duration::from_secs(39),
            "{left:?}"
        );
    }

    /// A child that closed stdout but never exits (the uniform stream paths waited on it with
    /// the watchdog already stopped and the child mutex held) is killed on cancel.
    #[test]
    fn child_hanging_after_stdout_eof_is_killed_on_cancel() {
        #[cfg(windows)]
        let mut command = Command::new("ping");
        #[cfg(windows)]
        command.args(["-n", "30", "127.0.0.1"]);
        #[cfg(unix)]
        let mut command = Command::new("sleep");
        #[cfg(unix)]
        command.arg("30");
        let child = Mutex::new(
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let pause = AtomicBool::new(false);
        let reason = Mutex::new(None::<&'static str>);
        let kill = |why: &'static str| {
            let mut slot = reason.lock().unwrap();
            if slot.is_none() {
                *slot = Some(why);
            }
            drop(slot);
            let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
        };
        let started = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                pause.store(true, Ordering::Relaxed);
            });
            let cancel = Cancel {
                pause: Some(&pause),
                ..Cancel::default()
            };
            wait_child_without_holding_lock(
                &child,
                cancel,
                &kill,
                Duration::from_millis(2),
                Duration::from_secs(60),
            )
            .unwrap();
        });
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(*reason.lock().unwrap(), Some("cancelled"));
    }

    #[test]
    fn stderr_is_bounded_and_drained_to_eof() {
        let bytes = vec![b'x'; STDERR_LIMIT + 1024];
        let mut reader = io::Cursor::new(&bytes);
        assert_eq!(read_stderr(&mut reader).unwrap().len(), STDERR_LIMIT);
        assert_eq!(reader.position(), bytes.len() as u64);
    }

    #[test]
    fn observer_targets_ffmpeg_but_not_ffprobe_or_other_children() {
        assert!(is_ffmpeg_program(std::ffi::OsStr::new("ffmpeg")));
        assert!(is_ffmpeg_program(std::ffi::OsStr::new("/opt/tools/ffmpeg")));
        // `\` is a path separator only on Windows; on Linux the whole string is one file name.
        #[cfg(windows)]
        assert!(is_ffmpeg_program(std::ffi::OsStr::new(
            r"D:\tools\FFMPEG.EXE"
        )));
        assert!(!is_ffmpeg_program(std::ffi::OsStr::new("ffprobe.exe")));
        assert!(!is_ffmpeg_program(std::ffi::OsStr::new("powershell.exe")));
    }

    fn sleep_cmd(secs: u64) -> Command {
        if cfg!(windows) {
            let mut cmd = Command::new("powershell");
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!("Start-Sleep -Seconds {secs}"),
            ]);
            cmd
        } else {
            let mut cmd = Command::new("sleep");
            cmd.arg(secs.to_string());
            cmd
        }
    }

    #[test]
    fn execution_budget_ignores_time_without_a_running_child() {
        let budget = FfmpegExecutionBudget::new(Duration::from_millis(100));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(budget.elapsed(), Duration::ZERO);
        assert!(
            !budget.exhausted(),
            "decode-gate or scheduler waits must not consume FFmpeg execution budget"
        );
    }

    #[test]
    fn overlapping_children_count_wall_time_once() {
        let budget = FfmpegExecutionBudget::new(Duration::from_secs(5));
        let window = Instant::now();
        let first = budget.enter();
        let second = budget.enter();
        std::thread::sleep(Duration::from_millis(100));
        drop(first);
        drop(second);
        let wall = window.elapsed();
        let elapsed = budget.elapsed();
        assert!(
            elapsed >= Duration::from_millis(80),
            "active interval was not recorded: {elapsed:?}"
        );
        // 두 자식이 겹친 구간은 한 번만 센다. 실제로 지난 시간보다 길면 중복 계산이다
        // (중복이면 약 2배가 된다). 부하로 sleep이 길어져도 wall도 함께 늘어 흔들리지 않는다.
        assert!(
            elapsed <= wall,
            "overlapping children appear to have been double-counted: {elapsed:?} > wall {wall:?}"
        );
    }

    #[test]
    fn execution_budget_kills_before_the_per_process_timeout() {
        let budget = FfmpegExecutionBudget::new(Duration::from_millis(250));
        let mut cmd = sleep_cmd(60);
        let started = Instant::now();
        let err = run_with_timeout_cancellable_budgeted(
            &mut cmd,
            Duration::from_secs(30),
            Cancel::default(),
            "test",
            Some(&budget),
        )
        .expect_err("execution budget must stop a pathological child");
        assert!(err.to_string().contains(TIMEOUT_TOKEN), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "execution budget did not terminate the child promptly"
        );
    }

    #[test]
    fn timeout_kills_wedged_process() {
        let mut cmd = sleep_cmd(60);
        let timeout = Duration::from_millis(300);
        let err = run_with_timeout(&mut cmd, timeout, "test").expect_err("should time out");
        assert!(
            matches!(err, Error::Decode(_)),
            "expected Decode error, got {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("timed out"), "message: {msg}");
        assert!(
            msg.contains(TIMEOUT_TOKEN),
            "timeout message must contain TIMEOUT_TOKEN ({TIMEOUT_TOKEN:?}): {msg}",
        );
    }

    #[test]
    fn timeout_error_message_contains_timeout_token() {
        let mut cmd = sleep_cmd(60);
        let timeout = Duration::from_millis(200);
        let err = run_with_timeout(&mut cmd, timeout, "test").expect_err("should time out");
        let Error::Decode(msg) = &err else {
            panic!("expected Error::Decode, got {err:?}");
        };
        assert!(
            msg.contains(TIMEOUT_TOKEN),
            "Error::Decode message must contain TIMEOUT_TOKEN ({TIMEOUT_TOKEN:?}); got: {msg}",
        );
    }

    fn echo_cmd() -> Command {
        if cfg!(windows) {
            let mut c = Command::new("cmd.exe");
            c.args(["/D", "/C", "echo hello"]);
            c
        } else {
            let mut c = Command::new("echo");
            c.arg("hello");
            c
        }
    }

    #[test]
    fn cancel_kills_in_flight_child() {
        let mut cmd = sleep_cmd(60);
        let timeout = Duration::from_secs(30);
        let cancel = AtomicBool::new(true);
        let start = Instant::now();
        let err = run_with_timeout_cancellable(
            &mut cmd,
            timeout,
            Cancel {
                pause: Some(&cancel),
                removal: None,
                read_throttle: None,
            },
            "test",
        )
        .expect_err("a set cancel flag must abort the decode");
        assert!(
            matches!(err, Error::Cancelled),
            "expected Error::Cancelled, got {err:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "cancel did not abort promptly: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn cancel_does_not_wait_for_a_grandchild_holding_the_pipes() {
        // Killing the wrapper leaves the sleeping grandchild with inherited stdout/stderr.
        let mut cmd = if cfg!(windows) {
            let mut cmd = Command::new("cmd");
            cmd.args([
                "/c",
                "powershell -NoProfile -NonInteractive -Command Start-Sleep -Seconds 30",
            ]);
            cmd
        } else {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "sleep 30; true"]);
            cmd
        };
        let cancel = AtomicBool::new(false);
        let start = Instant::now();
        let flag = &cancel;
        let err = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(500));
                flag.store(true, Ordering::Relaxed);
            });
            run_with_timeout_cancellable(
                &mut cmd,
                Duration::from_secs(60),
                Cancel {
                    pause: Some(flag),
                    removal: None,
                    read_throttle: None,
                },
                "test",
            )
        })
        .expect_err("cancel must abort");
        assert!(matches!(err, Error::Cancelled), "got {err:?}");
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "cancel waited for the grandchild: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn cancel_set_mid_decode_aborts_promptly() {
        let mut cmd = sleep_cmd(60);
        let timeout = Duration::from_secs(30);
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let flipper = std::sync::Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            flipper.store(true, Ordering::Relaxed);
        });
        let start = Instant::now();
        let err = run_with_timeout_cancellable(
            &mut cmd,
            timeout,
            Cancel {
                pause: None,
                removal: Some(&*cancel),
                read_throttle: None,
            },
            "test",
        )
        .expect_err("a mid-flight cancel must abort the decode");
        assert!(
            matches!(err, Error::Cancelled),
            "expected Error::Cancelled, got {err:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "mid-flight cancel did not abort promptly: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn cancel_fn_mid_flight_aborts_promptly() {
        let mut cmd = sleep_cmd(60);
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let flipper = std::sync::Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            flipper.store(true, Ordering::Release);
        });
        let start = Instant::now();
        let err = run_with_timeout_cancellable_fn(
            &mut cmd,
            Duration::from_secs(30),
            &|| cancel.load(Ordering::Acquire),
            "test",
        )
        .expect_err("mid-flight closure cancel must abort");
        assert!(matches!(err, Error::Cancelled), "got {err:?}");
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "mid-flight closure cancel took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn unset_cancel_flag_does_not_abort_normal_process() {
        let cancel = AtomicBool::new(false);
        let mut cmd = echo_cmd();
        let output = run_with_timeout_cancellable(
            &mut cmd,
            Duration::from_secs(10),
            Cancel {
                pause: Some(&cancel),
                removal: None,
                read_throttle: None,
            },
            "test",
        )
        .expect("an unset cancel flag must not abort a normal decode");
        assert!(output.status.success(), "exit: {}", output.status);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("hello"), "stdout: {stdout}");
    }

    #[test]
    fn fast_process_completes_within_timeout() {
        let mut cmd = echo_cmd();
        let timeout = Duration::from_secs(10);
        let output = run_with_timeout(&mut cmd, timeout, "test").expect("should succeed");
        assert!(output.status.success(), "exit: {}", output.status);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("hello"), "stdout: {stdout}");
    }

    use std::fmt::{self, Write as _};
    use std::sync::{Arc, Mutex as StdMutex};

    use tracing::field::{Field, Visit};
    use tracing::{Event, Subscriber};
    use tracing_subscriber::layer::{Context, Layer};
    use tracing_subscriber::prelude::*;

    #[derive(Default)]
    struct CaptureLayer {
        lines: Arc<StdMutex<Vec<String>>>,
    }

    #[derive(Default)]
    struct FieldVisitor {
        message: String,
        fields: String,
    }

    impl FieldVisitor {
        fn finish(mut self) -> String {
            if !self.fields.is_empty() {
                if self.message.is_empty() {
                    self.message = self.fields.trim_start().to_owned();
                } else {
                    self.message.push_str(&self.fields);
                }
            }
            self.message
        }
    }

    impl Visit for FieldVisitor {
        fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
            if field.name() == "message" {
                let _ = write!(self.message, "{value:?}");
            } else {
                let _ = write!(self.fields, " {}={value:?}", field.name());
            }
        }
    }

    impl<S: Subscriber> Layer<S> for CaptureLayer {
        fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
            let mut visitor = FieldVisitor::default();
            event.record(&mut visitor);
            self.lines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(visitor.finish());
        }
    }

    fn capture_events(f: impl FnOnce()) -> Vec<String> {
        let lines: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
        let layer = CaptureLayer {
            lines: Arc::clone(&lines),
        };
        let subscriber = tracing_subscriber::registry().with(layer);
        dupesift_core::tracing_init::with_test_subscriber(subscriber, f);
        Arc::try_unwrap(lines)
            .unwrap_or_else(|arc| StdMutex::new(arc.lock().unwrap().clone()))
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[test]
    fn nonexistent_program_spawn_failure_emits_event() {
        let events = capture_events(|| {
            let mut cmd = Command::new("this-binary-does-not-exist-204");
            let _ = run_with_timeout(&mut cmd, Duration::from_secs(5), "test");
        });
        assert!(
            events.iter().any(|l| l.contains("spawn failed")),
            "expected a spawn-failure diagnostic event, got: {events:?}"
        );
    }

    #[test]
    fn spawn_event_is_pii_free() {
        let events = capture_events(|| {
            let mut cmd = sleep_cmd(60);
            cmd.arg("C:\\Users\\somebody\\Videos\\my private clip.mp4");
            let _ = run_with_timeout(&mut cmd, Duration::from_millis(200), "test");
        });
        assert!(!events.is_empty(), "expected at least one captured event");
        for line in &events {
            assert!(
                !line.contains("\\Users\\"),
                "event leaked an absolute user-path segment: {line}"
            );
            assert!(
                !line.contains("my private clip"),
                "event leaked the media file name: {line}"
            );
            let has_drive_path = line.as_bytes().windows(3).any(|w| {
                w[0].is_ascii_alphabetic() && w[1] == b':' && (w[2] == b'\\' || w[2] == b'/')
            });
            assert!(!has_drive_path, "event leaked an absolute path: {line}");
        }
    }

    #[test]
    fn spawn_event_carries_caller_tag() {
        let events = capture_events(|| {
            let mut cmd = echo_cmd();
            let _ = run_with_timeout(&mut cmd, Duration::from_secs(10), "probe");
        });
        assert!(
            events
                .iter()
                .any(|l| l.contains("caller=\"probe\"") || l.contains("caller=probe")),
            "expected the caller tag 'probe' attached to the spawn event, got: {events:?}"
        );
    }
}
