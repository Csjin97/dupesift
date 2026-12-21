use std::path::PathBuf;

/// 런타임 웹 서버 및 백그라운드 엔진 설정
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub api_token: Option<String>,
    pub db_path: PathBuf,
    /// `DUPESIFT_DB`, the location saved in the UI, or the default; the UI hides its picker for env.
    pub db_path_source: dupesift_daemon::settings::DbPathSource,
    pub env_media_dir: Option<PathBuf>,
    pub should_open_browser: bool,
    pub show_tray: bool,
    pub trusted_proxies: Option<String>,
}

impl ServerConfig {
    /// 환경 변수 및 시스템 기본값으로부터 서버 설정을 구성합니다.
    #[must_use]
    pub fn from_env() -> Self {
        let port = std::env::var("DUPESIFT_PORT")
            .ok()
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(dupesift_ipc::DEFAULT_HTTP_PORT);

        let host = std::env::var("DUPESIFT_HOST").unwrap_or_else(|_| "127.0.0.1".to_owned());

        let api_token = dupesift_ipc::api_token_from_env();

        let (db_path, db_path_source) = dupesift_daemon::settings::db_path_with_source();

        let env_media_dir = dupesift_daemon::settings::media_dir_env();

        let headless = std::env::var_os("DUPESIFT_HEADLESS").is_some();
        let should_open_browser = !headless && std::env::var_os("DUPESIFT_NO_BROWSER").is_none();
        let show_tray = !headless && std::env::var_os("DUPESIFT_NO_TRAY").is_none();
        let trusted_proxies = std::env::var("DUPESIFT_TRUSTED_PROXIES").ok();

        Self {
            host,
            port,
            api_token,
            db_path,
            db_path_source,
            env_media_dir,
            should_open_browser,
            show_tray,
            trusted_proxies,
        }
    }

