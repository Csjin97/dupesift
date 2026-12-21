use super::{
    Arc, AtomicUsize, Blake3Hash, Condvar, DecodeConcurrency, FlightKey, HashMap, HashSet, Mutex,
    NormalizedPath, OnceLock, Ordering, PoisonError,
};

/// 같은 크기 보유자들(`held`) 사이에서 새 파일이 기다려야 하는지.
/// 빠른 해시가 없는 파일은 뒤 파일이 DB에서 보고 빠른 해시를 채워야 하므로 같은 크기 전체와 충돌한다.
/// 빠른 해시가 다르면 내용이 달라 서로의 해시가 필요 없으므로 동시에 분석한다.
pub(crate) fn flight_conflicts(held: &[Option<Blake3Hash>], quick: Option<Blake3Hash>) -> bool {
    match quick {
        None => !held.is_empty(),
        Some(_) => held.iter().any(|h| h.is_none() || *h == quick),
    }
}

pub(crate) struct BaseGateOwnedGuard {
    gate: Arc<BaseDecodeGate>,
}

impl Drop for BaseGateOwnedGuard {
    fn drop(&mut self) {
        self.gate.release();
    }
}

/// 분석·저장 중인 키 목록. `SingleFlight`와 pipeline의 디코드 예약이 같은 충돌 규칙을 쓴다.
#[derive(Debug, Default)]
pub(crate) struct FlightSet(HashMap<i64, Vec<Option<Blake3Hash>>>);

impl FlightSet {
    pub(crate) fn conflicts(&self, (size, quick): FlightKey) -> bool {
        flight_conflicts(self.0.get(&size).map_or(&[][..], Vec::as_slice), quick)
    }

    pub(crate) fn insert(&mut self, (size, quick): FlightKey) {
        self.0.entry(size).or_default().push(quick);
    }

    pub(crate) fn remove(&mut self, (size, quick): FlightKey) {
        if let Some(held) = self.0.get_mut(&size) {
            if let Some(index) = held.iter().position(|h| *h == quick) {
                held.swap_remove(index);
            }
            if held.is_empty() {
                self.0.remove(&size);
            }
        }
    }

    pub(crate) fn has_size(&self, size: i64) -> bool {
        self.0.contains_key(&size)
    }

    pub(crate) fn len(&self) -> usize {
        self.0.values().map(Vec::len).sum()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, (size, quick): FlightKey) -> bool {
        self.0.get(&size).is_some_and(|held| held.contains(&quick))
    }
}

#[derive(Debug, Default)]
pub struct SingleFlight {
    /// 분석·저장 중인 파일의 (크기, 빠른 해시). 같을 수 있는 파일만 직렬화해서, 나중 파일이
    /// 먼저 저장된 같은 크기 peer를 보고 해시를 비교할 수 있게 한다(`flight_conflicts`).
    pub(super) in_flight: Mutex<FlightSet>,
    /// 이번 실행에서 준비를 시작한 파일 크기. 같은 크기가 연달아 준비되면(첫 인덱싱처럼 아직
    /// DB에도 분석 중에도 없을 때) 뒤 파일은 빠른 해시를 미리 읽어 서로 다른 내용끼리 동시에 분석한다.
    // ponytail: 실행 동안 크기 수만큼 커진다(파일당 8바이트 수준). 메모리가 문제되면 유휴 시 비운다.
    pub(super) sizes_seen: Mutex<HashSet<i64>>,
    /// 인덱싱 결과 반영끼리 직렬화하며 매칭·디코딩 중에는 보유하지 않는다.
    pub(crate) commit: Mutex<()>,
    pub(super) released: Condvar,
    pub(super) shutdown: Mutex<Option<Arc<std::sync::atomic::AtomicBool>>>,
}

pub(super) const SINGLE_FLIGHT_SHUTDOWN_POLL: std::time::Duration =
    std::time::Duration::from_millis(50);

impl SingleFlight {
    pub fn link_shutdown(&self, flag: Arc<std::sync::atomic::AtomicBool>) {
        *self.shutdown.lock().unwrap_or_else(PoisonError::into_inner) = Some(flag);
    }

