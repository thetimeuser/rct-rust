use anyhow::Result;
use std::path::PathBuf;

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone)]
pub struct OutboundDragItem {
    pub remote_path: String,
    pub display_name: String,
    pub is_dir: bool,
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone)]
pub struct OutboundDragRequest {
    pub items: Vec<OutboundDragItem>,
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug)]
pub enum OutboundDragOutcome {
    /// Each dropped entry: (remote_path, is_dir, resolved_local_dest_path)
    Dropped {
        items: Vec<(String, bool, PathBuf)>,
    },
    Cancelled,
}

fn is_win_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim();
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn sanitize_win_filename(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    while out.ends_with('.') || out.ends_with(' ') {
        out.pop();
    }
    if out.is_empty() || out == "." || out == ".." {
        return "download".to_owned();
    }
    if is_win_reserved_name(&out) {
        return format!("_{out}");
    }
    out
}

/// Safely joins a single remote filename onto `dir`, rejecting path traversal,
/// absolute paths, separators, drive prefixes, and Windows reserved device names.
pub fn safe_local_child(dir: &std::path::Path, remote_name: &str) -> Result<PathBuf> {
    if remote_name.is_empty()
        || remote_name == "."
        || remote_name == ".."
        || remote_name.contains('/')
        || remote_name.contains('\\')
        || remote_name.contains('\0')
    {
        anyhow::bail!("Недопустимое имя файла от сервера: {remote_name:?}");
    }
    let clean = sanitize_win_filename(remote_name);
    let mut parts = std::path::Path::new(&clean).components();
    match (parts.next(), parts.next()) {
        (Some(std::path::Component::Normal(_)), None) => Ok(dir.join(clean)),
        _ => anyhow::bail!("Недопустимое имя файла от сервера: {remote_name:?}"),
    }
}

#[cfg(windows)]
pub fn execute_outbound_drag(req: &OutboundDragRequest) -> Result<OutboundDragOutcome> {
    win_impl::execute_outbound_drag_win(req)
}

#[cfg(not(windows))]
pub fn execute_outbound_drag(_req: &OutboundDragRequest) -> Result<OutboundDragOutcome> {
    Ok(OutboundDragOutcome::Cancelled)
}

