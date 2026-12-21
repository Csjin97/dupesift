#[cfg(windows)]
#[allow(unsafe_code)]
mod win_tray {
    use dupesift_daemon::ShutdownToken;
    use std::sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    };
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, GetCursorPos, GetMessageW, IDI_APPLICATION, IsWindow, KillTimer,
        LoadIconW, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassExW,
        RegisterWindowMessageW, SetForegroundWindow, SetTimer, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
        TrackPopupMenu, TranslateMessage, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK,
        WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER, WM_USER, WNDCLASSEXW, WS_OVERLAPPED,
    };

    const WM_TRAYICON: u32 = WM_USER + 100;
    const ID_OPEN_WEB: usize = 1001;
    const ID_EXIT: usize = 1002;
    const TIMER_RETRY_ID: usize = 2001;

    struct TrayState {
        url: String,
        shutdown: ShutdownToken,
        icon_registered: bool,
        alive: Arc<AtomicBool>,
    }

    static TRAY_STATE: OnceLock<Mutex<Option<TrayState>>> = OnceLock::new();
    static WM_TASKBARCREATED: OnceLock<u32> = OnceLock::new();

    fn get_state() -> &'static Mutex<Option<TrayState>> {
        TRAY_STATE.get_or_init(|| Mutex::new(None))
    }

    fn taskbar_created_msg() -> u32 {
        *WM_TASKBARCREATED.get_or_init(|| unsafe {
            let msg_name = to_wstring("TaskbarCreated");
            RegisterWindowMessageW(msg_name.as_ptr())
        })
    }

    unsafe fn try_add_tray_icon(hwnd: HWND, url: &str) -> bool {
        let icon = unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) };

        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>())
            .expect("NOTIFYICONDATAW fits in u32");
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAYICON;
        nid.hIcon = icon;

        // Tooltip text (max 128 UTF-16 characters)
        let tip = format!("dupesift 서버 실행 중 ({url})");
        let tip_w = to_wstring(&tip);
        let len = tip_w.len().min(nid.szTip.len() - 1);
        nid.szTip[..len].copy_from_slice(&tip_w[..len]);
        nid.szTip[len] = 0;

        let ret = unsafe { Shell_NotifyIconW(NIM_ADD, &raw const nid) };
        if ret != 0 {
            tracing::info!("dupesift Windows system tray icon registered successfully");
            true
        } else {
            false
        }
    }

    #[allow(clippy::too_many_lines)]
    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let taskbar_msg = taskbar_created_msg();

        if msg == taskbar_msg && taskbar_msg != 0 {
            // Explorer restarted or taskbar was recreated
            if let Ok(mut guard) = get_state().lock()
                && let Some(ref mut state) = *guard
            {
                let ok = unsafe { try_add_tray_icon(hwnd, &state.url) };
                if ok {
                    state.icon_registered = true;
                    unsafe {
                        KillTimer(hwnd, TIMER_RETRY_ID);
                    }
                }
            }
            return 0;
        }

        match msg {
            WM_TIMER => {
                if wparam == TIMER_RETRY_ID {
                    let mut should_kill = false;
                    if let Ok(mut guard) = get_state().lock()
                        && let Some(ref mut state) = *guard
                    {
                        if state.icon_registered {
                            should_kill = true;
                        } else {
                            let ok = unsafe { try_add_tray_icon(hwnd, &state.url) };
                            if ok {
                                state.icon_registered = true;
                                should_kill = true;
                            }
                        }
                    }
                    if should_kill {
                        unsafe {
                            KillTimer(hwnd, TIMER_RETRY_ID);
                        }
                    }
                }
                0
            }
            WM_TRAYICON => {
                let event = u32::try_from(lparam).unwrap_or(0);
                match event {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        // Open web UI in default browser
                        if let Ok(guard) = get_state().lock()
                            && let Some(ref state) = *guard
                        {
                            let url = state.url.clone();
                            std::thread::spawn(move || {
                                if let Err(error) = crate::browser::open_url(&url) {
                                    tracing::warn!(%error, "failed to open the system browser");
                                }
                            });
                        }
                    }
                    WM_RBUTTONUP => {
                        // Show context menu
                        unsafe {
                            let mut pt: POINT = std::mem::zeroed();
                            GetCursorPos(&raw mut pt);

                            let hmenu = CreatePopupMenu();
                            if !hmenu.is_null() {
                                let open_text = to_wstring("웹 UI 열기 (&Open Web UI)");
                                let exit_text = to_wstring("서버 종료 (&Exit)");

                                AppendMenuW(hmenu, MF_STRING, ID_OPEN_WEB, open_text.as_ptr());
                                AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
                                AppendMenuW(hmenu, MF_STRING, ID_EXIT, exit_text.as_ptr());

                                SetForegroundWindow(hwnd);
                                TrackPopupMenu(
                                    hmenu,
                                    TPM_RIGHTBUTTON | TPM_LEFTALIGN,
                                    pt.x,
                                    pt.y,
                                    0,
                                    hwnd,
                                    std::ptr::null(),
                                );
                                PostMessageW(hwnd, WM_NULL, 0, 0);
                                DestroyMenu(hmenu);
                            }
                        }
                    }
                    _ => {}
                }
                0
            }
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                match id {
                    ID_OPEN_WEB => {
                        if let Ok(guard) = get_state().lock()
                            && let Some(ref state) = *guard
                        {
                            let url = state.url.clone();
                            std::thread::spawn(move || {
                                if let Err(error) = crate::browser::open_url(&url) {
                                    tracing::warn!(%error, "failed to open the system browser");
                                }
                            });
                        }
                    }
                    ID_EXIT => {
                        tracing::info!("Shutdown requested from Windows tray menu");
                        if let Ok(mut guard) = get_state().lock()
                            && let Some(state) = guard.take()
                        {
                            state.shutdown.trigger();
                            state.alive.store(false, Ordering::Release);
                        }
                        unsafe {
                            remove_tray_icon(hwnd);
                            DestroyWindow(hwnd);
                        }
                    }
                    _ => {}
                }
                0
            }
            WM_CLOSE => {
                unsafe {
                    if let Ok(guard) = get_state().lock()
                        && let Some(state) = guard.as_ref()
                    {
                        state.alive.store(false, Ordering::Release);
                    }
                    remove_tray_icon(hwnd);
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_DESTROY => {
                unsafe {
                    if let Ok(guard) = get_state().lock()
                        && let Some(state) = guard.as_ref()
                    {
                        state.alive.store(false, Ordering::Release);
                    }
                    remove_tray_icon(hwnd);
                    PostQuitMessage(0);
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn to_wstring(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn remove_tray_icon(hwnd: HWND) {
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>())
                .expect("NOTIFYICONDATAW fits in u32");
            nid.hWnd = hwnd;
            nid.uID = 1;
            Shell_NotifyIconW(NIM_DELETE, &raw const nid);
        }
    }

    pub fn spawn_tray(url: &str, shutdown: ShutdownToken) {
        let (hwnd_tx, hwnd_rx) =
            tokio::sync::oneshot::channel::<Option<(isize, Arc<AtomicBool>)>>();
        let tray_url = url.to_owned();
        let tray_shutdown = shutdown.clone();

        let spawned = std::thread::Builder::new()
            .name("dupesift-tray".into())
            .spawn(move || {
                unsafe {
                    let hinstance = GetModuleHandleW(std::ptr::null());
                    let class_name = to_wstring("dupesiftTrayWindowClass");
                    let window_title = to_wstring("dupesift Tray");

                    let mut wnd_class: WNDCLASSEXW = std::mem::zeroed();
                    wnd_class.cbSize = u32::try_from(std::mem::size_of::<WNDCLASSEXW>())
                        .expect("WNDCLASSEXW fits in u32");
                    wnd_class.lpfnWndProc = Some(tray_wnd_proc);
                    wnd_class.hInstance = hinstance;
                    wnd_class.lpszClassName = class_name.as_ptr();

                    RegisterClassExW(&raw const wnd_class);

                    let hwnd = CreateWindowExW(
                        0,
                        class_name.as_ptr(),
                        window_title.as_ptr(),
                        WS_OVERLAPPED,
                        0,
                        0,
                        0,
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        hinstance,
                        std::ptr::null(),
                    );

                    if hwnd.is_null() {
                        tracing::warn!("Failed to create Windows tray hidden window");
                        let _ = hwnd_tx.send(None);
                        return;
                    }
                    let alive = Arc::new(AtomicBool::new(true));

                    // Attempt initial icon registration
                    let registered = try_add_tray_icon(hwnd, &tray_url);

                    if !registered {
                        // If desktop/taskbar was not ready at startup, retry every 3 seconds
                        SetTimer(hwnd, TIMER_RETRY_ID, 3000, None);
                    }

                    if let Ok(mut guard) = get_state().lock() {
                        *guard = Some(TrayState {
                            url: tray_url,
                            shutdown: tray_shutdown,
                            icon_registered: registered,
                            alive: Arc::clone(&alive),
                        });
                    }

                    let _ = hwnd_tx.send(Some((hwnd as isize, Arc::clone(&alive))));

                    // Win32 message loop
                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                        TranslateMessage(&raw const msg);
                        DispatchMessageW(&raw const msg);
                    }

                    // Clean up when message loop exits
                    alive.store(false, Ordering::Release);
                    remove_tray_icon(hwnd);
                    if IsWindow(hwnd) != 0 {
                        DestroyWindow(hwnd);
                    }
                    if let Ok(mut guard) = get_state().lock() {
                        *guard = None;
                    }
                    tracing::info!("Windows tray message loop terminated");
                }
            });
        if let Err(error) = spawned {
            // The tray is optional: keep serving headless instead of panicking the server.
            tracing::warn!(%error, "could not start the tray thread; running without a tray icon");
            return;
        }

        // Background watcher: when shutdown token fires from outside (Web UI / Ctrl+C), notify tray thread
        tokio::spawn(async move {
            if let Ok(Some((hwnd_isize, alive))) = hwnd_rx.await {
                shutdown.cancelled().await;
                if alive.load(Ordering::Acquire) {
                    let hwnd = hwnd_isize as HWND;
                    unsafe {
                        if IsWindow(hwnd) != 0 {
                            PostMessageW(hwnd, WM_CLOSE, 0, 0);
                        }
                    }
                }
            }
        });
    }
}

#[cfg(not(windows))]
mod non_win_tray {
    use dupesift_daemon::ShutdownToken;

    pub fn spawn_tray(_url: &str, _shutdown: ShutdownToken) {
        // No-op on non-Windows platforms (headless Linux, Docker, macOS, NAS)
    }
}

#[cfg(windows)]
pub use win_tray::spawn_tray;

#[cfg(not(windows))]
pub use non_win_tray::spawn_tray;