    pub(super) fn shutdown_requested(&self) -> bool {
        self.shutdown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// 이 크기의 준비가 처음이면 `true`. 두 번째부터는 빠른 해시를 미리 읽어야 한다.
    pub(crate) fn note_size(&self, size_bytes: i64) -> bool {
        self.sizes_seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(size_bytes)
    }

    /// 대기열이 다 빠지면 크기 기록을 비운다. 이미 저장된 파일은 DB의 같은 크기 조회가 찾으므로,
    /// 남겨 두면 재스캔·초기화 뒤 크기가 유일한 파일도 빠른 해시를 읽게 된다. 비워도 정확성은 같다.
    pub(crate) fn forget_sizes(&self) {
        self.sizes_seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// 같은 크기 파일이 분석·저장 중인지. 준비 단계가 빠른 해시를 미리 읽을지 정하는 데만 쓴다.
    pub(crate) fn is_in_flight(&self, size_bytes: i64) -> bool {
        self.in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .has_size(size_bytes)
    }

    pub(super) fn begin(
        self: &Arc<Self>,
        key: FlightKey,
        should_cancel: impl Fn() -> bool,
    ) -> Option<InFlightGuard> {
        let mut set = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            if self.shutdown_requested() || should_cancel() {
                // 취소된 대기자는 기존 소유자의 점유 표시를 해제할 guard를 만들지 않는다.
                return None;
            }
            if !set.conflicts(key) {
                break;
            }
            let (next, _timeout) = self
                .released
                .wait_timeout(set, SINGLE_FLIGHT_SHUTDOWN_POLL)
                .unwrap_or_else(PoisonError::into_inner);
            set = next;
        }
        set.insert(key);
        Some(InFlightGuard {
            flight: Arc::clone(self),
            key,
        })
    }
}

pub(super) struct InFlightGuard {
    pub(super) flight: Arc<SingleFlight>,
    pub(super) key: FlightKey,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut set = self
            .flight
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        set.remove(self.key);
        self.flight.released.notify_all();
    }
}

#[derive(Debug)]
pub struct PartialDecodeGate {
    pub(super) in_use: AtomicUsize,
    pub(super) capacity: AtomicUsize,
}

impl PartialDecodeGate {
    #[must_use]
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            in_use: AtomicUsize::new(0),
            capacity: AtomicUsize::new(capacity.max(1)),
        }
    }

    pub(crate) fn set_capacity(&self, capacity: usize) {
        self.capacity.store(capacity.max(1), Ordering::Relaxed);
    }

    pub(crate) fn snapshot(&self) -> (usize, usize) {
        (
            self.in_use.load(Ordering::Relaxed),
            self.capacity.load(Ordering::Relaxed),
        )
    }

    pub(crate) fn has_capacity(&self) -> bool {
        self.in_use.load(Ordering::Relaxed) < self.capacity.load(Ordering::Relaxed)
    }

    pub(crate) fn try_acquire(&self) -> Option<PartialGateGuard<'_>> {
        let mut current = self.in_use.load(Ordering::Relaxed);
        loop {
            if current >= self.capacity.load(Ordering::Relaxed) {
                return None;
            }
            match self.in_use.compare_exchange_weak(
                current,
                current + 1,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(PartialGateGuard { gate: self }),
                Err(observed) => current = observed,
            }
        }
    }
}

pub(crate) struct PartialGateGuard<'a> {
    pub(super) gate: &'a PartialDecodeGate,
}

impl Drop for PartialGateGuard<'_> {
    fn drop(&mut self) {
        self.gate.in_use.fetch_sub(1, Ordering::Release);
    }
}

/// Maximum interval between cancellation checks while parked on a `BaseDecodeGate` condvar.
/// Permit releases wake waiters immediately via `notify_one`; this timeout only bounds how long
/// an external cancel flag without a notify hook can remain unobserved.
const BASE_GATE_CANCEL_POLL: std::time::Duration = std::time::Duration::from_millis(25);

#[derive(Debug)]
pub struct BaseDecodeGate {
    pub(super) in_use: AtomicUsize,
    pub(super) capacity: AtomicUsize,
    waiters: AtomicUsize,
    wait_lock: Mutex<()>,
    ready: Condvar,
}

struct GateWaiterGuard<'a>(&'a AtomicUsize);

