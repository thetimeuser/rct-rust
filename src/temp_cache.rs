use crate::win_drag::sanitize_win_filename;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub fn base_cache_dir() -> PathBuf {
    #[cfg(unix)]
    {
        if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR")
            && !runtime_dir.is_empty()
        {
            let p = PathBuf::from(runtime_dir);
            if p.is_dir() {
                return p.join("rct_rust_preview");
            }
        }
    }
    std::env::temp_dir().join("rct_rust_preview")
}

fn ensure_private_dir(path: &Path) {
    let _ = std::fs::create_dir_all(path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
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

#[cfg(unix)]
fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let rc = unsafe { kill(pid as i32, 0) };
        if rc == 0 {
            return true;
        }
        // EPERM (1) means the process exists but belongs to another user.
        std::io::Error::last_os_error().raw_os_error() == Some(1)
    }
}

#[cfg(not(any(windows, unix)))]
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedPreviewMeta {
    pub file_name: String,
    pub size: u64,
    pub mtime: Option<u32>,
    pub permissions: String,
    pub local_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheLookup {
    Hit(PathBuf),
    Stale(PathBuf),
    Miss(PathBuf),
}

pub struct TempCache {
    session_dir: PathBuf,
    entries: HashMap<String, CachedPreviewMeta>,
}

impl TempCache {
    pub fn new() -> Self {
        let base = base_cache_dir();
        ensure_private_dir(&base);
        let session_dir = base.join(format!("session_{}_{}", std::process::id(), Uuid::new_v4()));
        ensure_private_dir(&session_dir);
        Self {
            session_dir,
            entries: HashMap::new(),
        }
    }

    pub fn lookup_or_prepare(
        &self,
        profile_id: Uuid,
        remote_path: &str,
        file_name: &str,
        size: u64,
        mtime: Option<u32>,
        permissions: &str,
    ) -> CacheLookup {
        ensure_private_dir(&self.session_dir);
        let key = format!("{profile_id}:{remote_path}");
        let mut h = crate::updater::Sha256Hasher::new();
        h.update(key.as_bytes());
        let short_hash = &h.finish_hex()[..10];
        let clean = format!("{short_hash}_{}", sanitize_win_filename(file_name));
        let local_path = self.session_dir.join(&clean);

        if let Some(cached) = self.entries.get(&key) {
            if cached.local_path.is_file()
                && std::fs::metadata(&cached.local_path).is_ok_and(|m| m.len() == size)
                && cached.size == size
                && cached.mtime == mtime
                && cached.permissions == permissions
            {
                return CacheLookup::Hit(cached.local_path.clone());
            }
            return CacheLookup::Stale(local_path);
        }

        if local_path.is_file() {
            CacheLookup::Stale(local_path)
        } else {
            CacheLookup::Miss(local_path)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_cached(
        &mut self,
        profile_id: Uuid,
        remote_path: &str,
        file_name: &str,
        size: u64,
        mtime: Option<u32>,
        permissions: &str,
        local_path: PathBuf,
    ) {
        let key = format!("{profile_id}:{remote_path}");
        self.entries.insert(
            key,
            CachedPreviewMeta {
                file_name: file_name.to_owned(),
                size,
                mtime,
                permissions: permissions.to_owned(),
                local_path,
            },
        );
    }

    pub fn cleanup_now(&self) {
        let _ = std::fs::remove_dir_all(&self.session_dir);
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
    }

    #[test]
    fn cache_hits_on_matching_meta_and_invalidates_on_change() {
        let session_path;
        {
            let mut cache = TempCache::new();
            let pid_a = Uuid::new_v4();
            let pid_b = Uuid::new_v4();
            let p = match cache.lookup_or_prepare(pid_a, "/music/track.mp3", "track.mp3", 5, Some(1000), "-rw-r--r--") {
                CacheLookup::Miss(path) => path,
                other => panic!("expected Miss, got {other:?}"),
            };
            std::fs::write(&p, b"audio").unwrap();
            session_path = p.parent().unwrap().to_path_buf();

            cache.record_cached(pid_a, "/music/track.mp3", "track.mp3", 5, Some(1000), "-rw-r--r--", p.clone());

            // Same name + metadata on same profile/path -> Hit
            assert_eq!(
                cache.lookup_or_prepare(pid_a, "/music/track.mp3", "track.mp3", 5, Some(1000), "-rw-r--r--"),
                CacheLookup::Hit(p.clone())
            );
            // Same filename on different server -> Miss with distinct local path
            let p_other = match cache.lookup_or_prepare(pid_b, "/music/track.mp3", "track.mp3", 5, Some(1000), "-rw-r--r--") {
                CacheLookup::Miss(path) => path,
                other => panic!("expected Miss for different profile, got {other:?}"),
            };
            assert_ne!(p_other, p);
            // Changed size -> Stale
            assert_eq!(
                cache.lookup_or_prepare(pid_a, "/music/track.mp3", "track.mp3", 6, Some(1000), "-rw-r--r--"),
                CacheLookup::Stale(p.clone())
            );
            // Changed mtime -> Stale
            assert_eq!(
                cache.lookup_or_prepare(pid_a, "/music/track.mp3", "track.mp3", 5, Some(1001), "-rw-r--r--"),
                CacheLookup::Stale(p.clone())
            );
            // Changed permissions -> Stale
            assert_eq!(
                cache.lookup_or_prepare(pid_a, "/music/track.mp3", "track.mp3", 5, Some(1000), "-rwxr--r--"),
                CacheLookup::Stale(p.clone())
            );
            assert!(p.exists());
        }
        assert!(!session_path.exists(), "Drop must delete session cache dir");
    }
}
