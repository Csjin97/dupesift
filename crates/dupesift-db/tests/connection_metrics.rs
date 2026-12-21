// Its own test binary: tracing caches callsite interest process-wide, and parallel tests in the shared
// `it` binary registering their own subscribers made this test capture 0-2 of 4 events. Alone in the
// process it can install a global subscriber, so no other thread can reset that interest.

use dupesift_db::{ConnectionRole, open_runtime};

#[derive(Clone, Default)]
struct ConnectionEvents(
    std::sync::Arc<std::sync::Mutex<Vec<std::collections::BTreeMap<String, String>>>>,
);

impl tracing::Subscriber for ConnectionEvents {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Fields(std::collections::BTreeMap<String, String>);
        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0.insert(field.name().to_owned(), format!("{value:?}"));
            }
        }
        let mut fields = Fields(std::collections::BTreeMap::new());
        event.record(&mut fields);
        if fields.0.contains_key("connection_event") {
            self.0.lock().unwrap().push(fields.0);
        }
    }
}

#[test]
fn connection_metrics_include_prepare_time_role_count_and_close_events() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("metrics.db");
    let setup = dupesift_db::prepare_file(&path).unwrap();
    let events = ConnectionEvents::default();
    tracing::subscriber::set_global_default(events.clone()).unwrap();
    let first = open_runtime(&path, ConnectionRole::Query).unwrap();
    let second = open_runtime(&path, ConnectionRole::Query).unwrap();
    drop(second);
    drop(first);
    // Copy out and release the lock: the global subscriber stays live, and dropping `setup` below
    // emits another event that would block on this lock.
    let captured = events.0.lock().unwrap().clone();
    assert_eq!(captured.len(), 4);
    for (event, expected) in captured
        .iter()
        .zip(["opened", "opened", "closed", "closed"])
    {
        assert_eq!(event["connection_role"], "Query");
        assert_eq!(event["connection_event"], format!("{expected:?}"));
        let count: usize = event["role_open_connections"].parse().unwrap();
        if expected == "opened" {
            assert!(count > 0);
            event["connection_prepare_us"].parse::<u64>().unwrap();
        }
        assert!(!event.contains_key("path"));
    }
    drop(setup);
}