impl Drop for GateWaiterGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl BaseDecodeGate {
    #[must_use]
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            in_use: AtomicUsize::new(0),
            capacity: AtomicUsize::new(capacity.max(1)),
            waiters: AtomicUsize::new(0),
            wait_lock: Mutex::new(()),
            ready: Condvar::new(),
        }
    }

    pub(crate) fn set_capacity(&self, capacity: usize) {
        let next = capacity.max(1);
        let _guard = self
            .wait_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let prev = self.capacity.swap(next, Ordering::Release);
        if next > prev {
            self.ready.notify_all();
        }
    }

    pub(crate) fn snapshot(&self) -> (usize, usize) {
        (
            self.in_use.load(Ordering::Relaxed),
            self.capacity.load(Ordering::Relaxed),
        )
    }

    #[cfg(test)]
    pub(crate) fn waiters(&self) -> usize {
        self.waiters.load(Ordering::Relaxed)
    }

    pub(super) fn has_capacity(&self) -> bool {
        let (in_use, capacity) = self.snapshot();
        in_use < capacity
    }

    fn release(&self) {
        let _guard = self
            .wait_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.in_use.fetch_sub(1, Ordering::Release);
        self.ready.notify_one();
    }

    pub(super) fn acquire_cancellable(
        &self,
        should_cancel: impl Fn() -> bool,
    ) -> Option<BaseGateGuard<'_>> {
        if should_cancel() {
            return None;
        }
        if let Some(guard) = self.try_acquire() {
            return Some(guard);
        }
        self.waiters.fetch_add(1, Ordering::Relaxed);
        let _waiter_guard = GateWaiterGuard(&self.waiters);
        loop {
            let guard = self
                .wait_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(permit) = self.try_acquire() {
                return Some(permit);
            }
            let (guard, _) = self
                .ready
                .wait_timeout(guard, BASE_GATE_CANCEL_POLL)
                .unwrap_or_else(PoisonError::into_inner);
            drop(guard);
            if should_cancel() {
                // If another thread released a permit and woke us, relay the wakeup so a
                // non-cancelled peer does not wait for the next timeout.
                if self.has_capacity() {
                    let _guard = self
                        .wait_lock
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    self.ready.notify_one();
                }
                return None;
            }
            if let Some(permit) = self.try_acquire() {
                return Some(permit);
            }
        }
    }

    pub(crate) fn try_acquire(&self) -> Option<BaseGateGuard<'_>> {
        self.try_increment().then(|| BaseGateGuard { gate: self })
    }

    pub(crate) fn try_acquire_owned(self: &Arc<Self>) -> Option<BaseGateOwnedGuard> {
        self.try_increment().then(|| BaseGateOwnedGuard {
            gate: Arc::clone(self),
        })
    }

    fn try_increment(&self) -> bool {
        let mut current = self.in_use.load(Ordering::Relaxed);
        loop {
            if current >= self.capacity.load(Ordering::Relaxed) {
                return false;
            }
            match self.in_use.compare_exchange_weak(
                current,
                current + 1,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(observed) => current = observed,
            }
        }
    }
}

pub(crate) struct BaseGateGuard<'a> {
    pub(super) gate: &'a BaseDecodeGate,
}

#[derive(Debug, Default)]
pub(super) struct VolumeWindow {
    pub(super) started_at: Option<std::time::Instant>,
    pub(super) bytes: u64,
    pub(super) files: u64,
    pub(super) denials: u64,
    pub(super) scheduled_backoff_ms: u64,
    pub(super) read_errors: u64,
    pub(super) decode_attempts: u64,
    pub(super) decode_errors: u64,
    pub(super) read_latencies_ms: Vec<u64>,
    /// 읽기 한 번에 1 MiB 읽는 데 걸린 시간(ms). 파일 크기와 무관하게 디스크가 붐비는지 본다.
    pub(super) read_ms_per_mib: Vec<u64>,
    pub(super) decode_latencies_ms: Vec<u64>,
    pub(super) previous_read_ms_per_mib_p95: Option<u64>,
}

#[derive(Debug)]
pub(super) struct VolumeGate {
    pub(super) gate: Arc<BaseDecodeGate>,
    pub(super) hash_gate: Arc<BaseDecodeGate>,
    pub(super) class: crate::storage::StorageClass,
    pub(super) window: VolumeWindow,
}

/// 물리 디스크 또는 UNC 공유별 순차 읽기 제한과 저빈도 적응 제어를 공유한다.
#[derive(Debug)]
pub struct VolumeReadGates {
    /// Concurrent decodes on a single detected HDD (0 = one decode that keeps the device permit).
    pub(super) hdd_decode_slots: AtomicUsize,
    pub(super) gates: Mutex<HashMap<crate::storage::StorageKey, VolumeGate>>,
    pub(super) roots: Mutex<Vec<StorageRoot>>,
    /// Union filesystem file path -> resolved backing-disk `StorageKey` cache.
    /// Avoids repeating FUSE `getxattr` syscalls across `can_start_task` lookahead and prepare.
    pub(super) union_disk_cache: Mutex<HashMap<String, crate::storage::StorageKey>>,
    /// Paths outside union roots: [`crate::storage::storage_key_scope`] -> `StorageKey`. On Windows the
    /// key depends only on the drive prefix, so the `CreateFileW` + IOCTL query runs once per drive
    /// instead of on every `gate_for` (lookahead, prepare, hash). Cleared with the scan roots.
    pub(super) scope_key_cache: Mutex<HashMap<String, crate::storage::StorageKey>>,
    pub(super) ceiling: AtomicUsize,
}

const UNION_PROBE_UNSUPPORTED_LIMIT: u32 = 8;
const MAX_UNION_KEY_CACHE: usize = 4096;

#[derive(Debug, Default)]
pub(super) struct UnionProbeState {
    inner: Mutex<UnionProbeInner>,
}

#[derive(Debug)]
enum UnionProbeMode {
    Probing { consecutive_unsupported: u32 },
    Verified,
    Disabled,
}

