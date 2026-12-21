use std::sync::OnceLock;

use tracing_subscriber::{EnvFilter, fmt};

static INIT: OnceLock<()> = OnceLock::new();

pub const DEFAULT_FILTER: &str = "info";

pub fn init_tracing() {
    INIT.get_or_init(|| {
        let filter =
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));
        let _ = fmt().with_env_filter(filter).with_target(true).try_init();
    });
}

/// Test helper: runs `f` with `subscriber` as this thread's default subscriber.
///
/// tracing caches each callsite's interest process-wide. When parallel tests in one binary register and
/// drop their own thread-local subscribers, a callsite can be cached as "never" and a capturing test then
/// sees no events (dupesift-db connection metrics, dupesift-parser spawn-failure test, 2026-11-16).
/// Installing, once per process, a global subscriber that answers `Interest::sometimes` for every
/// callsite keeps that cache from ever settling on "never"; each event is then checked against the
/// thread's current subscriber. Every capturing test goes through this one function.
#[doc(hidden)]
pub fn with_test_subscriber<S, T>(subscriber: S, f: impl FnOnce() -> T) -> T
where
    S: tracing::Subscriber + Send + Sync + 'static,
{
    static ALWAYS_ASK: OnceLock<()> = OnceLock::new();
    ALWAYS_ASK.get_or_init(|| {
        // Fails only if this binary already installed a global subscriber; capture still works there
        // unless that subscriber filters the callsite out.
        let _ = tracing::subscriber::set_global_default(AlwaysAsk);
    });
    #[allow(clippy::disallowed_methods)] // the one sanctioned caller (clippy.toml)
    tracing::subscriber::with_default(subscriber, f)
}

struct AlwaysAsk;

impl tracing::Subscriber for AlwaysAsk {
    fn register_callsite(
        &self,
        _: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        tracing::subscriber::Interest::sometimes()
    }
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        false
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, _: &tracing::Event<'_>) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_tracing_is_idempotent() {
        init_tracing();
        init_tracing();
        init_tracing();
        assert!(INIT.get().is_some());
    }

    #[test]
    fn default_filter_constant_is_info() {
        assert_eq!(DEFAULT_FILTER, "info");
    }
}
