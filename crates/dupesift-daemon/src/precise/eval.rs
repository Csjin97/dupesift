//! Evaluation overrides for precise scan, all in one place.
//!
//! The eval harness (and developers) set `DUPESIFT_PRECISE_EVAL` to a comma-separated `key=value` list,
//! read once per pass. Unknown keys and bad values are ignored with a warning. Without the variable the
//! product defaults apply. Keys (documented in `docs/commands.md`):
//!
//! - `backend=exact|ivf|auto`: level-1 search backend (default auto by window count).
//! - `threshold=<f32>`: level-1 window threshold (default `learned::LEVEL1_THRESHOLD`).
//! - `top_k=<n>`: per-file candidate cap (default scales with the library).
//! - `route_cap=<n>`: learned-route cap (default scales with the library).
//! - `sessions=<n>`, `intra_threads=<n>`: extraction sessions and intra-op threads per session.
//! - `spin=0|1`: disable or enable intra-op spinning when building an ONNX session.
//! - `split_decode_threads=<n>`: input decoder threads for learned split decode (`1..=8`).

use dupesift_matcher::learned::Level1Params;
use dupesift_matcher::learned_index::{Backend, choose_backend};

pub const ENV: &str = "DUPESIFT_PRECISE_EVAL";

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EvalOverrides {
    pub backend: Option<Backend>,
    pub threshold: Option<f32>,
    pub per_file_top_k: Option<usize>,
    pub route_cap: Option<usize>,
    pub sessions: Option<usize>,
    pub intra_threads: Option<usize>,
    pub spin: Option<bool>,
    pub split_decode_threads: Option<usize>,
}

impl EvalOverrides {
    /// Reads [`ENV`].
    #[must_use]
    pub fn from_env() -> Self {
        std::env::var(ENV)
            .ok()
            .map_or_else(Self::default, |text| Self::parse(&text))
    }

    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut out = Self::default();
        for item in text.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let Some((key, value)) = item.split_once('=') else {
                tracing::warn!(item, "{ENV}: expected key=value");
                continue;
            };
            let value = value.trim();
            let ok = match key.trim() {
                "backend" if value.eq_ignore_ascii_case("auto") => true,
                "backend" => Backend::parse(value)
                    .map(|b| out.backend = Some(b))
                    .is_some(),
                "threshold" => value
                    .parse::<f32>()
                    .ok()
                    .filter(|t| t.is_finite())
                    .map(|t| out.threshold = Some(t))
                    .is_some(),
                "top_k" => value
                    .parse()
                    .ok()
                    .map(|v| out.per_file_top_k = Some(v))
                    .is_some(),
                "route_cap" => value
                    .parse()
                    .ok()
                    .map(|v| out.route_cap = Some(v))
                    .is_some(),
                "sessions" => value
                    .parse::<usize>()
                    .ok()
                    .filter(|v| *v > 0)
                    .map(|v| out.sessions = Some(v))
                    .is_some(),
                "spin" if matches!(value, "0" | "1") => {
                    out.spin = Some(value == "1");
                    true
                }
                "split_decode_threads" => value
                    .parse::<usize>()
                    .ok()
                    .filter(|v| (1..=8).contains(v))
                    .map(|v| out.split_decode_threads = Some(v))
                    .is_some(),
                "intra_threads" => value
                    .parse::<usize>()
                    .ok()
                    .filter(|v| *v > 0)
                    .map(|v| out.intra_threads = Some(v))
                    .is_some(),
                _ => false,
            };
            if !ok {
                tracing::warn!(item, "{ENV}: unknown key or bad value ignored");
            }
        }
        out
    }

    /// Level-1 parameters for an index of `files` files.
    #[must_use]
    pub fn level1_params(&self, files: usize) -> Level1Params {
        let mut params = Level1Params::for_library(files);
        if let Some(t) = self.threshold {
            params.threshold = t;
        }
        if let Some(k) = self.per_file_top_k {
            params.per_file_top_k = k;
        }
        if let Some(c) = self.route_cap {
            params.route_cap = c;
        }
        params
    }

    /// Backend for an index of `windows` windows.
    #[must_use]
    pub fn backend(&self, windows: usize) -> Backend {
        self.backend.unwrap_or_else(|| choose_backend(windows))
    }

    /// Whether any override is active (logged with each pass).
    #[must_use]
    pub fn is_active(&self) -> bool {
        *self != Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spin_only_accepts_binary_overrides() {
        assert_eq!(EvalOverrides::parse("sessions=1").spin, None);
        assert_eq!(EvalOverrides::parse("spin=2,spin=true").spin, None);
        assert_eq!(
            EvalOverrides::parse("sessions=1, spin = 0").spin,
            Some(false)
        );
        assert_eq!(EvalOverrides::parse("spin=1").spin, Some(true));
    }

    #[test]
    fn split_decode_threads_only_accepts_evaluation_range() {
        for invalid in ["0", "9", "-1", "two"] {
            assert_eq!(
                EvalOverrides::parse(&format!("split_decode_threads={invalid}"))
                    .split_decode_threads,
                None
            );
        }
        assert_eq!(
            EvalOverrides::parse("split_decode_threads=1").split_decode_threads,
            Some(1)
        );
        assert_eq!(
            EvalOverrides::parse("split_decode_threads=8").split_decode_threads,
            Some(8)
        );
    }

    #[test]
    fn parses_every_key_and_ignores_bad_ones() {
        let o = EvalOverrides::parse(
            "backend=ivf, threshold=0.6,top_k=50,route_cap=9,sessions=3,intra_threads=1,split_decode_threads=4,bogus=1,top_k",
        );
        assert_eq!(o.backend, Some(Backend::Ivf));
        assert_eq!(o.threshold, Some(0.6));
        assert_eq!(o.per_file_top_k, Some(50));
        assert_eq!(o.route_cap, Some(9));
        assert_eq!((o.sessions, o.intra_threads), (Some(3), Some(1)));
        assert_eq!(o.split_decode_threads, Some(4));
        assert!(o.is_active());
        let p = o.level1_params(10);
        assert_eq!((p.per_file_top_k, p.route_cap), (50, 9));
        assert_eq!(o.backend(1), Backend::Ivf);
        // Removed backends are no longer accepted.
        assert_eq!(EvalOverrides::parse("backend=hnsw").backend, None);

        let auto = EvalOverrides::parse("backend=auto,sessions=0,threshold=nan");
        assert!(!auto.is_active());
        assert_eq!(auto.backend(1), choose_backend(1));
        assert_eq!(auto.level1_params(10), Level1Params::for_library(10));
    }
}