impl Default for UnionProbeMode {
    fn default() -> Self {
        Self::Probing {
            consecutive_unsupported: 0,
        }
    }
}

#[derive(Debug, Default)]
struct UnionProbeInner {
    mode: UnionProbeMode,
    logged_unsupported: bool,
    logged_missing: bool,
}

impl UnionProbeState {
    fn is_disabled(&self) -> bool {
        matches!(
            self.inner
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .mode,
            UnionProbeMode::Disabled
        )
    }

    fn record_success(&self) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .mode = UnionProbeMode::Verified;
    }

    fn record_unsupported(
        &self,
        fallback_key: &crate::storage::StorageKey,
        union_fs: crate::storage::UnionFs,
        reason: &str,
    ) {
        let (log_first, latched_now) = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let log_first = !inner.logged_unsupported;
            inner.logged_unsupported = true;
            let latched_now = match &mut inner.mode {
                UnionProbeMode::Probing {
                    consecutive_unsupported,
                } => {
                    *consecutive_unsupported = consecutive_unsupported.saturating_add(1);
                    if *consecutive_unsupported >= UNION_PROBE_UNSUPPORTED_LIMIT {
                        inner.mode = UnionProbeMode::Disabled;
                        true
                    } else {
                        false
                    }
                }
                UnionProbeMode::Verified | UnionProbeMode::Disabled => false,
            };
            (log_first, latched_now)
        };
        if log_first {
            tracing::warn!(
                union_fs = ?union_fs,
                fallback_storage = fallback_key.as_str(),
                error = reason,
                "union backing-disk xattr unavailable; using per-root gate",
            );
        }
        if latched_now {
            tracing::debug!(
                union_fs = ?union_fs,
                fallback_storage = fallback_key.as_str(),
                attempts = UNION_PROBE_UNSUPPORTED_LIMIT,
                "disabled union backing-disk probes for root; using per-root gate",
            );
        }
    }

    fn record_missing(
        &self,
        fallback_key: &crate::storage::StorageKey,
        union_fs: crate::storage::UnionFs,
    ) {
        let log_first = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let first = !inner.logged_missing;
            inner.logged_missing = true;
            first
        };
        if log_first {
            tracing::debug!(
                union_fs = ?union_fs,
                fallback_storage = fallback_key.as_str(),
                "union file lacks backing-disk xattr; using per-root gate",
            );
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct StorageRoot {
    pub(super) path: NormalizedPath,
    pub(super) key: crate::storage::StorageKey,
    pub(super) class: crate::storage::StorageClass,
    pub(super) union_fs: Option<crate::storage::UnionFs>,
    pub(super) probe: Arc<UnionProbeState>,
}

impl StorageRoot {
    #[cfg(test)]
    pub(super) fn plain(
        path: NormalizedPath,
        key: crate::storage::StorageKey,
        class: crate::storage::StorageClass,
    ) -> Self {
        Self {
            path,
            key,
            class,
            union_fs: None,
            probe: Arc::default(),
        }
    }
}

impl VolumeReadGates {
    pub(crate) fn new(ceiling: usize) -> Self {
        Self {
            hdd_decode_slots: AtomicUsize::new(0),
            gates: Mutex::new(HashMap::new()),
            roots: Mutex::new(Vec::new()),
            union_disk_cache: Mutex::new(HashMap::new()),
            scope_key_cache: Mutex::new(HashMap::new()),
            ceiling: AtomicUsize::new(ceiling.max(1)),
        }
    }

    pub(super) fn set_scan_roots(&self, roots: &[String]) {
        let profiles = roots
            .iter()
            .map(|root| {
                let path = NormalizedPath::from_storage(root.clone());
                let profile = crate::storage::scan_root_profile(&path.to_native_path());
                StorageRoot {
                    path,
                    key: profile.key,
                    class: profile.class,
                    union_fs: profile.union_fs,
                    probe: Arc::default(),
                }
            })
            // 실제 블록 장치는 파일 경로의 st_dev를 유지한다. 루트 안의 별도 마운트를 합치지 않는다.
            .filter(|root| root.union_fs.is_some())
            .collect();
        *self.roots.lock().unwrap_or_else(PoisonError::into_inner) = profiles;
        self.union_disk_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.scope_key_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    pub(super) fn set_ceiling(&self, ceiling: usize) {
        let ceiling = ceiling.max(1);
        let previous_ceiling = self.ceiling.swap(ceiling, Ordering::Relaxed);
        let mut gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        for state in gates.values_mut() {
            let cap = maximum_volume_cap(state.class, ceiling);
            let (_, current) = state.gate.snapshot();
            let next = if ceiling > previous_ceiling {
                initial_volume_cap(state.class, ceiling)
            } else {
                current.min(cap)
            };
            state.gate.set_capacity(next);
        }
    }

    pub(super) fn gate_for(
        &self,
        path: &std::path::Path,
    ) -> (crate::storage::StorageKey, Arc<BaseDecodeGate>) {
        self.gate_for_with_resolver(path, crate::storage::union_member_key)
    }

    fn non_union_storage_key(&self, path: &std::path::Path) -> crate::storage::StorageKey {
        let Some(scope) = crate::storage::storage_key_scope(path) else {
            return crate::storage::storage_key(path);
        };
        if let Some(key) = self
            .scope_key_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&scope)
        {
            return key.clone();
        }
        let key = crate::storage::storage_key(path);
        self.scope_key_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(scope, key.clone());
        key
    }

    pub(super) fn gate_for_with_resolver(
        &self,
        path: &std::path::Path,
        resolve_member: impl FnOnce(
            &std::path::Path,
            crate::storage::UnionFs,
        ) -> crate::storage::UnionMemberLookup,
    ) -> (crate::storage::StorageKey, Arc<BaseDecodeGate>) {
        let normalized = NormalizedPath::new(path);
        let compare_key = normalized.compare_key();
        let root = self
            .roots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|root| crate::bridge::path_under_root(&compare_key, &root.path.compare_key()))
            .max_by_key(|root| root.path.as_str().len())
            .cloned();
        let (key, class_override) = match root {
            Some(root) => {
                let key = if let Some(union_fs) = root.union_fs {
                    self.resolve_union_member_key(
                        path,
                        &compare_key,
                        &root,
                        union_fs,
                        resolve_member,
                    )
                } else {
                    root.key
                };
                (key, Some(root.class))
            }
            None => (self.non_union_storage_key(path), None),
        };
        let ceiling = self.ceiling.load(Ordering::Relaxed).max(1);
        let mut gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        let state = gates.entry(key.clone()).or_insert_with(|| {
            let class = class_override.unwrap_or_else(|| crate::storage::classify_path(path));
            let is_union_member =
                key.as_str().starts_with("shfs:") || key.as_str().starts_with("mergerfs:");
            tracing::info!(
                storage_class = ?class,
                union_scan_root = key.as_str().starts_with("scanroot:"),
                union_member = is_union_member,
                capacity = initial_volume_cap(class, ceiling),
                "storage read gate initialized",
            );
            VolumeGate {
                gate: Arc::new(BaseDecodeGate::new(initial_volume_cap(class, ceiling))),
                hash_gate: Arc::new(BaseDecodeGate::new(
                    if class == crate::storage::StorageClass::Hdd
                        && crate::storage::hdd_mode() == crate::storage::HddMode::Auto
                    {
                        1
                    } else {
                        usize::MAX
                    },
                )),
                class,
                window: VolumeWindow::default(),
            }
        });
        (key, Arc::clone(&state.gate))
    }

    fn resolve_union_member_key(
        &self,
        path: &std::path::Path,
        compare_key: &str,
        root: &StorageRoot,
        union_fs: crate::storage::UnionFs,
        resolve_member: impl FnOnce(
            &std::path::Path,
            crate::storage::UnionFs,
        ) -> crate::storage::UnionMemberLookup,
    ) -> crate::storage::StorageKey {
        if let Some(cached) = self
            .union_disk_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(compare_key)
            .cloned()
        {
            return cached;
        }
        if root.probe.is_disabled() {
            return root.key.clone();
        }
        match resolve_member(path, union_fs) {
            crate::storage::UnionMemberLookup::Resolved(member_key) => {
                root.probe.record_success();
                let mut cache = self
                    .union_disk_cache
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if cache.len() >= MAX_UNION_KEY_CACHE {
                    cache.clear();
                }
                cache.insert(compare_key.to_owned(), member_key.clone());
                member_key
            }
            crate::storage::UnionMemberLookup::Unsupported(reason) => {
                root.probe.record_unsupported(&root.key, union_fs, &reason);
                root.key.clone()
            }
            crate::storage::UnionMemberLookup::Missing => {
                root.probe.record_missing(&root.key, union_fs);
                root.key.clone()
            }
            crate::storage::UnionMemberLookup::Transient(reason) => {
                tracing::debug!(
                    union_fs = ?union_fs,
                    fallback_storage = root.key.as_str(),
                    error = %reason,
                    "transient union xattr probe error; using per-root gate",
                );
                root.key.clone()
            }
            crate::storage::UnionMemberLookup::NoProbe => root.key.clone(),
        }
    }

    pub(super) fn hash_gate_for(&self, key: &crate::storage::StorageKey) -> Arc<BaseDecodeGate> {
        Arc::clone(&self.gates.lock().unwrap_or_else(PoisonError::into_inner)[key].hash_gate)
    }

    pub(super) fn class_for(
        &self,
        key: &crate::storage::StorageKey,
    ) -> crate::storage::StorageClass {
        self.gates.lock().unwrap_or_else(PoisonError::into_inner)[key].class
    }

    pub(super) fn volume_busy(&self, key: &crate::storage::StorageKey) -> dupesift_core::Error {
        self.record_denial(
            key,
            u64::try_from(SEQ_READ_GATE_BACKOFF_SECS).unwrap_or(1) * 1_000,
        );
        dupesift_core::Error::Busy(dupesift_core::BusyKind::SequentialReadGate)
    }

    pub(super) fn record_denial(
        &self,
        key: &crate::storage::StorageKey,
        scheduled_backoff_ms: u64,
    ) {
        if let Some(state) = self
            .gates
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(key)
        {
            state.window.denials = state.window.denials.saturating_add(1);
            state.window.scheduled_backoff_ms = state
                .window
                .scheduled_backoff_ms
                .saturating_add(scheduled_backoff_ms);
        }
    }

    pub(super) fn record_read(
        &self,
        key: &crate::storage::StorageKey,
        bytes: u64,
        elapsed_ms: u64,
    ) {
        let now = std::time::Instant::now();
        let mut gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(state) = gates.get_mut(key) else {
            return;
        };
        state.window.started_at.get_or_insert(now);
        state.window.bytes = state.window.bytes.saturating_add(bytes);
        state.window.files = state.window.files.saturating_add(1);
        if state.window.read_latencies_ms.len() < 512 {
            state.window.read_latencies_ms.push(elapsed_ms);
            if bytes > 0 {
                let per_mib = u128::from(elapsed_ms) * 1_048_576 / u128::from(bytes);
                state
                    .window
                    .read_ms_per_mib
                    .push(u64::try_from(per_mib).unwrap_or(u64::MAX));
            }
        }
        finish_volume_window_if_ready(key, state, self.ceiling.load(Ordering::Relaxed).max(1), now);
    }

    pub(super) fn record_read_error(&self, key: &crate::storage::StorageKey, elapsed_ms: u64) {
        let now = std::time::Instant::now();
        let mut gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(state) = gates.get_mut(key) else {
            return;
        };
        state.window.started_at.get_or_insert(now);
        state.window.files = state.window.files.saturating_add(1);
        state.window.read_errors = state.window.read_errors.saturating_add(1);
        if state.window.read_latencies_ms.len() < 512 {
            state.window.read_latencies_ms.push(elapsed_ms);
        }
        finish_volume_window_if_ready(key, state, self.ceiling.load(Ordering::Relaxed).max(1), now);
    }
    pub(super) fn record_decode(
        &self,
        key: &crate::storage::StorageKey,
        elapsed_ms: u64,
        failed: bool,
    ) {
        let now = std::time::Instant::now();
        let mut gates = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(state) = gates.get_mut(key) else {
            return;
        };
        state.window.started_at.get_or_insert(now);
        state.window.decode_attempts = state.window.decode_attempts.saturating_add(1);
        state.window.decode_errors = state.window.decode_errors.saturating_add(u64::from(failed));
        if state.window.decode_latencies_ms.len() < 512 {
            state.window.decode_latencies_ms.push(elapsed_ms);
        }
        finish_volume_window_if_ready(key, state, self.ceiling.load(Ordering::Relaxed).max(1), now);
    }
}