    /// 호스트 주소가 루프백(`localhost`, `127.x.x.x`, `::1`)인지 판별합니다.
    #[must_use]
    pub fn is_loopback(&self) -> bool {
        let trimmed = self.host.trim();
        if trimmed.eq_ignore_ascii_case("localhost") {
            return true;
        }
        if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
            return ip.is_loopback();
        }
        false
    }

    /// 비루프백 바인딩 시 인증 토큰 필수 등 보안 제약 사항을 검증합니다.
    pub fn validate(&self) -> std::result::Result<(), String> {
        crate::auth::TrustedProxies::from_environment(self.trusted_proxies.as_deref())?;
        if !self.is_loopback() && self.api_token.as_ref().is_none_or(|t| t.trim().is_empty()) {
            return Err(format!(
                "Binding to non-loopback address '{}' requires DUPESIFT_API_TOKEN to be configured for security. \
                Please set DUPESIFT_API_TOKEN or bind to 127.0.0.1.",
                self.host
            ));
        }
        Ok(())
    }

    /// 클라이언트에 표시할 브라우저 접속 주소를 반환합니다.
    #[must_use]
    pub fn display_url(&self) -> String {
        let trimmed = self.host.trim();
        let display_host = if trimmed == "0.0.0.0" || trimmed == "::" || trimmed == "[::]" {
            "localhost".to_owned()
        } else if trimmed.contains(':') && !trimmed.starts_with('[') {
            format!("[{trimmed}]")
        } else {
            trimmed.to_owned()
        };
        format!("http://{display_host}:{}/", self.port)
    }

    /// TCP 소켓 바인드 주소 문자열을 반환합니다.
    #[must_use]
    pub fn bind_addr(&self) -> String {
        let trimmed = self.host.trim();
        if trimmed.contains(':') && !trimmed.starts_with('[') {
            format!("[{}]:{}", trimmed, self.port)
        } else {
            format!("{}:{}", trimmed, self.port)
        }
    }

    /// 미디어 라이브러리 기본 탐색 경로(Media Library Path)를 반환합니다.
    /// `DUPESIFT_MEDIA_DIR` 환경 변수가 설정되어 있으면 최우선으로 사용하고,
    /// 없으면 /media 디렉터리가 존재하는 경우 /media를,
    /// 그 외에는 시스템 루트 디렉터리를 반환합니다.
    #[must_use]
    pub fn base_media_dir(&self) -> PathBuf {
        if let Some(ref p) = self.env_media_dir {
            return p.clone();
        }
        let default_media = PathBuf::from("/media");
        if default_media.is_dir() {
            default_media
        } else {
            #[cfg(windows)]
            {
                PathBuf::from("C:\\")
            }
            #[cfg(not(windows))]
            {
                PathBuf::from("/")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_env_and_fresh_directory() {
        // Child processes isolate environment changes from the parallel test harness.
        if let Ok(mode) = std::env::var("DUPESIFT_TEST_NAMESPACE_MODE") {
            let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
            let config = ServerConfig::from_env();
            if mode == "old" {
                assert_eq!(config.host, "127.0.0.1");
                assert_eq!(config.port, dupesift_ipc::DEFAULT_HTTP_PORT);
                assert!(config.api_token.is_none());
                assert!(config.env_media_dir.is_none());
                assert!(config.should_open_browser);
                assert_eq!(config.db_path, root.join("dupesift/dupesift.db"));
            } else {
                assert_eq!(config.host, "0.0.0.0");
                assert_eq!(config.port, 18081);
                assert_eq!(config.api_token.as_deref(), Some("new-token"));
                assert_eq!(config.env_media_dir, Some(root.join("media")));
                assert!(!config.should_open_browser);
                assert_eq!(config.db_path, root.join("custom/new.db"));
                assert_eq!(dupesift_daemon::settings::data_dir(), root.join("custom"));
            }
            std::fs::create_dir_all(config.db_path.parent().unwrap()).unwrap();
            dupesift_db::open_file(&config.db_path).unwrap();
            return;
        }
        for mode in ["old", "new"] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let old = root.join("vidcull");
            std::fs::create_dir(&old).unwrap();
            for file in ["vidcull.db", "vidcull.db-wal", "vidcull.db-shm", "settings"] {
                std::fs::write(old.join(file), b"untouched synthetic old data").unwrap();
            }
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "config::tests::namespace_env_and_fresh_directory",
                    "--nocapture",
                ])
                .env("DUPESIFT_TEST_NAMESPACE_MODE", mode)
                .env("LOCALAPPDATA", root);
            for key in [
                "HOST",
                "PORT",
                "API_TOKEN",
                "DATA_DIR",
                "DB",
                "MEDIA_DIR",
                "SCAN_DIR",
                "NO_BROWSER",
                "HEADLESS",
            ] {
                child.env_remove(format!("DUPESIFT_{key}"));
                child.env(format!("VIDCULL_{key}"), "ignored-old-value");
            }
            child
                .env("VIDCULL_DATA_DIR", &old)
                .env("VIDCULL_DB", old.join("vidcull.db"));
            if mode == "new" {
                child
                    .env("DUPESIFT_HOST", "0.0.0.0")
                    .env("DUPESIFT_PORT", "18081")
                    .env("DUPESIFT_API_TOKEN", "new-token")
                    .env("DUPESIFT_DATA_DIR", root.join("custom"))
                    .env("DUPESIFT_DB", root.join("custom/new.db"))
                    .env("DUPESIFT_MEDIA_DIR", root.join("media"))
                    .env("DUPESIFT_HEADLESS", "1");
            }
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            for file in ["vidcull.db", "vidcull.db-wal", "vidcull.db-shm", "settings"] {
                assert_eq!(
                    std::fs::read(old.join(file)).unwrap(),
                    b"untouched synthetic old data"
                );
            }
            assert_eq!(std::fs::read_dir(old).unwrap().count(), 4);
            assert!(
                root.join(if mode == "old" {
                    "dupesift/dupesift.db"
                } else {
                    "custom/new.db"
                })
                .is_file()
            );
        }
    }

    #[test]
    fn test_is_loopback() {
        let make_cfg = |h: &str| ServerConfig {
            host: h.to_owned(),
            port: 8080,
            api_token: None,
            db_path: PathBuf::from("test.db"),
            db_path_source: dupesift_daemon::settings::DbPathSource::Default,
            env_media_dir: None,
            should_open_browser: false,
            show_tray: false,
            trusted_proxies: None,
        };

        assert!(make_cfg("127.0.0.1").is_loopback());
        assert!(make_cfg("127.0.0.2").is_loopback());
        assert!(make_cfg("localhost").is_loopback());
        assert!(make_cfg("::1").is_loopback());

        assert!(!make_cfg("0.0.0.0").is_loopback());
        assert!(!make_cfg("::").is_loopback());
        assert!(!make_cfg("192.168.1.10").is_loopback());
        assert!(!make_cfg("10.0.0.5").is_loopback());
    }

    #[test]
    fn test_validate_non_loopback_requires_token() {
        let mut cfg = ServerConfig {
            host: "0.0.0.0".to_owned(),
            port: 8080,
            api_token: None,
            db_path: PathBuf::from("test.db"),
            db_path_source: dupesift_daemon::settings::DbPathSource::Default,
            env_media_dir: None,
            should_open_browser: false,
            show_tray: false,
            trusted_proxies: None,
        };

        assert!(cfg.validate().is_err());

        cfg.api_token = Some(String::new());
        assert!(cfg.validate().is_err());

        cfg.api_token = Some("   ".to_owned());
        assert!(cfg.validate().is_err());

        cfg.api_token = Some("super_secret_token".to_owned());
        assert!(cfg.validate().is_ok());

        cfg.host = "127.0.0.1".to_owned();
        cfg.api_token = None;
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn test_display_url_0_0_0_0_uses_localhost() {
        let cfg = ServerConfig {
            host: "0.0.0.0".to_owned(),
            port: 8080,
            api_token: None,
            db_path: PathBuf::from("test.db"),
            db_path_source: dupesift_daemon::settings::DbPathSource::Default,
            env_media_dir: None,
            should_open_browser: true,
            show_tray: false,
            trusted_proxies: None,
        };
        assert_eq!(cfg.display_url(), "http://localhost:8080/");
        assert_eq!(cfg.bind_addr(), "0.0.0.0:8080");
    }

    #[test]
    fn test_display_url_custom_host() {
        let cfg = ServerConfig {
            host: "192.168.1.100".to_owned(),
            port: 9000,
            api_token: Some("token123".to_owned()),
            db_path: PathBuf::from("test.db"),
            db_path_source: dupesift_daemon::settings::DbPathSource::Default,
            env_media_dir: None,
            should_open_browser: true,
            show_tray: false,
            trusted_proxies: None,
        };
        assert_eq!(cfg.display_url(), "http://192.168.1.100:9000/");
        assert_eq!(cfg.bind_addr(), "192.168.1.100:9000");
    }

    #[test]
    fn test_ipv6_display_url_and_bind_addr() {
        let mut cfg = ServerConfig {
            host: "::1".to_owned(),
            port: 8080,
            api_token: None,
            db_path: PathBuf::from("test.db"),
            db_path_source: dupesift_daemon::settings::DbPathSource::Default,
            env_media_dir: None,
            should_open_browser: true,
            show_tray: false,
            trusted_proxies: None,
        };
        assert_eq!(cfg.display_url(), "http://[::1]:8080/");
        assert_eq!(cfg.bind_addr(), "[::1]:8080");

        cfg.host = "::".to_owned();
        assert_eq!(cfg.display_url(), "http://localhost:8080/");
        assert_eq!(cfg.bind_addr(), "[::]:8080");

        cfg.host = "[::1]".to_owned();
        assert_eq!(cfg.display_url(), "http://[::1]:8080/");
        assert_eq!(cfg.bind_addr(), "[::1]:8080");
    }

    #[test]
    fn test_base_media_dir_env_precedence() {
        let mut cfg = ServerConfig {
            host: "127.0.0.1".to_owned(),
            port: 8080,
            api_token: None,
            db_path: PathBuf::from("test.db"),
            db_path_source: dupesift_daemon::settings::DbPathSource::Default,
            env_media_dir: Some(PathBuf::from("/custom/media/path")),
            should_open_browser: false,
            show_tray: false,
            trusted_proxies: None,
        };
        assert_eq!(cfg.base_media_dir(), PathBuf::from("/custom/media/path"));

        cfg.env_media_dir = None;
        let fallback = cfg.base_media_dir();
        assert!(!fallback.as_os_str().is_empty());
    }
}
