use crate::win_drag::sanitize_win_filename;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub fn base_cache_dir() -> PathBuf {
    std::env::temp_dir().join("rct_rust_preview")
}

#[cfg(windows)]
fn is_process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return false;
    }
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut exit_code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut exit_code).is_ok();
        let _ = CloseHandle(handle);
        ok && exit_code == STILL_ACTIVE.0 as u32
    }
}

#[cfg(not(windows))]
fn is_process_alive(_pid: u32) -> bool {
    false
}

/// Removes temporary preview directories left behind by previous crashed or killed instances.
pub fn cleanup_stale_sessions() {
    let base = base_cache_dir();
    cleanup_stale_in_dir(&base, std::process::id());
}

fn cleanup_stale_in_dir(base: &Path, current_pid: u32) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let pid_opt = name
            .strip_prefix("session_")
            .and_then(|rest| rest.split('_').next())
            .and_then(|p| p.parse::<u32>().ok());
        match pid_opt {
            Some(pid) if pid == current_pid => {}
            Some(pid) if is_process_alive(pid) => {}
            _ => {
                let _ = std::fs::remove_dir_all(&path);
            }
        }
    }
}

pub struct TempCache {
    session_dir: PathBuf,
}

impl TempCache {
    pub fn new() -> Self {
        let base = base_cache_dir();
        let session_dir = base.join(format!("session_{}_{}", std::process::id(), Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&session_dir);
        Self { session_dir }
    }

    pub fn allocate_preview_path(&self, remote_path: &str) -> PathBuf {
        let _ = std::fs::create_dir_all(&self.session_dir);
        let raw_name = remote_path
            .rsplit('/')
            .next()
            .unwrap_or("preview.bin");
        let clean = sanitize_win_filename(raw_name);
        let short = &Uuid::new_v4().simple().to_string()[..8];
        self.session_dir.join(format!("{short}_{clean}"))
    }

    pub fn remove_file(&self, path: &Path) {
        if path.starts_with(&self.session_dir) {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Default for TempCache {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TempCache {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.session_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_session_cleanup_and_drop_work() {
        let test_base = std::env::temp_dir().join(format!("rct_cache_test_{}", Uuid::new_v4()));
        let dead_dir = test_base.join("session_999999_dead");
        std::fs::create_dir_all(&dead_dir).unwrap();
        std::fs::write(dead_dir.join("old.mp3"), b"fake").unwrap();

        let corrupt_dir = test_base.join("leftover_dir");
        std::fs::create_dir_all(&corrupt_dir).unwrap();

        let alive_dir = test_base.join(format!("session_{}_live", std::process::id()));
        std::fs::create_dir_all(&alive_dir).unwrap();

        cleanup_stale_in_dir(&test_base, std::process::id());
        assert!(!dead_dir.exists(), "dead PID dir must be removed");
        assert!(!corrupt_dir.exists(), "corrupt dir must be removed");
        assert!(alive_dir.exists(), "current PID dir must stay alive");
        let _ = std::fs::remove_dir_all(&test_base);

        let session_path;
        {
            let cache = TempCache::new();
            let p = cache.allocate_preview_path("/root/test:song?.mp3");
            std::fs::write(&p, b"audio").unwrap();
            assert!(p.exists());
            session_path = p.parent().unwrap().to_path_buf();
        }
        assert!(!session_path.exists(), "Drop must delete session cache dir");
    }
}