pub(super) fn finish_volume_window_if_ready(
    key: &crate::storage::StorageKey,
    state: &mut VolumeGate,
    ceiling: usize,
    now: std::time::Instant,
) {
    const WINDOW: std::time::Duration = std::time::Duration::from_secs(30);
    let Some(started) = state.window.started_at else {
        return;
    };
    if now.duration_since(started) < WINDOW || state.window.files < 4 {
        return;
    }
    let elapsed_ms_window = now.duration_since(started).as_millis().max(1);
    let bps =
        u64::try_from(u128::from(state.window.bytes).saturating_mul(1_000) / elapsed_ms_window)
            .unwrap_or(u64::MAX);
    let read_p95_ms = percentile_u64(&state.window.read_latencies_ms, 95);
    let read_ms_per_mib_p95 = percentile_u64(&state.window.read_ms_per_mib, 95);
    let decode_p95_ms = percentile_u64(&state.window.decode_latencies_ms, 95);
    let error_permille = state
        .window
        .decode_errors
        .saturating_mul(1_000)
        .checked_div(state.window.decode_attempts)
        .unwrap_or(0);
    let (_, current) = state.gate.snapshot();
    let maximum = maximum_volume_cap(state.class, ceiling);
    let next = if crate::storage::hdd_mode() == crate::storage::HddMode::Off {
        maximum
    } else {
        adaptive_volume_capacity(
            state.class,
            current,
            maximum,
            state.window.previous_read_ms_per_mib_p95,
            read_ms_per_mib_p95,
            state.window.denials,
            state.window.read_errors,
        )
    };
    state.gate.set_capacity(next);
    tracing::info!(
        stage = "volume_io",
        storage = key.as_str(),
        class = ?state.class,
        bytes_per_sec = bps,
        files = state.window.files,
        gate_denials = state.window.denials,
        scheduled_backoff_ms = state.window.scheduled_backoff_ms,
        read_errors = state.window.read_errors,
        read_p95_ms,
        read_ms_per_mib_p95,
        decode_p95_ms,
        decode_attempts = state.window.decode_attempts,
        decode_errors = state.window.decode_errors,
        decode_error_permille = error_permille,
        previous_capacity = current,
        capacity = next,
        "per-device I/O window complete",
    );
    state.window = VolumeWindow {
        started_at: Some(now),
        previous_read_ms_per_mib_p95: long_read_latency(
            state.window.previous_read_ms_per_mib_p95,
            read_ms_per_mib_p95,
        ),
        ..VolumeWindow::default()
    };
}

