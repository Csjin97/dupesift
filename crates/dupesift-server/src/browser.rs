/// 플랫폼 기본 브라우저에서 지정된 URL을 백그라운드로 엽니다.
pub fn spawn_browser(url: String) {
    // The listener is already bound, so the browser's first request waits in the backlog; the
    // shell call blocks, so it runs off the async workers.
    tokio::task::spawn_blocking(move || {
        if let Err(error) = open_url(&url) {
            tracing::warn!(error = %error, "failed to open the system browser");
        }
    });
}

/// Opens a URL with the platform's registered handler without invoking a command shell.
#[cfg_attr(windows, allow(unsafe_code))]
pub fn open_url(url: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let operation = wide_null_terminated("open");
        let target = wide_null_terminated(url);
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operation.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if (result as isize) <= 32 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        spawn_and_reap("open", url)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        spawn_and_reap("xdg-open", url)
    }
}

#[cfg(unix)]
fn spawn_and_reap(program: &'static str, url: &str) -> std::io::Result<()> {
    let mut child = std::process::Command::new(program).arg(url).spawn()?;
    std::thread::Builder::new()
        .name("dupesift-browser-open".into())
        .spawn(move || match child.wait() {
            Ok(status) if !status.success() => {
                tracing::warn!(?status, "system browser opener exited unsuccessfully");
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "failed to reap system browser opener"),
        })
        .map(|_| ())
}

#[cfg(windows)]
fn wide_null_terminated(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
