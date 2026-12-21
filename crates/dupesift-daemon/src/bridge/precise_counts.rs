use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use dupesift_core::Result;
use dupesift_db::repo::LearnedEmbeddingCounts;

use super::ReadPool;

const INLINE_BUDGET: Duration = Duration::from_millis(20);

const MAX_STALE: Duration = Duration::from_secs(10);

fn refresh_interval(cost: Duration) -> Duration {
    (cost * 10).clamp(Duration::from_secs(2), Duration::from_secs(8))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    model_id: String,
    audio: bool,
}

struct Entry {
    key: Key,

    data_version: Option<i64>,
    counts: LearnedEmbeddingCounts,
    cost: Duration,
    started_at: Instant,
}

#[derive(Default)]
struct State {
    entry: Option<Entry>,
    refreshing: bool,
}

impl State {

    fn store(&mut self, entry: Entry) {
        let newer_stored = self
            .entry
            .as_ref()
            .is_some_and(|e| e.key == entry.key && e.started_at > entry.started_at);
        if !newer_stored {
            self.entry = Some(entry);
        }
    }
}

#[derive(Default)]
pub(super) struct PreciseCountsCache {
    state: Arc<Mutex<State>>,
}

impl PreciseCountsCache {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn counts(
        &self,
        conn: &rusqlite::Connection,
        pool: Option<&Arc<ReadPool>>,
        data_version: Option<i64>,
        model_id: &str,
        enabled: bool,
        audio: bool,
    ) -> Result<LearnedEmbeddingCounts> {
        if !enabled {

            self.state().entry = None;
            return Ok(LearnedEmbeddingCounts::default());
        }
        let key = Key {
            model_id: model_id.to_owned(),
            audio,
        };
        {
            let mut state = self.state();
            let refreshing = state.refreshing;
            if let Some(entry) = state.entry.as_ref().filter(|e| e.key == key) {

                if pool.is_some() && data_version.is_some() && entry.data_version == data_version {
                    return Ok(entry.counts);
                }
                let age = entry.started_at.elapsed();
                if let Some(pool) = pool
                    && entry.cost >= INLINE_BUDGET
                    && (refreshing || age <= MAX_STALE)
                {
                    let counts = entry.counts;
                    if !refreshing && age >= refresh_interval(entry.cost) {
                        state.refreshing = true;
                        drop(state);
                        self.spawn_refresh(Arc::clone(pool), key);
                    }
                    return Ok(counts);
                }
            }
        }
        let started_at = Instant::now();
        let counts = crate::precise::progress_counts_for_model(conn, model_id, true, audio)?;
        self.state().store(Entry {
            key,
            data_version,
            counts,
            cost: started_at.elapsed(),
            started_at,
        });
        Ok(counts)
    }

    fn spawn_refresh(&self, pool: Arc<ReadPool>, key: Key) {
        let state = Arc::clone(&self.state);
        let spawned = std::thread::Builder::new()
            .name("precise-counts".into())
            .spawn(move || {
                let model_id = key.model_id.clone();
                let audio = key.audio;
                run_refresh(&state, key, move || {
                    let data_version = pool.data_version().ok();
                    let result = pool.with(|db| {
                        crate::precise::progress_counts_for_model(db.conn(), &model_id, true, audio)
                    });
                    (data_version, result)
                });
            });
        if let Err(err) = spawned {
            tracing::warn!(%err, "precise progress counts refresh not started");
            self.state().refreshing = false;
        }
    }
}

fn run_refresh(
    state: &Mutex<State>,
    key: Key,
    compute: impl FnOnce() -> (Option<i64>, Result<LearnedEmbeddingCounts>),
) {
    let started_at = Instant::now();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(compute));
    let cost = started_at.elapsed();
    let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
    state.refreshing = false;
    match outcome {
        Ok((data_version, Ok(counts))) => state.store(Entry {
            key,
            data_version,
            counts,
            cost,
            started_at,
        }),
        Ok((_, Err(err))) => tracing::warn!(%err, "precise progress counts refresh failed"),
        Err(_) => tracing::warn!("precise progress counts refresh panicked"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_interval_is_bounded() {
        assert_eq!(
            refresh_interval(Duration::from_millis(30)),
            Duration::from_secs(2)
        );
        assert_eq!(
            refresh_interval(Duration::from_millis(500)),
            Duration::from_secs(5)
        );
        assert_eq!(
            refresh_interval(Duration::from_secs(3)),
            Duration::from_secs(8)
        );
        assert!(refresh_interval(Duration::from_secs(60)) < MAX_STALE);
    }

    #[test]
    fn an_older_computation_does_not_replace_a_newer_one() {
        let key = Key {
            model_id: "m".into(),
            audio: true,
        };
        let entry = |pending: u64, started_at: Instant| Entry {
            key: key.clone(),
            data_version: Some(1),
            counts: LearnedEmbeddingCounts {
                pending,
                done: 0,
                failed: 0,
            },
            cost: Duration::ZERO,
            started_at,
        };
        let earlier = Instant::now();
        let later = earlier + Duration::from_millis(1);
        let mut state = State::default();
        state.store(entry(2, later));
        state.store(entry(1, earlier));
        assert_eq!(state.entry.as_ref().unwrap().counts.pending, 2);
    }

    #[test]
    fn a_panicking_refresh_clears_the_refreshing_flag() {
        let state = Mutex::new(State {
            entry: None,
            refreshing: true,
        });
        let key = Key {
            model_id: "m".into(),
            audio: false,
        };
        run_refresh(&state, key, || panic!("synthetic refresh panic"));
        let state = state.lock().unwrap();
        assert!(!state.refreshing);
        assert!(state.entry.is_none());
    }
}
