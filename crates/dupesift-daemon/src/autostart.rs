pub use imp::Autostart;

impl Autostart {
    pub fn sync(&self, enabled: bool, name: &str, command: &str) -> dupesift_core::Result<()> {
        if enabled {
            self.enable(name, command)
        } else {
            self.disable(name)
        }
    }

    /// 실행 파일 경로를 이 OS의 자동 시작 항목에 넣을 명령으로 바꾼다. Windows `Run` 값과 freedesktop
    /// `Exec`는 명령줄이라 인용해야 한다(인용 없는 `C:\Program Files\...`는 `C:\Program`에서 잘려
    /// 다른 실행 파일을 찾는다). macOS `ProgramArguments`는 인자 배열이라 경로를 그대로 두고, XML
    /// 이스케이프는 항목을 쓸 때 한다.
    #[must_use]
    pub fn command_for_executable(exe: &std::path::Path) -> String {
        let path = exe.to_string_lossy();
        #[cfg(windows)]
        {
            // Windows 경로에는 `"`가 들어갈 수 없어 감싸기만 하면 된다.
            format!("\"{path}\"")
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            desktop_exec_quote(&path)
        }
        #[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
        {
            path.into_owned()
        }
    }
}

/// freedesktop Desktop Entry `Exec`의 인자 하나로 인용한다. 인용 안에서는 `"`·`` ` ``·`$`·`\`를
/// 역슬래시로 이스케이프하고, 문자열 값 규칙이 먼저 적용되므로 역슬래시는 네 개가 된다. `%`는 필드 코드라 `%%`.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn desktop_exec_quote(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    for ch in arg.chars() {
        match ch {
            '"' | '`' | '$' => {
                out.push('\\');
                out.push(ch);
            }
            '\\' => out.push_str(r"\\\\"),
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// plist `<string>` 값에 넣을 XML 텍스트 이스케이프.
#[cfg(any(test, target_os = "macos"))]
fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(windows)]
mod imp {
    use std::io;

    use dupesift_core::{Error, Result};
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};

    const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    pub struct Autostart {
        subkey: String,
    }

    impl Autostart {
        #[must_use]
        pub fn system() -> Self {
            Self {
                subkey: RUN_SUBKEY.to_owned(),
            }
        }

        #[cfg(test)]
        #[must_use]
        pub fn at_registry_subkey(subkey: impl Into<String>) -> Self {
            Self {
                subkey: subkey.into(),
            }
        }

        pub fn enable(&self, name: &str, command: &str) -> Result<()> {
            let hkcu = RegKey::predef(HKEY_CURRENT_USER);
            let (key, _) = hkcu.create_subkey(&self.subkey).map_err(Error::Io)?;
            key.set_value(name, &command.to_owned())
                .map_err(Error::Io)?;
            Ok(())
        }

        pub fn disable(&self, name: &str) -> Result<()> {
            let hkcu = RegKey::predef(HKEY_CURRENT_USER);
            let key = match hkcu.open_subkey_with_flags(&self.subkey, KEY_READ | KEY_WRITE) {
                Ok(key) => key,
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(err) => return Err(Error::Io(err)),
            };
            match key.delete_value(name) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(Error::Io(err)),
            }
        }

        pub fn is_enabled(&self, name: &str) -> Result<bool> {
            let hkcu = RegKey::predef(HKEY_CURRENT_USER);
            let key = match hkcu.open_subkey(&self.subkey) {
                Ok(key) => key,
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(err) => return Err(Error::Io(err)),
            };
            match key.get_value::<String, _>(name) {
                Ok(_) => Ok(true),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(err) => Err(Error::Io(err)),
            }
        }
    }
}

#[cfg(all(unix, not(windows)))]
mod imp {
    use std::fs;
    #[cfg(test)]
    use std::path::Path;
    use std::path::PathBuf;

    use dupesift_core::{Error, Result};

    pub struct Autostart {
        dir: PathBuf,
    }

    impl Autostart {
        #[must_use]
        pub fn system() -> Self {
            Self { dir: default_dir() }
        }

        #[cfg(test)]
        #[must_use]
        pub fn at_dir(dir: impl Into<PathBuf>) -> Self {
            Self { dir: dir.into() }
        }

        fn entry_path(&self, name: &str) -> PathBuf {
            self.dir.join(format!("{name}.{ENTRY_EXT}"))
        }

        pub fn enable(&self, name: &str, command: &str) -> Result<()> {
            fs::create_dir_all(&self.dir).map_err(Error::Io)?;
            fs::write(self.entry_path(name), entry_contents(name, command)).map_err(Error::Io)?;
            Ok(())
        }

