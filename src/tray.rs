use eframe::egui;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum TrayCommand {
    ShowWindow,
    StopMcp,
    ExitApp,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct TrayLabels {
    pub open: &'static str,
    pub stop_mcp: &'static str,
    pub exit: &'static str,
    pub tooltip: &'static str,
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn tray_labels(english: bool) -> TrayLabels {
    if english {
        TrayLabels {
            open: "Open RCT",
            stop_mcp: "Stop MCP Server",
            exit: "Exit",
            tooltip: "RCT — SSH & SFTP Client",
        }
    } else {
        TrayLabels {
            open: "Открыть RCT",
            stop_mcp: "Остановить MCP",
            exit: "Выход",
            tooltip: "RCT — SSH & SFTP Client",
        }
    }
}

pub struct SystemTray {
    rx: mpsc::Receiver<TrayCommand>,
    english: Arc<AtomicBool>,
    mcp_running: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    exit_requested: Arc<AtomicBool>,
    was_maximized: Arc<AtomicBool>,
    #[cfg_attr(not(windows), allow(dead_code))]
    saved_origin: Arc<Mutex<Option<(i32, i32)>>>,
    #[cfg_attr(not(windows), allow(dead_code))]
    main_hwnd: Arc<AtomicIsize>,
    #[cfg_attr(not(windows), allow(dead_code))]
    tray_hwnd: Arc<AtomicIsize>,
}

impl SystemTray {
    pub fn disabled() -> Self {
        let (_tx, rx) = mpsc::channel();
        Self {
            rx,
            english: Arc::new(AtomicBool::new(false)),
            mcp_running: Arc::new(AtomicBool::new(false)),
            active: Arc::new(AtomicBool::new(false)),
            exit_requested: Arc::new(AtomicBool::new(false)),
            was_maximized: Arc::new(AtomicBool::new(false)),
            saved_origin: Arc::new(Mutex::new(None)),
            main_hwnd: Arc::new(AtomicIsize::new(0)),
            tray_hwnd: Arc::new(AtomicIsize::new(0)),
        }
    }

    #[cfg(windows)]
    pub fn start(ctx: egui::Context, lang_en: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        let english = Arc::new(AtomicBool::new(lang_en));
        let mcp_running = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicBool::new(false));
        let exit_requested = Arc::new(AtomicBool::new(false));
        let was_maximized = Arc::new(AtomicBool::new(false));
        let saved_origin = Arc::new(Mutex::new(None));
        let main_hwnd = Arc::new(AtomicIsize::new(0));
        let tray_hwnd = Arc::new(AtomicIsize::new(0));

        let english_bg = Arc::clone(&english);
        let mcp_bg = Arc::clone(&mcp_running);
        let active_bg = Arc::clone(&active);
        let _exit_bg = Arc::clone(&exit_requested);
        let max_bg = Arc::clone(&was_maximized);
        let main_bg = Arc::clone(&main_hwnd);
        let tray_bg = Arc::clone(&tray_hwnd);

        let _ = std::thread::Builder::new()
            .name("rct-tray".to_owned())
            .spawn(move || {
                win32_tray::run_tray_thread(
                    ctx,
                    tx,
                    english_bg,
                    mcp_bg,
                    active_bg,
                    max_bg,
                    main_bg,
                    tray_bg,
                );
            });

        Self {
            rx,
            english,
            mcp_running,
            active,
            exit_requested,
            was_maximized,
            saved_origin,
            main_hwnd,
            tray_hwnd,
        }
    }

    #[cfg(not(windows))]
    pub fn start(_ctx: egui::Context, lang_en: bool) -> Self {
        let st = Self::disabled();
        st.english.store(lang_en, Ordering::Relaxed);
        st
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn set_mcp_running(&self, running: bool) {
        self.mcp_running.store(running, Ordering::Relaxed);
    }

    #[cfg(windows)]
    pub fn restore_main_window(&self) {
        let raw = self.main_hwnd.load(Ordering::Acquire);
        let was_max = self.was_maximized.load(Ordering::Acquire);
        win32_tray::show_hwnd(raw, was_max);
    }

    #[cfg(not(windows))]
    pub fn restore_main_window(&self) {}

    pub fn attach_main_hwnd(&self, hwnd: isize) {
        if hwnd != 0 {
            self.main_hwnd.store(hwnd, Ordering::Release);
        }
    }

    pub fn set_english(&self, en: bool) {
        self.english.store(en, Ordering::Relaxed);
    }

    pub fn exit_requested(&self) -> bool {
        self.exit_requested.load(Ordering::Acquire)
    }

    #[allow(dead_code)]
    pub fn request_exit_flag(&self) {
        self.exit_requested.store(true, Ordering::Release);
    }

    pub fn was_maximized(&self) -> bool {
        self.was_maximized.load(Ordering::Acquire)
    }

    #[cfg(windows)]
    pub fn capture_window_state(&self, egui_maximized: bool) -> bool {
        let raw = self.main_hwnd.load(Ordering::Acquire);
        let is_max = egui_maximized || win32_tray::is_zoomed(raw);
        self.was_maximized.store(is_max, Ordering::Release);
        if !is_max
            && let Some(origin) = win32_tray::window_origin(raw)
            && let Ok(mut g) = self.saved_origin.lock()
        {
            *g = Some(origin);
        }
        is_max
    }

    #[cfg(not(windows))]
    pub fn capture_window_state(&self, egui_maximized: bool) -> bool {
        self.was_maximized.store(egui_maximized, Ordering::Release);
        egui_maximized
    }

    #[cfg(windows)]
    pub fn set_window_alpha(&self, alpha: u8) {
        win32_tray::set_alpha(self.main_hwnd.load(Ordering::Acquire), alpha);
    }

    #[cfg(not(windows))]
    pub fn set_window_alpha(&self, _alpha: u8) {}

    #[cfg(windows)]
    pub fn clear_window_layered(&self) {
        win32_tray::clear_layered(self.main_hwnd.load(Ordering::Acquire));
    }

    #[cfg(not(windows))]
    pub fn clear_window_layered(&self) {}

    #[cfg(windows)]
    pub fn offset_window_from_saved(&self, dx: i32, dy: i32) {
        if self.was_maximized() {
            return;
        }
        let origin = self.saved_origin.lock().ok().and_then(|g| *g);
        if let Some((x, y)) = origin {
            win32_tray::move_window(self.main_hwnd.load(Ordering::Acquire), x + dx, y + dy);
        }
    }

    #[cfg(not(windows))]
    pub fn offset_window_from_saved(&self, _dx: i32, _dy: i32) {}

    #[cfg(windows)]
    pub fn restore_saved_position(&self) {
        if self.was_maximized() {
            return;
        }
        let origin = self.saved_origin.lock().ok().and_then(|g| *g);
        if let Some((x, y)) = origin {
            win32_tray::move_window(self.main_hwnd.load(Ordering::Acquire), x, y);
        }
    }

    #[cfg(not(windows))]
    pub fn restore_saved_position(&self) {}

    pub fn poll_commands(&self) -> Vec<TrayCommand> {
        let mut out = Vec::new();
        while let Ok(cmd) = self.rx.try_recv() {
            out.push(cmd);
        }
        out
    }

    #[cfg(windows)]
    pub fn hide_main_window(&self) {
        win32_tray::hide_hwnd(self.main_hwnd.load(Ordering::Acquire));
    }

    #[cfg(not(windows))]
    pub fn hide_main_window(&self) {}

    #[cfg(windows)]
    pub fn shutdown(&self) {
        self.active.store(false, Ordering::Release);
        win32_tray::close_tray_hwnd(self.tray_hwnd.swap(0, Ordering::AcqRel));
    }

    #[cfg(not(windows))]
    pub fn shutdown(&self) {}
}

impl Drop for SystemTray {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(windows)]
pub fn acquire_single_instance_or_wake() -> bool {
    win32_tray::acquire_single_instance_or_wake()
}

#[cfg(not(windows))]
pub fn acquire_single_instance_or_wake() -> bool {
    true
}

#[cfg(windows)]
pub fn current_foreground_or_rct_hwnd() -> isize {
    win32_tray::find_main_hwnd_for_pid(std::process::id())
}

#[cfg(not(windows))]
pub fn current_foreground_or_rct_hwnd() -> isize {
    0
}

#[cfg(windows)]
mod win32_tray {
    use super::{tray_labels, TrayCommand};
    use eframe::egui;
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::{mpsc, Arc};
    use windows::core::{w, BOOL, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{
        COLORREF, ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
    };
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, EnumWindows, FindWindowW,
        GetCursorPos, GetMessageW, GetWindowLongW, GetWindowRect, GetWindowTextW,
        GetWindowThreadProcessId, IsIconic, IsZoomed, LoadIconW, PostMessageW, PostQuitMessage,
        RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow, SetLayeredWindowAttributes,
        SetWindowLongW, SetWindowPos, ShowWindow, TrackPopupMenu, TranslateMessage, GWL_EXSTYLE,
        HICON, IDI_APPLICATION, LR_DEFAULTCOLOR, LWA_ALPHA, MF_SEPARATOR, MF_STRING, MSG,
        SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWMAXIMIZED,
        TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE,
        WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
        WM_USER, WNDCLASSEXW, WS_EX_LAYERED,
    };

    const LOGO_PNG: &[u8] = include_bytes!("../assets/logo_128.png");
    const WM_TRAY_CALLBACK: u32 = WM_USER + 101;
    const ID_MENU_OPEN: usize = 1001;
    const ID_MENU_EXIT: usize = 1002;
    const ID_MENU_STOP_MCP: usize = 1003;
    const TRAY_UID: u32 = 1;
    static TASKBAR_CREATED_MSG: std::sync::atomic::AtomicU32 =
        std::sync::atomic::AtomicU32::new(0);

    struct TrayThreadState {
        ctx: egui::Context,
        tx: mpsc::Sender<TrayCommand>,
        english: Arc<AtomicBool>,
        mcp_running: Arc<AtomicBool>,
        active: Arc<AtomicBool>,
        was_maximized: Arc<AtomicBool>,
        main_hwnd: Arc<AtomicIsize>,
        nid: NOTIFYICONDATAW,
        icon_owned: Option<HICON>,
    }

    thread_local! {
        static THREAD_STATE: RefCell<Option<TrayThreadState>> = const { RefCell::new(None) };
    }

    pub fn acquire_single_instance_or_wake() -> bool {
        unsafe {
            let handle = CreateMutexW(None, false, w!("Local\\RCT_Rust_SingleInstance"));
            if handle.is_err() {
                return true;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                // First wake via the tray message window so an instance hidden in the tray clears its hidden state cleanly.
                if let Ok(tray_h) = FindWindowW(w!("RCT_TrayMessageWindow"), None) {
                    let _ = PostMessageW(
                        Some(tray_h),
                        WM_TRAY_CALLBACK,
                        WPARAM(0),
                        LPARAM(WM_LBUTTONDBLCLK as isize),
                    );
                } else if let Ok(existing) = FindWindowW(None, w!("RCT — SSH & SFTP Client")) {
                    let _ = ShowWindow(existing, SW_RESTORE);
                    let _ = SetForegroundWindow(existing);
                }
                return false;
            }
            // Keep the mutex handle alive until process exit.
            std::mem::forget(handle);
            true
        }
    }

    struct EnumSearch {
        pid: u32,
        found: isize,
    }

    unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let search = &mut *(lparam.0 as *mut EnumSearch);
            let mut win_pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
            if win_pid == search.pid {
                let mut buf = [0u16; 128];
                let len = GetWindowTextW(hwnd, &mut buf);
                if len > 0 {
                    let title = String::from_utf16_lossy(&buf[..len as usize]);
                    if title.contains("RCT") && !title.contains("Tray") {
                        search.found = hwnd.0 as isize;
                        return BOOL(0);
                    }
                }
            }
            BOOL(1)
        }
    }

    pub fn find_main_hwnd_for_pid(pid: u32) -> isize {
        let mut search = EnumSearch { pid, found: 0 };
        unsafe {
            let _ = EnumWindows(
                Some(enum_windows_cb),
                LPARAM(&mut search as *mut EnumSearch as isize),
            );
        }
        search.found
    }

    pub fn is_zoomed(raw: isize) -> bool {
        if raw == 0 {
            return false;
        }
        unsafe { IsZoomed(HWND(raw as *mut _)).as_bool() }
    }

    pub fn window_origin(raw: isize) -> Option<(i32, i32)> {
        if raw == 0 {
            return None;
        }
        let mut r = RECT::default();
        unsafe {
            GetWindowRect(HWND(raw as *mut _), &mut r).ok()?;
        }
        Some((r.left, r.top))
    }

    pub fn set_alpha(raw: isize, alpha: u8) {
        if raw == 0 {
            return;
        }
        let hwnd = HWND(raw as *mut _);
        unsafe {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
            if (ex & (WS_EX_LAYERED.0 as i32)) == 0 {
                let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, ex | (WS_EX_LAYERED.0 as i32));
            }
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
        }
    }

    pub fn clear_layered(raw: isize) {
        if raw == 0 {
            return;
        }
        let hwnd = HWND(raw as *mut _);
        unsafe {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
            if (ex & (WS_EX_LAYERED.0 as i32)) != 0 {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
                let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_LAYERED.0 as i32));
            }
        }
    }

    pub fn move_window(raw: isize, x: i32, y: i32) {
        if raw == 0 {
            return;
        }
        unsafe {
            let _ = SetWindowPos(
                HWND(raw as *mut _),
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    pub fn hide_hwnd(raw: isize) {
        if raw != 0 {
            unsafe {
                let _ = ShowWindow(HWND(raw as *mut _), SW_HIDE);
            }
        }
    }

    pub fn show_hwnd(raw: isize, was_maximized: bool) {
        if raw != 0 {
            // Start transparent so the Show animation fades/pops smoothly with zero flash
            set_alpha(raw, 0);
            let hwnd = HWND(raw as *mut _);
            unsafe {
                if was_maximized {
                    let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
                } else if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                }
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }

    pub fn close_tray_hwnd(raw: isize) {
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(raw as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn load_tray_icon() -> (HICON, Option<HICON>) {
        unsafe {
            if let Ok(icon) =
                CreateIconFromResourceEx(LOGO_PNG, true, 0x0003_0000, 32, 32, LR_DEFAULTCOLOR)
                && !icon.is_invalid()
            {
                return (icon, Some(icon));
            }
            let fallback = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
            (fallback, None)
        }
    }

    fn write_tip(buf: &mut [u16; 128], text: &str) {
        buf.fill(0);
        for (dst, src) in buf.iter_mut().take(127).zip(text.encode_utf16()) {
            *dst = src;
        }
    }

    fn trigger_show(st: &TrayThreadState) {
        let was_max = st.was_maximized.load(Ordering::Acquire);
        show_hwnd(st.main_hwnd.load(Ordering::Acquire), was_max);
        let _ = st.tx.send(TrayCommand::ShowWindow);
        st.ctx.request_repaint();
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let tb_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
        if tb_msg != 0 && msg == tb_msg {
            THREAD_STATE.with(|cell| {
                if let Some(st) = cell.borrow().as_ref() {
                    let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &st.nid).as_bool() };
                    st.active.store(ok, Ordering::Release);
                }
            });
            return LRESULT(0);
        }

        match msg {
            WM_TRAY_CALLBACK => {
                let event = (lparam.0 as u32) & 0xFFFF;
                match event {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        THREAD_STATE.with(|cell| {
                            if let Some(st) = cell.borrow().as_ref() {
                                trigger_show(st);
                            }
                        });
                    }
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        // Snapshot flags and drop RefCell borrow BEFORE calling TrackPopupMenu (which pumps messages).
                        let menu_cfg = THREAD_STATE.with(|cell| {
                            let borrow = cell.borrow();
                            let st = borrow.as_ref()?;
                            Some((
                                st.english.load(Ordering::Relaxed),
                                st.mcp_running.load(Ordering::Relaxed),
                            ))
                        });
                        let Some((is_en, mcp_on)) = menu_cfg else {
                            return LRESULT(0);
                        };
                        let labels = tray_labels(is_en);
                        let action: Option<u32> = unsafe {
                            let Ok(menu) = CreatePopupMenu() else {
                                return LRESULT(0);
                            };
                            let open_w = HSTRING::from(labels.open);
                            let exit_w = HSTRING::from(labels.exit);
                            let _ = AppendMenuW(
                                menu,
                                MF_STRING,
                                ID_MENU_OPEN,
                                PCWSTR(open_w.as_ptr()),
                            );
                            if mcp_on {
                                let stop_w = HSTRING::from(labels.stop_mcp);
                                let _ = AppendMenuW(
                                    menu,
                                    MF_STRING,
                                    ID_MENU_STOP_MCP,
                                    PCWSTR(stop_w.as_ptr()),
                                );
                            }
                            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                            let _ = AppendMenuW(
                                menu,
                                MF_STRING,
                                ID_MENU_EXIT,
                                PCWSTR(exit_w.as_ptr()),
                            );
                            let _ = SetForegroundWindow(hwnd);
                            let mut pt = POINT::default();
                            let _ = GetCursorPos(&mut pt);
                            let chosen = TrackPopupMenu(
                                menu,
                                TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                                pt.x,
                                pt.y,
                                Some(0),
                                hwnd,
                                None,
                            );
                            let _ = DestroyMenu(menu);
                            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
                            Some(chosen.0 as u32)
                        };

                        if let Some(cmd) = action {
                            if cmd == ID_MENU_OPEN as u32 {
                                THREAD_STATE.with(|cell| {
                                    if let Some(st) = cell.borrow().as_ref() {
                                        trigger_show(st);
                                    }
                                });
                            } else if cmd == ID_MENU_STOP_MCP as u32 {
                                THREAD_STATE.with(|cell| {
                                    if let Some(st) = cell.borrow().as_ref() {
                                        let _ = st.tx.send(TrayCommand::StopMcp);
                                        st.ctx.request_repaint();
                                    }
                                });
                            } else if cmd == ID_MENU_EXIT as u32 {
                                // Let the app handle exit so dirty editor tabs get an unsaved-changes prompt before teardown.
                                THREAD_STATE.with(|cell| {
                                    if let Some(st) = cell.borrow().as_ref() {
                                        let _ = st.tx.send(TrayCommand::ExitApp);
                                        st.ctx.request_repaint();
                                    }
                                });
                            }
                        }
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                THREAD_STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().take() {
                        st.active.store(false, Ordering::Release);
                        unsafe {
                            let _ = Shell_NotifyIconW(NIM_DELETE, &st.nid);
                            if let Some(icon) = st.icon_owned {
                                let _ = DestroyIcon(icon);
                            }
                        }
                    }
                });
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run_tray_thread(
        ctx: egui::Context,
        tx: mpsc::Sender<TrayCommand>,
        english: Arc<AtomicBool>,
        mcp_running: Arc<AtomicBool>,
        active: Arc<AtomicBool>,
        was_maximized: Arc<AtomicBool>,
        main_hwnd: Arc<AtomicIsize>,
        tray_hwnd_slot: Arc<AtomicIsize>,
    ) {
        unsafe {
            TASKBAR_CREATED_MSG.store(
                RegisterWindowMessageW(w!("TaskbarCreated")),
                Ordering::Relaxed,
            );
            let class_name = w!("RCT_TrayMessageWindow");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(tray_wnd_proc),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);

            let Ok(tray_hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!("RCT Tray"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            ) else {
                active.store(false, Ordering::Release);
                return;
            };
            tray_hwnd_slot.store(tray_hwnd.0 as isize, Ordering::Release);

            let (icon, icon_owned) = load_tray_icon();
            let labels = tray_labels(english.load(Ordering::Relaxed));
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: tray_hwnd,
                uID: TRAY_UID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_TRAY_CALLBACK,
                hIcon: icon,
                ..Default::default()
            };
            write_tip(&mut nid.szTip, labels.tooltip);
            let added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
            active.store(added, Ordering::Release);

            THREAD_STATE.with(|cell| {
                *cell.borrow_mut() = Some(TrayThreadState {
                    ctx,
                    tx,
                    english,
                    mcp_running,
                    active: Arc::clone(&active),
                    was_maximized,
                    main_hwnd,
                    nid,
                    icon_owned,
                });
            });

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            active.store(false, Ordering::Release);
            tray_hwnd_slot.store(0, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_labels_localize_cleanly() {
        let ru = tray_labels(false);
        let en = tray_labels(true);
        assert_eq!(ru.open, "Открыть RCT");
        assert_eq!(ru.exit, "Выход");
        assert_eq!(en.open, "Open RCT");
        assert_eq!(en.exit, "Exit");
        assert_eq!(ru.tooltip, en.tooltip);
    }

    #[test]
    fn disabled_tray_tracks_exit_language_and_maximized_state() {
        let tray = SystemTray::disabled();
        assert!(!tray.exit_requested());
        assert!(!tray.was_maximized());
        tray.capture_window_state(true);
        assert!(tray.was_maximized());
        tray.capture_window_state(false);
        assert!(!tray.was_maximized());
        tray.set_english(true);
        assert!(tray.english.load(Ordering::Relaxed));
        tray.request_exit_flag();
        assert!(tray.exit_requested());
        assert!(tray.poll_commands().is_empty());
    }
}
