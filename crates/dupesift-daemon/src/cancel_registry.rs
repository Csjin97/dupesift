use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

pub(crate) struct CancelRegistry<K> {
    entries: Mutex<Vec<(K, Arc<AtomicBool>)>>,
}

impl<K> Default for CancelRegistry<K> {
    fn default() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
        }
    }
}

impl<K> std::fmt::Debug for CancelRegistry<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let len = self.entries.lock().map_or(0, |entries| entries.len());
        f.debug_struct("CancelRegistry")
            .field("registered", &len)
            .finish()
    }
}

impl<K> CancelRegistry<K> {
    pub(crate) fn register(&self, key: K) -> Arc<AtomicBool> {
        let token = Arc::new(AtomicBool::new(false));
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((key, Arc::clone(&token)));
        token
    }

    pub(crate) fn deregister(&self, token: &Arc<AtomicBool>) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(_, t)| !Arc::ptr_eq(t, token));
    }

    pub(crate) fn cancel_all(&self) {
        for (_, token) in self
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            token.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn cancel_matching(&self, mut predicate: impl FnMut(&K) -> bool) {
        for (key, token) in self
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            if predicate(key) {
                token.store(true, Ordering::Relaxed);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_all_fires_only_the_currently_registered_tokens() {
        let registry = CancelRegistry::<()>::default();
        let token_a = registry.register(());
        let token_b = registry.register(());
        assert!(!token_a.load(Ordering::Relaxed));
        assert!(!token_b.load(Ordering::Relaxed));

        registry.cancel_all();
        assert!(token_a.load(Ordering::Relaxed));
        assert!(token_b.load(Ordering::Relaxed));

        registry.deregister(&token_a);
        registry.deregister(&token_b);
        let token_c = registry.register(());
        assert!(
            !token_c.load(Ordering::Relaxed),
            "a token registered after cancel_all must start unfired"
        );
    }

    #[test]
    fn deregister_removes_the_entry_so_later_cancels_skip_it() {
        let registry = CancelRegistry::<()>::default();
        let token = registry.register(());
        registry.deregister(&token);
        registry.cancel_all();
        assert!(!token.load(Ordering::Relaxed));
        assert_eq!(
            registry.entries.lock().unwrap().len(),
            0,
            "deregistration must actually remove the entry"
        );
    }

    #[test]
    fn cancel_matching_only_fires_entries_the_predicate_accepts() {
        let registry = CancelRegistry::<i32>::default();
        let token_1 = registry.register(1);
        let token_2 = registry.register(2);
        registry.cancel_matching(|key| *key == 1);
        assert!(token_1.load(Ordering::Relaxed));
        assert!(!token_2.load(Ordering::Relaxed));
    }
}
