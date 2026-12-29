use notify::Event;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc::{Receiver, SyncSender},
};

pub(crate) const CHANNEL_LIMIT: usize = 512;
pub(crate) const EVENT_BYTES_LIMIT: usize = 16 * 1024;
pub(crate) const LOSS_PATH_LIMIT: usize = 64;
pub(crate) const LOSS_BYTES_LIMIT: usize = 16 * 1024;

#[derive(Debug, Default)]
struct LossPaths {
    paths: BTreeSet<PathBuf>,
    bytes: usize,
}

#[derive(Debug, Default)]
pub struct WatchLoss {
    dirty_all: AtomicBool,
    dropped: AtomicUsize,
    paths: Mutex<LossPaths>,
}

impl WatchLoss {
    pub(crate) fn mark(&self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
        self.dirty_all.store(true, Ordering::Release);
    }

    pub(crate) fn mark_paths(&self, event_paths: &[PathBuf]) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
        if event_paths.is_empty() || self.dirty_all.load(Ordering::Acquire) {
            self.dirty_all.store(true, Ordering::Release);
            return;
        }
        let Ok(mut guard) = self.paths.try_lock() else {
            self.dirty_all.store(true, Ordering::Release);
            return;
        };
        for path in event_paths {
            let cost = path
                .as_os_str()
                .as_encoded_bytes()
                .len()
                .saturating_add(std::mem::size_of::<PathBuf>());
            if cost > EVENT_BYTES_LIMIT {
                guard.paths.clear();
                guard.bytes = 0;
                self.dirty_all.store(true, Ordering::Release);
                return;
            }
            if guard.paths.contains(path) {
                continue;
            }
            if guard.paths.len() >= LOSS_PATH_LIMIT
                || guard.bytes.saturating_add(cost) > LOSS_BYTES_LIMIT
            {
                guard.paths.clear();
                guard.bytes = 0;
                self.dirty_all.store(true, Ordering::Release);
                return;
            }
            let mut owned = path.clone();
            owned.shrink_to_fit();
            guard.bytes = guard.bytes.saturating_add(cost);
            guard.paths.insert(owned);
        }
    }

    #[cfg(test)]
    pub(crate) fn take(&self) -> bool {
        self.take_paths().is_some()
    }

    pub(crate) fn take_paths(&self) -> Option<Vec<PathBuf>> {
        let all = self.dirty_all.swap(false, Ordering::AcqRel);
        let mut guard = self
            .paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let paths = std::mem::take(&mut guard.paths);
        guard.bytes = 0;
        drop(guard);
        if all {
            Some(Vec::new())
        } else if !paths.is_empty() {
            Some(paths.into_iter().collect())
        } else {
            None
        }
    }

    pub(crate) fn dropped(&self) -> usize {
        self.dropped.load(Ordering::Relaxed)
    }
}

#[derive(Debug)]
pub struct EventSink {
    tx: SyncSender<notify::Result<Event>>,
    pub loss: Arc<WatchLoss>,
}

pub(crate) const WAKE_INFO: &str = "dupesift-wake";

#[derive(Debug, Default)]
pub(crate) struct WatchWake(Mutex<std::sync::Weak<EventSink>>);

impl WatchWake {
    pub(crate) fn register(&self, sink: &Arc<EventSink>) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::downgrade(sink);
    }

    pub(crate) fn notify(&self) {
        if let Some(sink) = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .upgrade()
        {

            let _ = sink
                .tx
                .try_send(Ok(Event::new(notify::EventKind::Other).set_info(WAKE_INFO)));
        }
    }
}

impl EventSink {
    #[must_use]
    pub fn channel(capacity: usize) -> (Self, Receiver<notify::Result<Event>>) {
        let (tx, rx) = std::sync::mpsc::sync_channel(capacity);
        (
            Self {
                tx,
                loss: Arc::default(),
            },
            rx,
        )
    }

    pub fn send(&self, event: notify::Result<Event>) {

        let Ok(mut event) = event else {
            self.loss.mark();
            return;
        };
        let mut bytes = 0_usize;
        for path in &event.paths {
            let path_bytes = path
                .as_os_str()
                .as_encoded_bytes()
                .len()
                .saturating_add(std::mem::size_of::<PathBuf>());
            if path_bytes > EVENT_BYTES_LIMIT {
                self.loss.mark();
                return;
            }
            bytes = bytes.saturating_add(path_bytes);
            if bytes > EVENT_BYTES_LIMIT {
                self.loss.mark_paths(&event.paths);
                return;
            }
        }

        for path in &mut event.paths {
            path.shrink_to_fit();
        }
        event.paths.shrink_to_fit();

        let rescan = event.need_rescan();
        event.attrs = notify::event::EventAttributes::default();
        if rescan {
            event.attrs.set_flag(notify::event::Flag::Rescan);
        }
        if let Err(
            std::sync::mpsc::TrySendError::Full(dropped)
            | std::sync::mpsc::TrySendError::Disconnected(dropped),
        ) = self.tx.try_send(Ok(event))
        {
            match dropped {
                Ok(ev) => self.loss.mark_paths(&ev.paths),
                Err(_) => self.loss.mark(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_marks_root_dirty() {
        let (sink, rx) = EventSink::channel(1);
        sink.send(Ok(Event::new(notify::EventKind::Any)));
        sink.send(Ok(Event::new(notify::EventKind::Any)));
        assert!(sink.loss.take());
        assert_eq!(sink.loss.dropped(), 1);
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn oversized_payload_is_not_retained() {
        let (sink, rx) = EventSink::channel(1);
        let event = Event::new(notify::EventKind::Any)
            .add_path(std::path::PathBuf::from("x".repeat(EVENT_BYTES_LIMIT + 1)));
        sink.send(Ok(event));
        assert!(sink.loss.take());
        assert!(rx.try_recv().is_err());
        sink.send(Err(notify::Error::generic("synthetic error")));
        assert!(sink.loss.take());
        assert!(rx.try_recv().is_err());
    }
}
