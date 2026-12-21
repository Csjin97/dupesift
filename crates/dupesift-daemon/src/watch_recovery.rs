use crate::ScanExecutor;
use dupesift_core::NormalizedPath;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use std::time::{Duration, Instant};

struct DirtyRoot {
    path: PathBuf,
    rules: Vec<String>,
    generation: u64,
    completed: u64,
    inflight: Option<(u64, Arc<AtomicU8>)>,
    retry_at: Instant,
    /// 시작 시 이미 등록되어 있던 루트가 오프라인 변경을 잡기 위한 첫 보정 탐색(`recover`,
    /// `reconcile = true`)을 아직 완료하지 못했는지 여부. 이 플래그가 켜진 동안에는
    /// 세대가 유실이나 제외 규칙 변경으로 늘어나더라도 `reconcile = false`인
    /// `submit` / `update_rules` 완료 티켓을 보정 완료로 인정하지 않는다.
    needs_startup_reconcile: bool,
}

#[derive(Default)]
pub(crate) struct WatchRecovery {
    roots: BTreeMap<String, DirtyRoot>,
    initialized: bool,
}

impl WatchRecovery {
    /// 복구할 루트가 없으면 true. 감시 루프가 길게 잠들어도 되는지 판단한다.
    pub fn is_clean(&self) -> bool {
        self.roots
            .values()
            .all(|r| r.completed == r.generation && r.inflight.is_none())
    }
    pub fn sync(&mut self, settings: &dupesift_ipc::DaemonSettings, executor: &ScanExecutor) {
        let is_startup = !std::mem::replace(&mut self.initialized, true);
        let wanted: BTreeMap<_, _> = settings
            .scan_folders
            .iter()
            .filter(|_| settings.auto_index)
            .map(|p| {
                let path = NormalizedPath::from_storage(p.clone());
                (path.compare_key(), path.to_native_path())
            })
            .collect();
        self.roots.retain(|key, entry| {
            if wanted.contains_key(key) {
                true
            } else {
                if let Some((_, ticket)) = &entry.inflight {
                    executor.cancel_recovery(ticket);
                }
                false
            }
        });
        for (key, path) in wanted {
            let entry = self.roots.entry(key).or_insert_with_key(|key| {
                if is_startup {
                    let _ = executor.take_initial_completion(key, &settings.exclude_rules);
                }
                let inflight = (!is_startup)
                    .then(|| executor.take_initial_completion(key, &settings.exclude_rules))
                    .flatten()
                    .map(|ticket| (1, ticket));
                DirtyRoot {
                    path,
                    rules: settings.exclude_rules.clone(),
                    generation: 1,
                    completed: 0,
                    inflight,
                    retry_at: Instant::now(),
                    needs_startup_reconcile: is_startup,
                }
            });
            let compare_key = NormalizedPath::new(&entry.path).compare_key();
            if entry.rules != settings.exclude_rules {
                if let Some((_, ticket)) = entry.inflight.take() {
                    executor.cancel_recovery(&ticket);
                }
                entry.rules.clone_from(&settings.exclude_rules);
                entry.generation = entry.generation.saturating_add(1);
                if !entry.needs_startup_reconcile
                    && let Some(ticket) =
                        executor.take_initial_completion(&compare_key, &entry.rules)
                {
                    entry.inflight = Some((entry.generation, ticket));
                } else {
                    let _ = executor.take_initial_completion(&compare_key, &entry.rules);
                }
            } else if !entry.needs_startup_reconcile
                && entry.inflight.is_none()
                && entry.completed == 0
            {
                if let Some(ticket) = executor.take_initial_completion(&compare_key, &entry.rules) {
                    entry.inflight = Some((1, ticket));
                }
            } else if entry.needs_startup_reconcile {
                // 시작 보정이 아직 끝나지 않은 루트는 reconcile=false인 초기/규칙변경 완료 티켓을
                // 버리고 반드시 보정 탐색(recover)을 거치게 한다.
                let _ = executor.take_initial_completion(&compare_key, &entry.rules);
            }
        }
    }