        pub fn disable(&self, name: &str) -> Result<()> {
            match fs::remove_file(self.entry_path(name)) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(Error::Io(err)),
            }
        }

        pub fn is_enabled(&self, name: &str) -> Result<bool> {
            Ok(self.entry_path(name).is_file())
        }
    }

    #[cfg(target_os = "macos")]
    const ENTRY_EXT: &str = "plist";
    #[cfg(not(target_os = "macos"))]
    const ENTRY_EXT: &str = "desktop";

    fn default_dir() -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            home().join("Library").join("LaunchAgents")
        }
        #[cfg(not(target_os = "macos"))]
        {
            std::env::var_os("XDG_CONFIG_HOME")
                .map_or_else(|| home().join(".config"), PathBuf::from)
                .join("autostart")
        }
    }

    fn home() -> PathBuf {
        std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from)
    }

    #[cfg(target_os = "macos")]
    fn entry_contents(name: &str, command: &str) -> String {
        let name = super::xml_escape(name);
        let command = super::xml_escape(command);
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n\
             <dict>\n\
             \t<key>Label</key>\n\t<string>{name}</string>\n\
             \t<key>ProgramArguments</key>\n\t<array>\n\t\t<string>{command}</string>\n\t</array>\n\
             \t<key>RunAtLoad</key>\n\t<true/>\n\
             </dict>\n\
             </plist>\n"
        )
    }

    #[cfg(not(target_os = "macos"))]
    fn entry_contents(name: &str, command: &str) -> String {
        format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name={name}\n\
             Exec={command}\n\
             X-GNOME-Autostart-enabled=true\n"
        )
    }

    #[cfg(test)]
    pub(super) fn read_command(path: &Path) -> Option<String> {
        let text = fs::read_to_string(path).ok()?;
        #[cfg(target_os = "macos")]
        {
            let after = text.split("<array>").nth(1)?;
            let inner = after.split("<string>").nth(1)?;
            Some(inner.split("</string>").next()?.to_owned())
        }
        #[cfg(not(target_os = "macos"))]
        {
            text.lines()
                .find_map(|line| line.strip_prefix("Exec="))
                .map(str::to_owned)
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod imp {
    use dupesift_core::Result;

    pub struct Autostart;

    impl Autostart {
        #[must_use]
        pub fn system() -> Self {
            Self
        }

        pub fn enable(&self, _name: &str, _command: &str) -> Result<()> {
            Ok(())
        }

        pub fn disable(&self, _name: &str) -> Result<()> {
            Ok(())
        }

        pub fn is_enabled(&self, _name: &str) -> Result<bool> {
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "dupesift";

    /// 서버는 자기 실행 파일 경로를 그대로 넘겼다. 공백이 든 경로가 인용 없이 Run 값·Exec에 들어가
    /// 로그인 시 `C:\Program` 같은 앞부분만 실행 대상으로 해석됐다.
    #[test]
    fn executable_command_is_quoted_for_the_platform_command_line() {
        #[cfg(windows)]
        assert_eq!(
            Autostart::command_for_executable(std::path::Path::new(
                r"C:\Program Files\dupesift\dupesift-server.exe"
            )),
            r#""C:\Program Files\dupesift\dupesift-server.exe""#
        );
        #[cfg(all(unix, not(target_os = "macos")))]
        assert_eq!(
            Autostart::command_for_executable(std::path::Path::new("/opt/my apps/dupesift-server")),
            "\"/opt/my apps/dupesift-server\""
        );
        assert_eq!(
            desktop_exec_quote(r#"/opt/a b/100%/$x`"\y"#),
            r#""/opt/a b/100%%/\$x\`\"\\\\y""#
        );
        assert_eq!(xml_escape("/A&B/<x>"), "/A&amp;B/&lt;x&gt;");
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use std::sync::atomic::{AtomicU32, Ordering};
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;

        struct TempKey {
            root: String,
            full: String,
        }

        impl TempKey {
            fn new() -> Self {
                static N: AtomicU32 = AtomicU32::new(0);
                let n = N.fetch_add(1, Ordering::Relaxed);
                let pid = std::process::id();
                let root = format!(r"Software\dupesift-test-{pid}-{n}");
                Self {
                    full: format!(r"{root}\Run"),
                    root,
                }
            }
        }

        impl Drop for TempKey {
            fn drop(&mut self) {
                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                let _ = hkcu.delete_subkey_all(&self.root);
            }
        }

        #[test]
        #[cfg_attr(
            not(feature = "os-tests"),
            ignore = "실제 HKCU 레지스트리에 쓴다(--features os-tests)"
        )]
        fn enable_then_query_then_disable_round_trips() {
            let key = TempKey::new();
            let auto = Autostart::at_registry_subkey(key.full.clone());

            assert!(!auto.is_enabled(APP).expect("query empty"));

            auto.enable(APP, "C:/Program Files/dupesift/dupesift-daemon.exe")
                .expect("enable");
            assert!(auto.is_enabled(APP).expect("query after enable"));

            auto.disable(APP).expect("disable");
            assert!(!auto.is_enabled(APP).expect("query after disable"));
        }

        #[test]
        #[cfg_attr(
            not(feature = "os-tests"),
            ignore = "실제 HKCU 레지스트리에 쓴다(--features os-tests)"
        )]
        fn enable_records_the_command_value() {
            let key = TempKey::new();
            let auto = Autostart::at_registry_subkey(key.full.clone());
            let cmd = r#""C:\app\dupesift-daemon.exe" --background"#;
            auto.enable(APP, cmd).expect("enable");

            let hkcu = RegKey::predef(HKEY_CURRENT_USER);
            let run = hkcu.open_subkey(&key.full).expect("open run key");
            let got: String = run.get_value(APP).expect("read value");
            assert_eq!(got, cmd);
        }

        #[test]
        #[cfg_attr(
            not(feature = "os-tests"),
            ignore = "실제 HKCU 레지스트리에 쓴다(--features os-tests)"
        )]
        fn disable_is_idempotent_on_a_missing_key() {
            let key = TempKey::new();
            let auto = Autostart::at_registry_subkey(key.full.clone());
            auto.disable(APP).expect("disable missing");
            assert!(!auto.is_enabled(APP).expect("query"));
        }

        #[test]
        #[cfg_attr(
            not(feature = "os-tests"),
            ignore = "실제 HKCU 레지스트리에 쓴다(--features os-tests)"
        )]
        fn sync_mirrors_the_enabled_flag() {
            let key = TempKey::new();
            let auto = Autostart::at_registry_subkey(key.full.clone());
            auto.sync(true, APP, "dupesift-daemon.exe")
                .expect("sync on");
            assert!(auto.is_enabled(APP).expect("query on"));
            auto.sync(false, APP, "dupesift-daemon.exe")
                .expect("sync off");
            assert!(!auto.is_enabled(APP).expect("query off"));
        }
    }

    #[cfg(all(unix, not(windows)))]
    mod unix {
        use super::*;

        #[test]
        fn enable_then_query_then_disable_round_trips() {
            let dir = tempfile::tempdir().expect("tempdir");
            let auto = Autostart::at_dir(dir.path());

            assert!(!auto.is_enabled(APP).expect("query empty"));
            auto.enable(APP, "/usr/bin/dupesift-daemon")
                .expect("enable");
            assert!(auto.is_enabled(APP).expect("query after enable"));
            auto.disable(APP).expect("disable");
            assert!(!auto.is_enabled(APP).expect("query after disable"));
        }

        #[test]
        fn enable_writes_the_command_into_the_entry() {
            let dir = tempfile::tempdir().expect("tempdir");
            let auto = Autostart::at_dir(dir.path());
            let cmd = "/opt/dupesift/dupesift-daemon --background";
            auto.enable(APP, cmd).expect("enable");

            let ext = if cfg!(target_os = "macos") {
                "plist"
            } else {
                "desktop"
            };
            let entry = dir.path().join(format!("{APP}.{ext}"));
            assert!(entry.is_file());
            assert_eq!(imp::read_command(&entry).as_deref(), Some(cmd));
        }

        #[test]
        fn disable_is_idempotent_on_a_missing_entry() {
            let dir = tempfile::tempdir().expect("tempdir");
            let auto = Autostart::at_dir(dir.path());
            auto.disable(APP).expect("disable missing");
            assert!(!auto.is_enabled(APP).expect("query"));
        }

        #[test]
        fn sync_mirrors_the_enabled_flag() {
            let dir = tempfile::tempdir().expect("tempdir");
            let auto = Autostart::at_dir(dir.path());
            auto.sync(true, APP, "/usr/bin/dupesift-daemon")
                .expect("sync on");
            assert!(auto.is_enabled(APP).expect("query on"));
            auto.sync(false, APP, "/usr/bin/dupesift-daemon")
                .expect("sync off");
            assert!(!auto.is_enabled(APP).expect("query off"));
        }
    }
}
