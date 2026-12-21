use std::sync::{Mutex, OnceLock};

use dupesift_ipc::protocol::{LogFilterLevel, LogFilterStatus, LogLevel};
use tracing_subscriber::filter::Directive;
use tracing_subscriber::{EnvFilter, Registry, reload};

static GLOBAL_CONTROL: OnceLock<LogControl> = OnceLock::new();

#[must_use]
const fn level_directive(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Error => "error",
        LogLevel::Warn => "warn",
        LogLevel::Info => "info",
        LogLevel::Debug => "debug",
        LogLevel::Trace => "trace",
    }
}

fn parse_bare_level(token: &str) -> Option<LogLevel> {
    use tracing_subscriber::filter::LevelFilter;
    let level = token.parse::<LevelFilter>().ok()?;
    if level == LevelFilter::ERROR {
        Some(LogLevel::Error)
    } else if level == LevelFilter::WARN {
        Some(LogLevel::Warn)
    } else if level == LevelFilter::INFO {
        Some(LogLevel::Info)
    } else if level == LevelFilter::DEBUG {
        Some(LogLevel::Debug)
    } else if level == LevelFilter::TRACE {
        Some(LogLevel::Trace)
    } else {
        None
    }
}

/// Splits a `RUST_LOG` string on top-level commas while preserving commas inside
/// bracketed spans (`[...]`), field braces (`{...}`), and quoted strings (`"..."`).
/// Returns `None` on unbalanced delimiters or unterminated quotes/escapes.
fn split_directives(raw: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    let mut start = 0usize;

    for (idx, ch) in raw.char_indices() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            }
            continue;
        }
        match ch {
            '"' => in_quotes = true,
            '[' => bracket_depth += 1,
            ']' => {
                if bracket_depth == 0 {
                    return None;
                }
                bracket_depth -= 1;
            }
            '{' => brace_depth += 1,
            '}' => {
                if brace_depth == 0 {
                    return None;
                }
                brace_depth -= 1;
            }
            ',' if bracket_depth == 0 && brace_depth == 0 => {
                let token = raw[start..idx].trim();
                if !token.is_empty() {
                    parts.push(token);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }

    if bracket_depth != 0 || brace_depth != 0 || in_quotes || escaped {
        return None;
    }

    let tail = raw[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    Some(parts)
}

/// Parsed operator `RUST_LOG` configuration split into its optional bare default
/// directive and all target/span/field directives that must be preserved across
/// default-level changes.
#[derive(Debug, Clone)]
pub struct ParsedEnvFilter {
    env_default_level: Option<LogLevel>,
    env_default_off: bool,
    operator_directives: Vec<Directive>,
    env_invalid: bool,
}

impl ParsedEnvFilter {
    /// Parses a raw `RUST_LOG` string once without retaining the raw text.
    /// Invalid syntax marks `env_invalid = true` and falls back to an empty filter
    /// so caller code can warn without echoing raw environment values.
    #[must_use]
    pub fn parse(raw: Option<&str>) -> Self {
        let Some(raw) = raw else {
            return Self::empty(false);
        };
        if raw.trim().is_empty() {
            return Self::empty(false);
        }
        let Some(tokens) = split_directives(raw) else {
            return Self::empty(true);
        };

        let mut env_default_level = None;
        let mut env_default_off = false;
        let mut operator_directives = Vec::new();

        for token in tokens {
            if let Some(level) = parse_bare_level(token) {
                env_default_level = Some(level);
                env_default_off = false;
            } else if token
                .parse::<tracing_subscriber::filter::LevelFilter>()
                .is_ok_and(|level| level == tracing_subscriber::filter::LevelFilter::OFF)
            {
                env_default_level = None;
                env_default_off = true;
            } else if let Ok(directive) = token.parse::<Directive>() {
                operator_directives.push(directive);
            } else {
                return Self::empty(true);
            }
        }

        Self {
            env_default_level,
            env_default_off,
            operator_directives,
            env_invalid: false,
        }
    }

    #[must_use]
    const fn empty(env_invalid: bool) -> Self {
        Self {
            env_default_level: None,
            env_default_off: false,
            operator_directives: Vec::new(),
            env_invalid,
        }
    }

    #[must_use]
    pub const fn env_invalid(&self) -> bool {
        self.env_invalid
    }

    #[must_use]
    pub const fn env_default_level(&self) -> Option<LogLevel> {
        self.env_default_level
    }

    #[must_use]
    pub fn has_operator_directives(&self) -> bool {
        !self.operator_directives.is_empty()
    }

    /// Resolves effective default level: saved UI level > `RUST_LOG` default > `Info`.
    #[must_use]
    pub fn resolve_default_level(&self, saved_level: Option<LogLevel>) -> LogLevel {
        saved_level
            .or(self.env_default_level)
            .unwrap_or(LogLevel::Info)
    }

    fn effective_level(&self, saved_level: Option<LogLevel>) -> LogFilterLevel {
        if saved_level.is_none() && self.env_default_off {
            LogFilterLevel::Off
        } else {
            self.resolve_default_level(saved_level).into()
        }
    }

    /// Builds a fresh `EnvFilter` combining the effective default directive with all
    /// preserved operator target/span/field directives (never accumulating old defaults).
    #[must_use]
    pub fn build_filter(&self, saved_level: Option<LogLevel>) -> EnvFilter {
        let mut filter = match saved_level {
            Some(level) => EnvFilter::new(level_directive(level)),
            None if self.env_default_off => EnvFilter::new("off"),
            None => EnvFilter::new(level_directive(
                self.env_default_level.unwrap_or(LogLevel::Info),
            )),
        };
        for directive in &self.operator_directives {
            filter = filter.add_directive(directive.clone());
        }
        filter
    }

    #[must_use]
    pub fn status(&self, active_default: LogFilterLevel) -> LogFilterStatus {
        LogFilterStatus {
            default_level: active_default,
            env_default_level: if self.env_default_off {
                Some(LogFilterLevel::Off)
            } else {
                self.env_default_level.map(Into::into)
            },
            has_operator_directives: !self.operator_directives.is_empty(),
        }
    }
}

/// Owns the subscriber reload handle alongside the parsed operator directives so
/// startup and runtime updates share one assembly path.
pub struct LogControl {
    handle: reload::Handle<EnvFilter, Registry>,
    parsed_env: ParsedEnvFilter,
    active_default: Mutex<LogFilterLevel>,
}

impl LogControl {
    #[must_use]
    pub fn new(parsed_env: ParsedEnvFilter) -> (reload::Layer<EnvFilter, Registry>, Self) {
        let initial_default = parsed_env.effective_level(None);
        let initial_filter = parsed_env.build_filter(None);
        let (layer, handle) = reload::Layer::new(initial_filter);
        let control = Self {
            handle,
            parsed_env,
            active_default: Mutex::new(initial_default),
        };
        (layer, control)
    }

    pub fn apply_saved_level(&self, saved_level: Option<LogLevel>) -> Result<(), String> {
        let effective = self.parsed_env.effective_level(saved_level);
        let filter = self.parsed_env.build_filter(saved_level);
        let mut active = self
            .active_default
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.handle.reload(filter).map_err(|err| err.to_string())?;
        *active = effective;
        Ok(())
    }

    #[must_use]
    pub fn needs_reload(&self, saved_level: Option<LogLevel>) -> bool {
        self.status().default_level != self.parsed_env.effective_level(saved_level)
    }

    #[must_use]
    pub fn status(&self) -> LogFilterStatus {
        let active = *self
            .active_default
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.parsed_env.status(active)
    }

    #[must_use]
    pub const fn env_invalid(&self) -> bool {
        self.parsed_env.env_invalid()
    }
}

pub fn install_control(control: LogControl) {
    let _ = GLOBAL_CONTROL.set(control);
}

#[must_use]
pub fn current_status() -> LogFilterStatus {
    GLOBAL_CONTROL
        .get()
        .map_or_else(LogFilterStatus::default, LogControl::status)
}

pub fn apply_saved_level(saved_level: Option<LogLevel>) -> Result<(), String> {
    let control = GLOBAL_CONTROL
        .get()
        .ok_or_else(|| "log-level reload handle is not installed".to_owned())?;
    control.apply_saved_level(saved_level)
}

#[must_use]
pub fn needs_reload(saved_level: Option<LogLevel>) -> bool {
    GLOBAL_CONTROL
        .get()
        .is_some_and(|control| control.needs_reload(saved_level))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::prelude::*;

    #[test]
    fn numeric_bare_defaults_do_not_override_saved_levels() {
        for (raw, expected) in [("2", Some(LogLevel::Warn)), ("0", None), ("off", None)] {
            let parsed = ParsedEnvFilter::parse(Some(raw));
            assert_eq!(parsed.env_default_level(), expected, "{raw}");
            assert!(!parsed.has_operator_directives(), "{raw} is a bare level");
            assert_eq!(
                parsed.build_filter(Some(LogLevel::Debug)).to_string(),
                "debug",
                "{raw}"
            );
            if expected.is_none() {
                let (_, control) = LogControl::new(parsed);
                assert_eq!(
                    serde_json::to_value(control.status()).unwrap()["default_level"],
                    "off"
                );
            }
        }
    }

    #[test]
    fn every_level_maps_to_a_valid_filter_directive() {
        for level in [
            LogLevel::Error,
            LogLevel::Warn,
            LogLevel::Info,
            LogLevel::Debug,
            LogLevel::Trace,
        ] {
            let directive = level_directive(level);
            assert!(
                EnvFilter::try_new(directive).is_ok(),
                "directive {directive:?} for {level:?} must be a valid EnvFilter"
            );
        }
    }

    #[test]
    fn apply_saved_level_without_handle_errors_gracefully() {
        assert!(apply_saved_level(Some(LogLevel::Debug)).is_err());
    }

    #[test]
    fn parsed_env_preserves_target_directives_when_default_changes() {
        let parsed =
            ParsedEnvFilter::parse(Some("info,dupesift_matcher=warn,dupesift_daemon=trace"));
        assert!(!parsed.env_invalid());
        assert_eq!(parsed.env_default_level(), Some(LogLevel::Info));
        assert!(parsed.has_operator_directives());

        let (layer, control) = LogControl::new(parsed);
        let subscriber = tracing_subscriber::registry().with(layer);
        dupesift_core::tracing_init::with_test_subscriber(subscriber, || {
            assert!(tracing::enabled!(target: "general_mod", tracing::Level::INFO));
            assert!(!tracing::enabled!(target: "general_mod", tracing::Level::DEBUG));
            assert!(!tracing::enabled!(target: "dupesift_matcher", tracing::Level::INFO));
            assert!(tracing::enabled!(target: "dupesift_matcher", tracing::Level::WARN));
            assert!(tracing::enabled!(target: "dupesift_daemon", tracing::Level::TRACE));

            control
                .apply_saved_level(Some(LogLevel::Debug))
                .expect("reload to debug");
            assert_eq!(
                control.status(),
                LogFilterStatus {
                    default_level: LogLevel::Debug.into(),
                    env_default_level: Some(LogLevel::Info.into()),
                    has_operator_directives: true,
                }
            );
            assert!(tracing::enabled!(target: "general_mod", tracing::Level::DEBUG));
            assert!(!tracing::enabled!(target: "general_mod", tracing::Level::TRACE));
            assert!(!tracing::enabled!(target: "dupesift_matcher", tracing::Level::INFO));
            assert!(!tracing::enabled!(target: "dupesift_matcher", tracing::Level::DEBUG));
            assert!(tracing::enabled!(target: "dupesift_matcher", tracing::Level::WARN));
            assert!(tracing::enabled!(target: "dupesift_daemon", tracing::Level::TRACE));

            // Repeated changes must not accumulate previous defaults or lose operator directives.
            control
                .apply_saved_level(Some(LogLevel::Error))
                .expect("reload to error");
            control
                .apply_saved_level(Some(LogLevel::Trace))
                .expect("reload to trace");
            control
                .apply_saved_level(Some(LogLevel::Warn))
                .expect("reload to warn");
            assert!(!tracing::enabled!(target: "general_mod", tracing::Level::INFO));
            assert!(tracing::enabled!(target: "general_mod", tracing::Level::WARN));
            assert!(!tracing::enabled!(target: "dupesift_matcher", tracing::Level::INFO));
            assert!(tracing::enabled!(target: "dupesift_daemon", tracing::Level::TRACE));
        });
    }

    #[test]
    fn target_only_empty_and_invalid_env_behave_deterministically() {
        let target_only = ParsedEnvFilter::parse(Some("dupesift_matcher=warn"));
        assert!(!target_only.env_invalid());
        assert_eq!(target_only.env_default_level(), None);
        assert!(target_only.has_operator_directives());
        assert_eq!(target_only.resolve_default_level(None), LogLevel::Info);
        assert_eq!(
            target_only.resolve_default_level(Some(LogLevel::Debug)),
            LogLevel::Debug
        );

        let empty = ParsedEnvFilter::parse(Some("   "));
        assert!(!empty.env_invalid());
        assert_eq!(empty.env_default_level(), None);
        assert!(!empty.has_operator_directives());
        assert_eq!(empty.resolve_default_level(None), LogLevel::Info);

        let invalid = ParsedEnvFilter::parse(Some("dupesift_matcher[unclosed=debug"));
        assert!(invalid.env_invalid());
        assert_eq!(invalid.env_default_level(), None);
        assert!(!invalid.has_operator_directives());
        assert_eq!(
            invalid.resolve_default_level(Some(LogLevel::Warn)),
            LogLevel::Warn
        );
        assert_eq!(invalid.resolve_default_level(None), LogLevel::Info);
    }

    #[test]
    fn precedence_prefers_saved_ui_level_over_env_default_over_info() {
        let parsed = ParsedEnvFilter::parse(Some("debug,dupesift_matcher=error"));
        assert_eq!(parsed.resolve_default_level(None), LogLevel::Debug);
        assert_eq!(
            parsed.resolve_default_level(Some(LogLevel::Warn)),
            LogLevel::Warn
        );
        assert_eq!(
            parsed.resolve_default_level(Some(LogLevel::Info)),
            LogLevel::Info
        );

        let no_env = ParsedEnvFilter::parse(None);
        assert_eq!(no_env.resolve_default_level(None), LogLevel::Info);
        assert_eq!(
            no_env.resolve_default_level(Some(LogLevel::Trace)),
            LogLevel::Trace
        );
    }

    #[test]
    fn span_and_field_directives_with_embedded_commas_are_preserved() {
        let raw = "info,dupesift_daemon[req{tag=alpha,id=7}]=trace,dupesift_matcher=error";
        let parsed = ParsedEnvFilter::parse(Some(raw));
        assert!(!parsed.env_invalid());
        assert_eq!(parsed.env_default_level(), Some(LogLevel::Info));
        assert!(parsed.has_operator_directives());

        let (layer, control) = LogControl::new(parsed);
        let subscriber = tracing_subscriber::registry().with(layer);
        dupesift_core::tracing_init::with_test_subscriber(subscriber, || {
            control
                .apply_saved_level(Some(LogLevel::Warn))
                .expect("reload to warn");
            assert!(!tracing::enabled!(target: "general_mod", tracing::Level::INFO));
            assert!(!tracing::enabled!(target: "dupesift_matcher", tracing::Level::WARN));

            let matching_span = tracing::info_span!(
                target: "dupesift_daemon",
                "req",
                tag = "alpha",
                id = 7
            );
            let _entered = matching_span.enter();
            assert!(
                tracing::enabled!(target: "dupesift_daemon", tracing::Level::TRACE),
                "span/field directive with commas must survive default-level reload"
            );
        });
    }

    #[test]
    fn build_filter_does_not_accumulate_default_directives_across_reloads() {
        let parsed = ParsedEnvFilter::parse(Some("info,dupesift_matcher=warn"));
        let first = parsed.build_filter(Some(LogLevel::Debug)).to_string();
        let second = parsed.build_filter(Some(LogLevel::Error)).to_string();
        let third = parsed.build_filter(Some(LogLevel::Debug)).to_string();
        assert_eq!(first, third);
        assert_ne!(first, second);
        assert!(second.contains("dupesift_matcher=warn"));
        assert!(!second.contains("debug"));
    }
}