    pub fn lost(&mut self, paths: &[PathBuf]) {
        if self.roots.is_empty() {
            return;
        }
        let paths: Vec<_> = paths
            .iter()
            .map(|p| NormalizedPath::new(p).compare_key())
            .collect();
        let mut found = false;
        for (key, entry) in &mut self.roots {
            if paths.is_empty()
                || paths
                    .iter()
                    .any(|p| p == key || is_descendant(p, key) || is_descendant(key, p))
            {
                Self::dirty(entry);
                found = true;
            }
        }
        if !found {
            for entry in self.roots.values_mut() {
                Self::dirty(entry);
            }
        }
    }

    /// Marks the roots that contain these arrived directories. Unlike `lost`, an unmatched path
    /// dirties nothing: it is a normal event, not a sign that events were dropped.
    pub fn arrived(&mut self, dirs: &[PathBuf]) {
        for dir in dirs {
            let key = NormalizedPath::new(dir).compare_key();
            for (root, entry) in &mut self.roots {
                if is_descendant(&key, root) {
                    Self::dirty(entry);
                }
            }
        }
    }

    fn dirty(entry: &mut DirtyRoot) {
        if entry.generation == entry.completed
            || entry
                .inflight
                .as_ref()
                .is_some_and(|(g, _)| *g == entry.generation)
        {
            entry.generation = entry.generation.saturating_add(1);
        }
    }

    pub fn tick(
        &mut self,
        executor: &ScanExecutor,
        sink: Option<&Arc<crate::EventSink>>,
        quiet: Duration,
    ) {
        for entry in self.roots.values_mut() {
            if let Some((generation, ticket)) = &entry.inflight {
                match ticket.load(Ordering::Acquire) {
                    1 => {
                        entry.completed = *generation;
                        entry.inflight = None;
                        entry.needs_startup_reconcile = false;
                        // 재유실로 다음 패스가 남아도 앞 패스의 debounce가 먼저 반영될 시간을 준다.
                        entry.retry_at = Instant::now() + quiet;
                    }
                    2 => {
                        entry.inflight = None;
                        entry.retry_at = Instant::now() + Duration::from_secs(1);
                    }
                    _ => continue,
                }
            }
            if entry.completed < entry.generation
                && Instant::now() >= entry.retry_at
                && !executor.is_scanning()
                && accessible(&entry.path)
            {
                entry.inflight = Some((
                    entry.generation,
                    executor.recover(entry.path.clone(), entry.rules.clone(), sink.cloned()),
                ));
                tracing::info!(
                    root = %crate::redact::redact_fs_path(&entry.path),
                    generation = entry.generation,
                    "watch-loss recovery scan queued"
                );
            }
        }
    }
}

fn is_descendant(path: &str, ancestor: &str) -> bool {
    path.strip_prefix(ancestor.trim_end_matches('/'))
        .is_some_and(|suffix| suffix.starts_with('/'))
}