#[cfg(windows)]
mod win_impl {
    use super::{sanitize_win_filename, OutboundDragOutcome, OutboundDragRequest};
    use anyhow::Result;
    use std::cell::Cell;
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use uuid::Uuid;
    use windows::Win32::Foundation::{
        CloseHandle, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HANDLE,
        HWND, LPARAM, POINT, S_OK,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, GetFinalPathNameByHandleW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_NAME_NORMALIZED, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::Com::{CoTaskMemFree, IDataObject};
    use windows::Win32::System::Ole::{
        DoDragDrop, IDropSource, IDropSource_Impl, OleInitialize, DROPEFFECT, DROPEFFECT_MOVE,
    };
    use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, VK_LBUTTON};
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, ILCreateFromPathW, ILFindLastID, ILFree, SHCreateDataObject,
        SHGetKnownFolderPath, KF_FLAG_DEFAULT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, GetAncestor, GetCursorPos, GetWindowTextW, GetWindowThreadProcessId,
        WindowFromPoint, GA_ROOT,
    };
    use windows_core::{implement, BOOL, HRESULT, HSTRING};

    #[implement(IDropSource)]
    struct RctDropSource {
        last_pt: Cell<POINT>,
        cancelled_on_self: Cell<bool>,
    }

    impl IDropSource_Impl for RctDropSource_Impl {
        fn QueryContinueDrag(
            &self,
            fescapepressed: BOOL,
            grfkeystate: MODIFIERKEYS_FLAGS,
        ) -> HRESULT {
            if fescapepressed.as_bool() {
                return DRAGDROP_S_CANCEL;
            }
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                self.last_pt.set(pt);
            }
            if (grfkeystate.0 & MK_LBUTTON.0) == 0 {
                let pt = self.last_pt.get();
                let hwnd = unsafe { WindowFromPoint(pt) };
                if !hwnd.0.is_null() {
                    let mut pid = 0u32;
                    unsafe {
                        GetWindowThreadProcessId(hwnd, Some(&mut pid));
                    }
                    if pid == std::process::id() {
                        self.cancelled_on_self.set(true);
                        return DRAGDROP_S_CANCEL;
                    }
                }
                return DRAGDROP_S_DROP;
            }
            S_OK
        }

        fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct PidlGuard(*mut ITEMIDLIST);
    impl Drop for PidlGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    ILFree(Some(self.0 as *const ITEMIDLIST));
                }
            }
        }
    }

    struct StagedItem {
        remote_path: String,
        is_dir: bool,
        safe_name: String,
        handle: Option<HandleGuard>,
        _pidl: PidlGuard,
        child_pidl: *const ITEMIDLIST,
    }

    pub fn execute_outbound_drag_win(req: &OutboundDragRequest) -> Result<OutboundDragOutcome> {
        if req.items.is_empty() {
            return Ok(OutboundDragOutcome::Cancelled);
        }
        if unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } >= 0 {
            return Ok(OutboundDragOutcome::Cancelled);
        }

        let token = Uuid::new_v4().simple().to_string();
        let staging_dir = std::env::temp_dir().join(format!("rct_drag_{token}"));
        std::fs::create_dir_all(&staging_dir)?;

        let marker_name = format!(".rct_drag_{token}");
        let marker_payload = format!("RCT_DRAG_MARKER:{token}");

        let dir_pidl = PidlGuard(unsafe { ILCreateFromPathW(&HSTRING::from(staging_dir.as_os_str())) });
        if dir_pidl.0.is_null() {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Ok(OutboundDragOutcome::Cancelled);
        }

        let mut used_names = HashSet::new();
        let mut staged: Vec<StagedItem> = Vec::with_capacity(req.items.len());

        for item in &req.items {
            let base = sanitize_win_filename(&item.display_name);
            let mut safe_name = base.clone();
            let mut suffix = 2usize;
            while !used_names.insert(safe_name.to_lowercase()) {
                safe_name = format!("{base}_{suffix}");
                suffix += 1;
            }

            let staging_item = staging_dir.join(&safe_name);
            if item.is_dir {
                std::fs::create_dir_all(&staging_item)?;
                std::fs::write(staging_item.join(&marker_name), marker_payload.as_bytes())?;
            } else {
                std::fs::write(&staging_item, marker_payload.as_bytes())?;
            }

            let open_flags = if item.is_dir {
                FILE_FLAG_BACKUP_SEMANTICS
            } else {
                FILE_ATTRIBUTE_NORMAL
            };
            let handle = unsafe {
                CreateFileW(
                    &HSTRING::from(staging_item.as_os_str()),
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    None,
                    OPEN_EXISTING,
                    open_flags,
                    None,
                )
            }
            .ok()
            .map(HandleGuard);

            let item_pidl =
                PidlGuard(unsafe { ILCreateFromPathW(&HSTRING::from(staging_item.as_os_str())) });
            if item_pidl.0.is_null() {
                continue;
            }
            let child_pidl = unsafe { ILFindLastID(item_pidl.0 as *const ITEMIDLIST) } as *const ITEMIDLIST;
            staged.push(StagedItem {
                remote_path: item.remote_path.clone(),
                is_dir: item.is_dir,
                safe_name,
                handle,
                _pidl: item_pidl,
                child_pidl,
            });
        }

        if staged.is_empty() {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Ok(OutboundDragOutcome::Cancelled);
        }

        let child_slice: Vec<*const ITEMIDLIST> = staged.iter().map(|s| s.child_pidl).collect();
        let data_obj: IDataObject = match unsafe {
            SHCreateDataObject(Some(dir_pidl.0 as *const ITEMIDLIST), Some(&child_slice), None)
        } {
            Ok(obj) => obj,
            Err(_) => {
                drop(staged);
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Ok(OutboundDragOutcome::Cancelled);
            }
        };

        let drop_source: IDropSource = RctDropSource {
            last_pt: Cell::new(POINT::default()),
            cancelled_on_self: Cell::new(false),
        }
        .into();

        let mut init_pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut init_pt);
            let _ = OleInitialize(None);
            let _ = ReleaseCapture();
        }

        let mut effect = DROPEFFECT(0);
        let hr = unsafe { DoDragDrop(&data_obj, &drop_source, DROPEFFECT_MOVE, &mut effect) };

        let mut last_pt = init_pt;
        unsafe {
            let _ = GetCursorPos(&mut last_pt);
        }

        let mut dropped_items: Vec<(String, bool, PathBuf)> = Vec::new();
        if hr == DRAGDROP_S_DROP {
            let mut unresolved: Vec<(String, bool, String)> = Vec::new();
            let mut buf = vec![0u16; 1024];

            for s in &mut staged {
                let mut found: Option<PathBuf> = None;
                if let Some(ref h) = s.handle {
                    let len =
                        unsafe { GetFinalPathNameByHandleW(h.0, &mut buf, FILE_NAME_NORMALIZED) };
                    if len > 0 && (len as usize) < buf.len() {
                        let raw = String::from_utf16_lossy(&buf[..len as usize]);
                        let cleaned = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
                        let candidate = PathBuf::from(cleaned);
                        if candidate.exists()
                            && !candidate.starts_with(&staging_dir)
                            && !cleaned.to_lowercase().contains("$recycle.bin")
                        {
                            found = Some(candidate);
                        }
                    }
                }
                s.handle = None; // Release handle early
                if let Some(dest) = found {
                    dropped_items.push((s.remote_path.clone(), s.is_dir, dest));
                } else {
                    unresolved.push((s.remote_path.clone(), s.is_dir, s.safe_name.clone()));
                }
            }

            // Cross-drive fallback (e.g. C:\Temp -> D:\Folder)
            if !unresolved.is_empty() {
                let candidate_dirs = collect_candidate_drop_dirs(last_pt);
                for (rpath, is_dir, safe_name) in unresolved {
                    for dir in &candidate_dirs {
                        let cand = dir.join(&safe_name);
                        if cand.exists()
                            && matches_marker(&cand, is_dir, &marker_name, &marker_payload)
                        {
                            dropped_items.push((rpath.clone(), is_dir, cand));
                            break;
                        }
                    }
                }
            }
        }

        drop(staged);
        let _ = std::fs::remove_dir_all(&staging_dir);

        if dropped_items.is_empty() {
            return Ok(OutboundDragOutcome::Cancelled);
        }

        for (_, is_dir, dest) in &dropped_items {
            if *is_dir {
                let _ = std::fs::remove_file(dest.join(&marker_name));
            } else {
                let _ = std::fs::write(dest, b"");
            }
        }

        Ok(OutboundDragOutcome::Dropped {
            items: dropped_items,
        })
    }

    fn matches_marker(
        candidate: &Path,
        is_dir: bool,
        marker_name: &str,
        marker_payload: &str,
    ) -> bool {
        if is_dir {
            let m = candidate.join(marker_name);
            std::fs::read_to_string(m)
                .map(|s| s == marker_payload)
                .unwrap_or(false)
        } else {
            std::fs::read_to_string(candidate)
                .map(|s| s == marker_payload)
                .unwrap_or(false)
        }
    }

    fn collect_candidate_drop_dirs(pt: POINT) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        let hwnd = unsafe { WindowFromPoint(pt) };
        if !hwnd.0.is_null() {
            let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
            let target_hwnd = if !root.0.is_null() { root } else { hwnd };
            collect_explorer_paths(target_hwnd, &mut dirs);
        }

        if let Ok(desktop_pwstr) =
            unsafe { SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None) }
        {
            if let Ok(s) = unsafe { desktop_pwstr.to_string() } {
                dirs.push(PathBuf::from(s));
            }
            unsafe {
                CoTaskMemFree(Some(desktop_pwstr.0 as *const core::ffi::c_void));
            }
        }
        dirs
    }

    fn collect_explorer_paths(root: HWND, out: &mut Vec<PathBuf>) {
        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let out_ptr = lparam.0 as *mut Vec<PathBuf>;
            let mut buf = [0u16; 512];
            let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
            if len > 0 {
                let text = String::from_utf16_lossy(&buf[..len as usize]);
                if let Some(rest) = text
                    .strip_prefix("Адрес: ")
                    .or_else(|| text.strip_prefix("Address: "))
                {
                    let trimmed = rest.trim();
                    let p = PathBuf::from(trimmed);
                    if p.is_dir() {
                        unsafe {
                            (*out_ptr).push(p);
                        }
                    }
                }
            }
            BOOL(1)
        }

        unsafe {
            let _ = EnumChildWindows(
                Some(root),
                Some(enum_cb),
                LPARAM(out as *mut Vec<PathBuf> as isize),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_filename_strips_illegal_win_chars() {
        assert_eq!(sanitize_win_filename("bad:file*name?.txt "), "bad_file_name_.txt");
        assert_eq!(sanitize_win_filename("..."), "download");
        assert_eq!(sanitize_win_filename("отчёт 2026.tar.gz"), "отчёт 2026.tar.gz");
        assert_eq!(sanitize_win_filename("CON"), "_CON");
        assert_eq!(sanitize_win_filename("nul.txt"), "_nul.txt");
        assert_eq!(sanitize_win_filename("COM1.log"), "_COM1.log");
    }

    #[test]
    fn safe_local_child_blocks_traversal_and_separators() {
        let base = std::path::Path::new("target_dl");
        assert!(safe_local_child(base, "../.bashrc").is_err());
        assert!(safe_local_child(base, "/abs").is_err());
        assert!(safe_local_child(base, r"..\Startup\x.bat").is_err());
        assert!(safe_local_child(base, r"C:\evil.exe").is_err());
        assert!(safe_local_child(base, ".").is_err());
        assert!(safe_local_child(base, "..").is_err());
        assert_eq!(safe_local_child(base, "CON").unwrap(), base.join("_CON"));
        assert_eq!(safe_local_child(base, "ok.txt").unwrap(), base.join("ok.txt"));
    }
}