pub(super) fn percentile_u64(values: &[u64], percentile: usize) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    Some(sorted[(sorted.len() - 1) * percentile.min(100) / 100])
}

pub(super) fn maximum_volume_cap(class: crate::storage::StorageClass, ceiling: usize) -> usize {
    if class == crate::storage::StorageClass::Hdd
        && crate::storage::hdd_mode() == crate::storage::HddMode::Auto
    {
        ceiling.min(crate::storage::hdd_io_budget_value()).max(1)
    } else {
        ceiling.max(1)
    }
}

pub(super) fn long_read_latency(previous: Option<u64>, current: Option<u64>) -> Option<u64> {
    match (previous, current) {
        (Some(old), Some(new)) => {
            Some(u64::try_from((u128::from(old) * 15 + u128::from(new)) / 16).unwrap_or(u64::MAX))
        }
        (old, new) => new.or(old),
    }
}

pub(super) fn initial_volume_cap(class: crate::storage::StorageClass, ceiling: usize) -> usize {
    initial_volume_cap_for(
        class,
        ceiling,
        crate::storage::hdd_io_budget_value(),
        crate::storage::hdd_mode(),
    )
}

pub(super) fn initial_volume_cap_for(
    class: crate::storage::StorageClass,
    ceiling: usize,
    budget: usize,
    mode: crate::storage::HddMode,
) -> usize {
    if mode == crate::storage::HddMode::Off {
        return ceiling.max(1);
    }
    match class {
        crate::storage::StorageClass::Hdd | crate::storage::StorageClass::Unknown => {
            ceiling.min(budget)
        }
        crate::storage::StorageClass::Ssd => ceiling,
    }
    .max(1)
}