fn accessible(path: &Path) -> bool {
    std::fs::read_dir(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean_roots(paths: &[&str]) -> WatchRecovery {
        let mut recovery = WatchRecovery::default();
        for path in paths {
            recovery.roots.insert(
                NormalizedPath::new(path).compare_key(),
                DirtyRoot {
                    path: PathBuf::from(path),
                    rules: Vec::new(),
                    generation: 1,
                    completed: 1,
                    inflight: None,
                    retry_at: Instant::now(),
                    needs_startup_reconcile: false,
                },
            );
        }
        recovery
    }

    #[test]
    fn loss_matches_components_in_both_directions_and_falls_back_to_all_roots() {
        let paths = ["/a/b", "/a/bc", "/a/b/nested", "/other"];
        for (lost, generations) in [
            ("/a/b/", [2, 1, 2, 1]),
            ("/a/b/clip.mp4", [2, 1, 1, 1]),
            ("/unregistered", [2; 4]),
            ("", [2; 4]),
            #[cfg(windows)]
            ("/A/B/CLIP.MP4", [2, 1, 1, 1]),
        ] {
            let mut recovery = clean_roots(&paths);
            let events = if lost.is_empty() {
                Vec::new()
            } else {
                vec![PathBuf::from(lost)]
            };
            recovery.lost(&events);
            assert_eq!(
                paths.map(|p| recovery.roots[&NormalizedPath::new(p).compare_key()].generation),
                generations,
                "{lost}"
            );
        }
    }

    #[test]
    fn rescan_during_scan_runs_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("first.mp4"), b"first").unwrap();
        let path = dir.path().join("index.db");
        let db = dupesift_db::open_file(&path).unwrap();
        let shutdown = crate::ShutdownToken::new();
        let executor = ScanExecutor::spawn(path, "scan".into(), shutdown.clone(), Arc::default());
        let settings = dupesift_ipc::DaemonSettings {
            auto_index: true,
            scan_folders: vec![root.to_string_lossy().into_owned()],
            ..Default::default()
        };
        let mut recovery = WatchRecovery::default();
        recovery.sync(&settings, &executor);
        db.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
        recovery.tick(&executor, None, Duration::ZERO);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !executor.recovery_is_active() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        recovery.lost(&[]);
        recovery.lost(&[]);
        assert_eq!(recovery.roots.values().next().unwrap().generation, 2);
        db.conn().execute_batch("COMMIT").unwrap();
        loop {
            recovery.tick(&executor, None, Duration::ZERO);
            if recovery.is_clean() {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(recovery.roots.values().next().unwrap().completed, 2);
        assert_eq!(
            dupesift_db::repo::TaskQueueRepo::new(db.conn())
                .count_pending_by_kind("scan")
                .unwrap(),
            1
        );
        shutdown.trigger();
    }

    #[test]
    fn offline_roots_stay_dirty_and_off_or_removed_roots_are_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("offline");
        let path = dir.path().join("index.db");
        let _db = dupesift_db::open_file(&path).unwrap();
        let shutdown = crate::ShutdownToken::new();
        let executor = ScanExecutor::spawn(path, "scan".into(), shutdown.clone(), Arc::default());
        let mut settings = dupesift_ipc::DaemonSettings {
            auto_index: true,
            scan_folders: vec![root.to_string_lossy().into_owned()],
            ..Default::default()
        };
        let mut recovery = WatchRecovery::default();
        recovery.sync(&settings, &executor);
        recovery.tick(&executor, None, Duration::ZERO);
        assert!(!recovery.is_clean());
        assert!(recovery.roots.values().next().unwrap().inflight.is_none());
        settings.auto_index = false;
        recovery.sync(&settings, &executor);
        assert!(recovery.roots.is_empty());
        settings.auto_index = true;
        recovery.sync(&settings, &executor);
        settings.scan_folders.clear();
        recovery.sync(&settings, &executor);
        assert!(recovery.roots.is_empty());
        shutdown.trigger();
    }

    #[test]
    fn added_folder_initial_scan_completes_recovery_generation_without_second_scan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("added");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("first.mp4"), b"first").unwrap();
        let path = dir.path().join("index.db");
        let db = dupesift_db::open_file(&path).unwrap();
        let shutdown = crate::ShutdownToken::new();
        let executor = ScanExecutor::spawn(path, "scan".into(), shutdown.clone(), Arc::default());

        let mut recovery = WatchRecovery::default();
        let mut settings = dupesift_ipc::DaemonSettings {
            auto_index: true,
            scan_folders: Vec::new(),
            ..Default::default()
        };
        recovery.sync(&settings, &executor);

        // 설정에서 폴더를 추가하면 executor.submit으로 전체 탐색을 1회 접수한다.
        settings
            .scan_folders
            .push(root.to_string_lossy().into_owned());
        executor.submit(vec![root.clone()], settings.exclude_rules.clone());
        recovery.sync(&settings, &executor);

        let deadline = Instant::now() + Duration::from_secs(10);
        while executor.is_scanning() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }

        // 초기 탐색 직후 새로 생긴 파일(감시 이벤트 없이 추가)을 두어 보정 탐색이 돌면 큐에 들어오게 한다.
        std::fs::write(root.join("after_initial.mp4"), b"second").unwrap();
        recovery.tick(&executor, None, Duration::ZERO);
        assert!(
            recovery.is_clean(),
            "추가 탐색이 성공하면 보정 탐색을 다시 접수하지 않아야 한다"
        );
        assert!(!executor.is_scanning());
        assert_eq!(
            dupesift_db::repo::TaskQueueRepo::new(db.conn())
                .count_pending_by_kind("scan")
                .unwrap(),
            1
        );
        shutdown.trigger();
    }

    #[test]
    fn loss_during_added_folder_scan_runs_one_recovery_afterwards() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("added");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("first.mp4"), b"first").unwrap();
        let path = dir.path().join("index.db");
        let db = dupesift_db::open_file(&path).unwrap();
        let shutdown = crate::ShutdownToken::new();
        let executor = ScanExecutor::spawn(path, "scan".into(), shutdown.clone(), Arc::default());

        let mut recovery = WatchRecovery::default();
        let mut settings = dupesift_ipc::DaemonSettings {
            auto_index: true,
            scan_folders: Vec::new(),
            ..Default::default()
        };
        recovery.sync(&settings, &executor);

        db.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
        settings
            .scan_folders
            .push(root.to_string_lossy().into_owned());
        executor.submit(vec![root.clone()], settings.exclude_rules.clone());
        recovery.sync(&settings, &executor);

        // 추가 탐색 도중 유실 신호 발생
        recovery.lost(std::slice::from_ref(&root));
        std::fs::write(root.join("during_loss.mp4"), b"second").unwrap();
        db.conn().execute_batch("COMMIT").unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        while executor.is_scanning() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }

        recovery.tick(&executor, None, Duration::ZERO);
        assert!(
            !recovery.is_clean(),
            "추가 탐색 도중 유실 신호가 오면 끝난 뒤 보정이 1회 남아야 한다"
        );
        loop {
            recovery.tick(&executor, None, Duration::ZERO);
            if recovery.is_clean() {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(recovery.roots.values().next().unwrap().completed, 2);
        shutdown.trigger();
    }

    #[test]
    fn failed_or_cancelled_added_folder_scan_keeps_recovery_dirty() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("added");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("first.mp4"), b"first").unwrap();
        let path = dir.path().join("index.db");
        let db = dupesift_db::open_file(&path).unwrap();
        let shutdown = crate::ShutdownToken::new();
        let executor = ScanExecutor::spawn(path, "scan".into(), shutdown.clone(), Arc::default());

        let mut recovery = WatchRecovery::default();
        let mut settings = dupesift_ipc::DaemonSettings {
            auto_index: true,
            scan_folders: Vec::new(),
            ..Default::default()
        };
        recovery.sync(&settings, &executor);

        db.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
        settings
            .scan_folders
            .push(root.to_string_lossy().into_owned());
        executor.submit(vec![root.clone()], settings.exclude_rules.clone());
        recovery.sync(&settings, &executor);

        // 추가 탐색이 끝나기 전에 일시정지(취소)
        executor.stop();
        db.conn().execute_batch("COMMIT").unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        while executor.is_scanning() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }

        recovery.tick(&executor, None, Duration::ZERO);
        assert!(
            !recovery.is_clean(),
            "추가 탐색이 취소·실패하면 보정이 남아야 한다"
        );
        assert_eq!(recovery.roots.values().next().unwrap().completed, 0);
        shutdown.trigger();
    }

    #[test]
    fn startup_submit_still_runs_recovery_scan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("startup");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("first.mp4"), b"first").unwrap();
        let path = dir.path().join("index.db");
        let _db = dupesift_db::open_file(&path).unwrap();
        let shutdown = crate::ShutdownToken::new();
        let executor = ScanExecutor::spawn(path, "scan".into(), shutdown.clone(), Arc::default());

        let settings = dupesift_ipc::DaemonSettings {
            auto_index: true,
            scan_folders: vec![root.to_string_lossy().into_owned()],
            ..Default::default()
        };
        // 시작 시 main.rs처럼 submit이 함께 불려도, 첫 sync의 루트는 꺼져 있던 동안의 변경을 위해 보정 탐색을 남겨야 한다.
        executor.submit(vec![root.clone()], settings.exclude_rules.clone());
        let mut recovery = WatchRecovery::default();
        recovery.sync(&settings, &executor);

        let deadline = Instant::now() + Duration::from_secs(10);
        while executor.is_scanning() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !recovery.is_clean(),
            "시작 시 보정 탐색은 초기 submit 완료로 생략되지 않아야 한다"
        );
        loop {
            recovery.tick(&executor, None, Duration::ZERO);
            if recovery.is_clean() {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(recovery.roots.values().next().unwrap().completed, 1);
        shutdown.trigger();
    }

    #[test]
    fn startup_watcher_before_submit_keeps_reconciliation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("startup-order");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("first.mp4"), b"first").unwrap();
        let path = dir.path().join("index.db");
        let _db = dupesift_db::open_file(&path).unwrap();
        let shutdown = crate::ShutdownToken::new();
        let executor = ScanExecutor::spawn(path, "scan".into(), shutdown.clone(), Arc::default());

        let settings = dupesift_ipc::DaemonSettings {
            auto_index: true,
            scan_folders: vec![root.to_string_lossy().into_owned()],
            ..Default::default()
        };
        let mut recovery = WatchRecovery::default();

        // dupesift-server/src/main.rs는 spawn_watcher 뒤 scan_executor.submit을 호출한다.
        // 감시 스레드의 첫 sync가 submit보다 먼저 실행될 수 있다.
        recovery.sync(&settings, &executor);
        executor.submit(vec![root], settings.exclude_rules.clone());
        recovery.sync(&settings, &executor);

        let deadline = Instant::now() + Duration::from_secs(10);
        while executor.is_scanning() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }

        recovery.tick(&executor, None, Duration::ZERO);
        assert!(
            !recovery.is_clean(),
            "시작 루트는 watcher의 첫 sync가 submit보다 먼저 실행되어도 보정 탐색(reconcile=true)을 생략하지 않아야 한다"
        );
        loop {
            recovery.tick(&executor, None, Duration::ZERO);
            if recovery.is_clean() {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(recovery.roots.values().next().unwrap().completed, 1);
        shutdown.trigger();
    }

    #[test]
    fn startup_rule_updates_and_losses_preserve_reconciliation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("startup");
        std::fs::create_dir(&root).unwrap();
        let db_path = dir.path().join("index.db");
        let _db = dupesift_db::open_file(&db_path).unwrap();
        let shutdown = crate::ShutdownToken::new();
        let executor =
            ScanExecutor::spawn(db_path, "scan".into(), shutdown.clone(), Arc::default());
        let mut settings = dupesift_ipc::DaemonSettings {
            auto_index: true,
            scan_folders: vec![root.to_string_lossy().into_owned()],
            ..Default::default()
        };
        let mut recovery = WatchRecovery::default();
        recovery.sync(&settings, &executor);
        executor.submit(vec![root.clone()], settings.exclude_rules.clone());

        // 시작 보정이 끝나기 전에 연속 규칙 변경 및 유실로 세대가 3 이상으로 커져도
        // reconcile=false 탐색 티켓으로 시작 보정을 완료 처리하면 안 된다.
        recovery.lost(std::slice::from_ref(&root));
        for rule in ["**/unused-a/**", "**/unused-b/**"] {
            settings.exclude_rules = vec![rule.to_owned()];
            executor.update_rules(&settings.exclude_rules);
            recovery.sync(&settings, &executor);
        }

        let deadline = Instant::now() + Duration::from_secs(10);
        while executor.is_scanning() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        recovery.tick(&executor, None, Duration::ZERO);
        assert!(
            !recovery.is_clean(),
            "시작 보정 전 연속 제외 규칙 변경과 유실이 있어도 reconcile=false 탐색으로 시작 보정을 완료하면 안 된다"
        );
        loop {
            recovery.tick(&executor, None, Duration::ZERO);
            if recovery.is_clean() {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(recovery.roots.values().next().unwrap().completed >= 3);
        shutdown.trigger();
    }
}
