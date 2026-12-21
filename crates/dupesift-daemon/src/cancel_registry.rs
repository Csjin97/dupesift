//! `stop_all` 계열 취소가 필요한 하위 시스템(디코드 워커, 썸네일 등)마다 각자
//! `Mutex<Vec<Arc<AtomicBool>>>`를 재발명하지 않도록 공유하는 최소 취소 토큰
//! 레지스트리. 키 타입 `K`는 경로 기반 부분 취소(`throttle::active_decodes`처럼
//! "이 루트 아래 디코드만 취소") 같은 용도에 쓰고, 필요 없으면 `()`로 둔다.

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

    /// 등록된 토큰 전체를 취소한다 — 그 순간의 in-flight 스냅샷만 대상이며,
    /// 이후 새로 등록되는 토큰에는 영향을 주지 않는다(전역 gate가 아니다).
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

    /// 조건에 맞는 항목만 취소한다(경로 기반 부분 취소 등).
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