// 적응 판단에 쓰는 독립 신호를 호출부와 테스트에 명시적으로 유지한다.
#[allow(clippy::too_many_arguments)]
/// 저장소별 동시 읽기 수를 30초 창마다 조절한다.
///
/// 디스크가 붐비는지는 1 MiB 읽기 시간으로만 본다. 처리량은 파일 크기에 따라 출렁이고, 디코드 시간은
/// CPU 작업이라 읽기 동시성과 관계가 없다(둘로 판단하면 Unraid에서 1까지 줄어 사실상 멈췄다, 2026-10-15).
/// HDD만 지연 시 하한 1까지 줄인다. SSD와 Unknown(NAS/FUSE)은 하한 2를 유지한다: 읽기 하나가
/// 멈추면 나머지가 모두 기다리는 Unraid 정지를 다시 만들지 않기 위해서다.
/// Gradient2의 장기 지연 비교 원리를 사용하며 단기 지연은 현재 창의 P95다.
/// 장기 EWMA는 16개 창에 걸쳐 갱신하므로 창마다 조금씩 나빠지는 읽기도 감지한다.
pub(super) fn adaptive_volume_capacity(
    class: crate::storage::StorageClass,
    current: usize,
    maximum: usize,
    previous_read_ms_per_mib: Option<u64>,
    read_ms_per_mib: Option<u64>,
    denials: u64,
    read_errors: u64,
) -> usize {
    let floor = match class {
        crate::storage::StorageClass::Hdd => 1,
        crate::storage::StorageClass::Ssd | crate::storage::StorageClass::Unknown => 2,
    }
    .min(maximum)
    .max(1);
    let read_regressed = previous_read_ms_per_mib
        .zip(read_ms_per_mib)
        .is_some_and(|(old, new)| new.saturating_mul(100) > old.saturating_mul(125));
    if read_regressed || read_errors > 0 {
        if read_errors > 0 {
            current.saturating_sub(1).max(floor)
        } else {
            let old = previous_read_ms_per_mib.unwrap_or(0);
            let new = read_ms_per_mib.unwrap_or(1).max(1);
            let reduced = u128::from(old) * 125 * current as u128 / (u128::from(new) * 100);
            usize::try_from(reduced)
                .unwrap_or(current)
                .max(current / 2)
                .max(floor)
        }
    } else if denials > 0 {
        current.saturating_add(1).min(maximum).max(floor)
    } else {
        current.clamp(floor, maximum.max(floor))
    }
}

