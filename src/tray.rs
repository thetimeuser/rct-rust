use eframe::egui;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{mpsc, Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum TrayCommand {
    ShowWindow,
    ExitApp,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct TrayLabels {
    pub open: &'static str,
    pub exit: &'static str,
    pub tooltip: &'static str,
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn tray_labels(english: bool) -> TrayLabels {
    if english {
        TrayLabels {
            open: "Open RCT",
            exit: "Exit",
            tooltip: "RCT — SSH & SFTP Client",
        }
    } else {
        TrayLabels {
            open: "Открыть RCT",
            exit: "Выход",
            tooltip: "RCT — SSH & SFTP Client",
        }
    }
}

pub struct SystemTray {
    rx: mpsc::Receiver<TrayCommand>,
    english: Arc<AtomicBool>,
    exit_requested: Arc<AtomicBool>,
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
            exit_requested: Arc::new(AtomicBool::new(false)),
            main_hwnd: Arc::new(AtomicIsize::new(0)),
            tray_hwnd: Arc::new(AtomicIsize::new(0)),
        }
    }

    #[cfg(windows)]
    pub fn start(ctx: egui::Context, lang_en: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        let english = Arc::new(AtomicBool::new(lang_en));
        let exit_requested = Arc::new(AtomicBool::new(false));
        let main_hwnd = Arc::new(AtomicIsize::new(0));
        let tray_hwnd = Arc::new(AtomicIsize::new(0));

        let english_bg = Arc::clone(&english);
        let exit_bg = Arc::clone(&exit_requested);
        let main_bg = Arc::clone(&main_hwnd);
        let tray_bg = Arc::clone(&tray_hwnd);

        let _ = std::thread::Builder::new()
            .name("rct-tray".to_owned())
            .spawn(move || {
                win32_tray::run_tray_thread(ctx, tx, english_bg, exit_bg, main_bg, tray_bg);
            });

        Self {
            rx,
            english,
            exit_requested,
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
    #[allow(dead_code)]
    pub fn show_main_window(&self) {
        win32_tray::show_hwnd(self.main_hwnd.load(Ordering::Acquire));
    }

    #[cfg(not(windows))]
    #[allow(dead_code)]
    pub fn show_main_window(&self) {}

    #[cfg(windows)]
    pub fn shutdown(&self) {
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
pub fn current_foreground_or_rct_hwnd() -> isize {
    win32_tray::find_main_hwnd()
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
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos,
        GetMessageW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassExW,
        SetForegroundWindow, ShowWindow, TrackPopupMenu, TranslateMessage, HICON, IDI_APPLICATION,
        LR_DEFAULTCOLOR, MF_SEPARATOR, MF_STRING, MSG, SW_HIDE, SW_RESTORE, SW_SHOW, TPM_NONOTIFY,
        TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_CONTEXTMENU,
        WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_USER, WNDCLASSEXW,
    };

    const LOGO_PNG: &[u8] = include_bytes!("../assets/logo_128.png");
    const WM_TRAY_CALLBACK: u32 = WM_USER + 101;
    const ID_MENU_OPEN: usize = 1001;
    const ID_MENU_EXIT: usize = 1002;
    const TRAY_UID: u32 = 1;

    struct TrayThreadState {
        ctx: egui::Context,
        tx: mpsc::Sender<TrayCommand>,
        english: Arc<AtomicBool>,
        exit_requested: Arc<AtomicBool>,
        #[cfg_attr(not(windows), allow(dead_code))]
    main_hwnd: Arc<AtomicIsize>,
        tray_hwnd: HWND,
        nid: NOTIFYICONDATAW,
        icon_owned: Option<HICON>,
    }

    thread_local! {
        static THREAD_STATE: RefCell<Option<TrayThreadState>> = const { RefCell::new(None) };
    }

    pub fn find_main_hwnd() -> isize {
        unsafe {
            FindWindowW(None, w!("RCT — SSH & SFTP Client"))
                .map(|h| h.0 as isize)
                .unwrap_or(0)
        }
    }

    pub fn hide_hwnd(raw: isize) {
        if raw != 0 {
            unsafe {
                let _ = ShowWindow(HWND(raw as *mut _), SW_HIDE);
            }
        }
    }

    pub fn show_hwnd(raw: isize) {
        if raw != 0 {
            let hwnd = HWND(raw as *mut _);
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = ShowWindow(hwnd, SW_RESTORE);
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

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TRAY_CALLBACK => {
                let event = (lparam.0 as u32) & 0xFFFF;
                match event {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        THREAD_STATE.with(|cell| {
                            if let Some(st) = cell.borrow().as_ref() {
                                show_hwnd(st.main_hwnd.load(Ordering::Acquire));
                                let _ = st.tx.send(TrayCommand::ShowWindow);
                                st.ctx.request_repaint();
                            }
                        });
                    }
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        let action = THREAD_STATE.with(|cell| -> Option<(u32, bool)> {
                            let borrow = cell.borrow();
                            let st = borrow.as_ref()?;
                            let labels = tray_labels(st.english.load(Ordering::Relaxed));
                            unsafe {
                                let menu = CreatePopupMenu().ok()?;
                                let open_w = HSTRING::from(labels.open);
                                let exit_w = HSTRING::from(labels.exit);
                                let _ = AppendMenuW(
                                    menu,
                                    MF_STRING,
                                    ID_MENU_OPEN,
                                    PCWSTR(open_w.as_ptr()),
                                );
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
                                Some((chosen.0 as u32, true))
                            }
                        });

                        if let Some((cmd, _)) = action {
                            if cmd == ID_MENU_OPEN as u32 {
                                THREAD_STATE.with(|cell| {
                                    if let Some(st) = cell.borrow().as_ref() {
                                        show_hwnd(st.main_hwnd.load(Ordering::Acquire));
                                        let _ = st.tx.send(TrayCommand::ShowWindow);
                                        st.ctx.request_repaint();
                                    }
                                });
                            } else if cmd == ID_MENU_EXIT as u32 {
                                THREAD_STATE.with(|cell| {
                                    if let Some(st) = cell.borrow_mut().as_mut() {
                                        st.exit_requested.store(true, Ordering::Release);
                                        unsafe {
                                            let _ = Shell_NotifyIconW(NIM_DELETE, &st.nid);
                                        }
                                        let main = st.main_hwnd.load(Ordering::Acquire);
                                        let _ = st.tx.send(TrayCommand::ExitApp);
                                        if main != 0 {
                                            unsafe {
                                                let mh = HWND(main as *mut _);
                                                let _ = ShowWindow(mh, SW_SHOW);
                                                let _ = PostMessageW(
                                                    Some(mh),
                                                    WM_CLOSE,
                                                    WPARAM(0),
                                                    LPARAM(0),
                                                );
                                            }
                                        }
                                        st.ctx.request_repaint();
                                        unsafe {
                                            let _ = DestroyWindow(st.tray_hwnd);
                                        }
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

    pub fn run_tray_thread(
        ctx: egui::Context,
        tx: mpsc::Sender<TrayCommand>,
        english: Arc<AtomicBool>,
        exit_requested: Arc<AtomicBool>,
        #[cfg_attr(not(windows), allow(dead_code))]
    main_hwnd: Arc<AtomicIsize>,
        tray_hwnd_slot: Arc<AtomicIsize>,
    ) {
        unsafe {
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
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);

            THREAD_STATE.with(|cell| {
                *cell.borrow_mut() = Some(TrayThreadState {
                    ctx,
                    tx,
                    english,
                    exit_requested,
                    main_hwnd,
                    tray_hwnd,
                    nid,
                    icon_owned,
                });
            });

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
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
    fn disabled_tray_tracks_exit_and_language_state() {
        let tray = SystemTray::disabled();
        assert!(!tray.exit_requested());
        tray.set_english(true);
        assert!(tray.english.load(Ordering::Relaxed));
        tray.request_exit_flag();
        assert!(tray.exit_requested());
        assert!(tray.poll_commands().is_empty());
    }
}