#[cfg(test)]
mod volume_read_adaptation_tests;
impl Drop for BaseGateGuard<'_> {
    fn drop(&mut self) {
        self.gate.release();
    }
}

#[derive(Clone, Default)]
pub struct DecodeGateObserver {
    pub(super) inner: Arc<OnceLock<GateHandles>>,
}

pub(super) struct GateHandles {
    pub(super) decode_conc: Arc<DecodeConcurrency>,
    pub(super) base_gate: Arc<BaseDecodeGate>,
    pub(super) partial_gate: Arc<PartialDecodeGate>,
    pub(super) seq_read_gate: Arc<BaseDecodeGate>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DecodeGateSnapshot {
    pub decode_conc_in_use: usize,
    pub decode_conc_cap: usize,
    pub decode_conc_waiters: usize,
    pub base_gate_in_use: usize,
    pub base_gate_cap: usize,
    pub partial_gate_in_use: usize,
    pub partial_gate_cap: usize,
    pub seq_read_in_use: usize,
    pub seq_read_cap: usize,
    pub active_decode_workers: usize,
}

impl DecodeGateObserver {
    pub(super) fn publish(
        &self,
        decode_conc: Arc<DecodeConcurrency>,
        base_gate: Arc<BaseDecodeGate>,
        partial_gate: Arc<PartialDecodeGate>,
        seq_read_gate: Arc<BaseDecodeGate>,
    ) {
        let _ = self.inner.set(GateHandles {
            decode_conc,
            base_gate,
            partial_gate,
            seq_read_gate,
        });
    }

    #[must_use]
    pub fn snapshot(&self) -> Option<DecodeGateSnapshot> {
        let h = self.inner.get()?;
        let (decode_conc_in_use, decode_conc_cap) = h.decode_conc.snapshot();
        let decode_conc_waiters = h.decode_conc.waiters();
        let (base_gate_in_use, base_gate_cap) = h.base_gate.snapshot();
        let (partial_gate_in_use, partial_gate_cap) = h.partial_gate.snapshot();
        let (seq_read_in_use, seq_read_cap) = h.seq_read_gate.snapshot();
        Some(DecodeGateSnapshot {
            decode_conc_in_use,
            decode_conc_cap,
            decode_conc_waiters,
            base_gate_in_use,
            base_gate_cap,
            partial_gate_in_use,
            partial_gate_cap,
            seq_read_in_use,
            seq_read_cap,
            active_decode_workers: base_gate_in_use + partial_gate_in_use,
        })
    }
}

pub(crate) const BASE_DECODE_CONCURRENCY: usize = 64;

pub(crate) const BASE_DECODE_GATE_BUSY_REASON: &str =
    "base-index decode gate at capacity (concurrent base decodes in flight)";

pub(crate) const SEQ_READ_CONCURRENCY: usize = 4;

pub(crate) const SEQ_READ_GATE_BACKOFF_SECS: i64 = 1;
pub(crate) const SEQ_READ_GATE_BUSY_REASON: &str =
    "sequential-read gate at capacity (concurrent full-file reads in flight)";

pub(super) fn seq_read_gate_capacity() -> usize {
    seq_read_cap_from(seq_read_max_env().as_deref(), SEQ_READ_CONCURRENCY)
}

/// 읽기 gate 경합을 일부러 만드는 회귀 테스트(`worker_keepalive`, T9 단계)만 쓴다. 제품 빌드에서는 읽지 않아
/// 성능 모드·작업자 수 옵션으로 정한 동시 읽기 수를 낮추지 못한다.
pub(super) fn seq_read_max_env() -> Option<String> {
    if cfg!(feature = "heavy-tests") {
        std::env::var("DUPESIFT_SEQ_READ_MAX").ok()
    } else {
        None
    }
}

/// The seq-read gate must track the live core/throttle-derived `budget` the
/// same way `base_decode_gate`/`partial_gate`/`decode_conc` already do —
/// otherwise it stays pinned at the construction-time default forever and
/// silently caps ingestion concurrency (file hashing) at that fixed number
/// regardless of how many cores or workers are actually available.
pub(super) fn seq_read_cap_for_budget(budget: usize) -> usize {
    seq_read_cap_from(
        seq_read_max_env().as_deref(),
        budget.clamp(1, BASE_DECODE_CONCURRENCY),
    )
}

pub(super) fn seq_read_cap_from(raw: Option<&str>, default: usize) -> usize {
    match raw.map(str::trim).and_then(|v| v.parse::<usize>().ok()) {
        Some(0) => usize::MAX,
        Some(n) => n,
        None => default,
    }
}
