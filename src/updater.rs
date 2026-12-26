#[cfg(windows)]
use anyhow::anyhow;
use anyhow::{bail, Result};
use serde::Deserialize;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const GITHUB_REPO: &str = "thetimeuser/rct-rust";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallMode {
    Portable(PathBuf),
    Installed(PathBuf),
}

impl InstallMode {
    pub fn detect() -> Self {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rct_rust.exe"));
        if let Some(dir) = exe.parent()
            && dir.join("install_manifest.json").is_file()
        {
            return Self::Installed(dir.to_path_buf());
        }
        Self::Portable(exe)
    }

    pub fn is_installed(&self) -> bool {
        matches!(self, Self::Installed(_))
    }
}

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub version: String,
    pub portable_url: Option<String>,
    pub portable_name: Option<String>,
    pub stable_url: Option<String>,
    pub stable_name: Option<String>,
    pub sha256sums_url: Option<String>,
}

impl ReleaseInfo {
    pub fn asset_for_mode(&self, mode: &InstallMode) -> Option<(&str, &str)> {
        match mode {
            InstallMode::Portable(_) => self
                .portable_url
                .as_deref()
                .zip(self.portable_name.as_deref()),
            InstallMode::Installed(_) => self
                .stable_url
                .as_deref()
                .zip(self.stable_name.as_deref())
                .or_else(|| {
                    self.portable_url
                        .as_deref()
                        .zip(self.portable_name.as_deref())
                }),
        }
    }
}

pub fn parse_semver(s: &str) -> Option<(u32, u32, u32, u8, u32)> {
    let clean = s.trim().trim_start_matches(['v', 'V']);
    let core = clean.split('+').next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch_raw = parts.next().unwrap_or("0");
    let digit_end = patch_raw
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(patch_raw.len());
    let patch = patch_raw[..digit_end].parse::<u32>().ok()?;
    let mut suffix_owned = patch_raw[digit_end..].to_owned();
    for extra in parts {
        suffix_owned.push('.');
        suffix_owned.push_str(extra);
    }
    let suffix = suffix_owned.trim_start_matches(['-', '_', '+']);
    if suffix.is_empty() {
        return Some((major, minor, patch, 1, 0));
    }
    let prefix: String = suffix.chars().take(3).collect();
    if prefix.eq_ignore_ascii_case("fix") {
        let rest: String = suffix.chars().skip(3).collect();
        let n = if rest.is_empty() {
            1
        } else {
            rest.parse::<u32>().unwrap_or(1)
        };
        Some((major, minor, patch, 2, n))
    } else if suffix.to_ascii_lowercase().starts_with("alpha")
        || suffix.to_ascii_lowercase().starts_with("beta")
        || suffix.to_ascii_lowercase().starts_with("rc")
    {
        let num: u32 = suffix
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|p| p.parse::<u32>().ok())
            .next_back()
            .unwrap_or(0);
        Some((major, minor, patch, 0, num))
    } else {
        Some((major, minor, patch, 1, 0))
    }
}

pub fn is_newer(remote: &str, current: &str) -> bool {
    match (parse_semver(remote), parse_semver(current)) {
        (Some(r), Some(c)) => r > c,
        _ => false,
    }
}

// ─── Pure-Rust SHA-256 (FIPS 180-4) ─────────────────────────────────────────

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub struct Sha256Hasher {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Default for Sha256Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256Hasher {
    pub fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len += data.len() as u64;
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let blk = self.buf;
                self.compress(&blk);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let blk: [u8; 64] = data[..64].try_into().unwrap();
            self.compress(&blk);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub fn finish_hex(mut self) -> String {
        let bit_len = self.total_len * 8;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let blk = self.buf;
            self.compress(&blk);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let blk = self.buf;
        self.compress(&blk);

        let mut out = String::with_capacity(64);
        for word in self.state {
            use std::fmt::Write;
            let _ = write!(&mut out, "{word:08x}");
        }
        out
    }
}

#[cfg(test)]
pub fn sha256_bytes(data: &[u8]) -> String {
    let mut h = Sha256Hasher::new();
    h.update(data);
    h.finish_hex()
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256Hasher::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finish_hex())
}

// ─── GitHub Releases via Native WinHTTP ─────────────────────────────────────

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_https_url(url: &str) -> Result<(String, u16, String, bool)> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| anyhow::anyhow!("only HTTPS URLs are permitted: {url}"))?;
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) => (h.to_owned(), p.parse::<u16>().unwrap_or(443)),
        None => (host_port.to_owned(), 443),
    };
    Ok((host, port, path.to_owned(), true))
}

#[cfg(windows)]
fn winhttp_get_stream(
    url: &str,
    accept: &str,
    mut on_chunk: impl FnMut(&[u8], u64, u64) -> Result<()>,
) -> Result<()> {
    use std::ffi::c_void;
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
        WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
        WinHttpSetOption, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
        WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
        WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    };
    use windows::core::{HSTRING, PCWSTR};

    let (host, port, path, secure) = parse_https_url(url)?;
    let ua = HSTRING::from("RCT-Rust-Updater/1.0");
    let host_w = HSTRING::from(host);
    let verb_w = HSTRING::from("GET");
    let path_w = HSTRING::from(path);
    let headers_w = HSTRING::from(format!("Accept: {accept}\r\n"));

    unsafe {
        let session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err(anyhow!("WinHttpOpen failed"));
        }

        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        let policy_bytes = policy.to_le_bytes();
        let _ = WinHttpSetOption(
            Some(session),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy_bytes),
        );

        let connect = WinHttpConnect(session, PCWSTR(host_w.as_ptr()), port, 0);
        if connect.is_null() {
            let _ = WinHttpCloseHandle(session);
            return Err(anyhow!("WinHttpConnect failed"));
        }

        let flags = if secure { WINHTTP_FLAG_SECURE } else { windows::Win32::Networking::WinHttp::WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let req = WinHttpOpenRequest(
            connect,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err(anyhow!("WinHttpOpenRequest failed"));
        }

        let res = (|| -> Result<()> {
            let header_slice: &[u16] = &headers_w;
            WinHttpSendRequest(
                req,
                Some(header_slice),
                None,
                0,
                0,
                0,
            )?;
            WinHttpReceiveResponse(req, std::ptr::null_mut())?;

            let mut status_code: u32 = 0;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status_code as *mut u32).cast::<c_void>()),
                &mut status_len,
                std::ptr::null_mut(),
            )?;
            if !(200..300).contains(&status_code) {
                bail!("HTTP {status_code}");
            }

            let mut content_len: u32 = 0;
            let mut cl_len = std::mem::size_of::<u32>() as u32;
            let total_bytes = if WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut content_len as *mut u32).cast::<c_void>()),
                &mut cl_len,
                std::ptr::null_mut(),
            )
            .is_ok()
            {
                content_len as u64
            } else {
                0
            };

            let mut done = 0u64;
            let mut buf = vec![0u8; 65536];
            loop {
                let mut avail: u32 = 0;
                WinHttpQueryDataAvailable(req, &mut avail)?;
                if avail == 0 {
                    break;
                }
                let to_read = (avail as usize).min(buf.len()) as u32;
                let mut read: u32 = 0;
                WinHttpReadData(req, buf.as_mut_ptr().cast::<c_void>(), to_read, &mut read)?;
                if read == 0 {
                    break;
                }
                done += read as u64;
                on_chunk(&buf[..read as usize], done, total_bytes)?;
            }
            Ok(())
        })();

        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(connect);
        let _ = WinHttpCloseHandle(session);
        res
    }
}

#[cfg(not(windows))]
fn winhttp_get_stream(
    _url: &str,
    _accept: &str,
    _on_chunk: impl FnMut(&[u8], u64, u64) -> Result<()>,
) -> Result<()> {
    bail!("updater requires Windows WinHTTP")
}

pub fn fetch_latest_release() -> Result<ReleaseInfo> {
    let url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest");
    let mut body = Vec::new();
    winhttp_get_stream(&url, "application/vnd.github+json", |chunk, _, _| {
        body.extend_from_slice(chunk);
        Ok(())
    })?;
    let gh: GhRelease = serde_json::from_slice(&body)?;
    let version = gh.tag_name.trim_start_matches(['v', 'V']).to_owned();

    let mut portable = None;
    let mut stable = None;
    let mut fallback_exe = None;
    let mut sha256sums_url = None;

    for a in gh.assets {
        let low = a.name.to_lowercase();
        if low == "sha256sums.txt" {
            sha256sums_url = Some(a.browser_download_url);
        } else if low.ends_with("_portable.exe") {
            portable = Some((a.browser_download_url, a.name));
        } else if low.ends_with("_stable.exe") {
            stable = Some((a.browser_download_url, a.name));
        } else if low.ends_with(".exe") && fallback_exe.is_none() {
            fallback_exe = Some((a.browser_download_url, a.name));
        }
    }

    if portable.is_none() {
        portable = fallback_exe;
    }

    Ok(ReleaseInfo {
        version,
        portable_url: portable.as_ref().map(|p| p.0.clone()),
        portable_name: portable.as_ref().map(|p| p.1.clone()),
        stable_url: stable.as_ref().map(|s| s.0.clone()),
        stable_name: stable.as_ref().map(|s| s.1.clone()),
        sha256sums_url,
    })
}

pub fn download_file_with_progress(
    url: &str,
    dest: &Path,
    on_progress: impl Fn(u64, u64),
) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::File::create(dest)?;
    let res = winhttp_get_stream(url, "application/octet-stream", |chunk, done, total| {
        file.write_all(chunk)?;
        on_progress(done, total);
        Ok(())
    });
    if res.is_err() {
        drop(file);
        let _ = std::fs::remove_file(dest);
    }
    res
}

pub fn verify_asset_sha256(sums_url: &str, asset_name: &str, file_path: &Path) -> Result<()> {
    let mut body = Vec::new();
    winhttp_get_stream(sums_url, "text/plain", |chunk, _, _| {
        body.extend_from_slice(chunk);
        Ok(())
    })?;
    let text = String::from_utf8_lossy(&body);
    let expected = text.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name.eq_ignore_ascii_case(asset_name) {
            Some(hash.to_lowercase())
        } else {
            None
        }
    });
    let Some(exp) = expected else {
        bail!("SHA-256 entry for {asset_name} is missing from SHA256SUMS.txt");
    };
    let actual = sha256_file(file_path)?;
    if actual != exp {
        bail!("SHA-256 mismatch for {asset_name}: expected {exp}, got {actual}");
    }
    Ok(())
}

#[cfg(windows)]
pub fn apply_update_and_relaunch(mode: &InstallMode, downloaded_path: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let pid = std::process::id();

    match mode {
        InstallMode::Portable(current_exe) => {
            let ps_path = std::env::temp_dir().join(format!("rct_apply_update_{pid}.ps1"));
            let dl_esc = downloaded_path.to_string_lossy().replace('\'', "''");
            let cur_esc = current_exe.to_string_lossy().replace('\'', "''");
            let script = format!(
                "$pidToWait = {pid}\r\n\
                 $src = '{dl_esc}'\r\n\
                 $dst = '{cur_esc}'\r\n\
                 for ($i = 0; $i -lt 60; $i++) {{\r\n\
                   if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) {{ break }}\r\n\
                   Start-Sleep -Milliseconds 250\r\n\
                 }}\r\n\
                 $moved = $false\r\n\
                 for ($i = 0; $i -lt 25; $i++) {{\r\n\
                   try {{ Move-Item -Force -Path $src -Destination $dst -ErrorAction Stop; $moved = $true; break }}\r\n\
                   catch {{ Start-Sleep -Milliseconds 300 }}\r\n\
                 }}\r\n\
                 if ($moved -and (Test-Path $dst)) {{\r\n\
                   Start-Process -FilePath $dst\r\n\
                 }} else {{\r\n\
                   Add-Type -AssemblyName System.Windows.Forms\r\n\
                   [System.Windows.Forms.MessageBox]::Show('Failed to replace RCT executable during update. Please close RCT and install manually.', 'RCT Update Error')\r\n\
                 }}\r\n\
                 Remove-Item -Force -Path $PSCommandPath -ErrorAction SilentlyContinue\r\n"
            );
            std::fs::write(&ps_path, script)?;
            std::process::Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-WindowStyle",
                    "Hidden",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(&ps_path)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()?;
        }
        InstallMode::Installed(install_dir) => {
            std::process::Command::new(downloaded_path)
                .arg("--silent-update")
                .arg(install_dir)
                .arg("--wait-pid")
                .arg(pid.to_string())
                .arg("--relaunch")
                .spawn()?;
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn apply_update_and_relaunch(_mode: &InstallMode, _downloaded_path: &Path) -> Result<()> {
    bail!("self-update is Windows-only")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_nist_vectors() {
        assert_eq!(
            sha256_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn semver_comparison_works() {
        assert_eq!(parse_semver("v0.1.2"), Some((0, 1, 2, 1, 0)));
        assert_eq!(parse_semver("v0.1.2fix"), Some((0, 1, 2, 2, 1)));
        assert_eq!(parse_semver("0.1.2fix2"), Some((0, 1, 2, 2, 2)));
        assert_eq!(parse_semver("1.4.0-beta.1"), Some((1, 4, 0, 0, 1)));
        // Must never panic on non-ASCII UTF-8 suffix
        assert!(parse_semver("0.2.0яя").is_some());
        assert!(is_newer("0.3.0", "0.3.0-beta.1"));
        assert!(is_newer("v0.1.2", "0.1.1"));
        assert!(is_newer("v0.1.2fix", "0.1.2"));
        assert!(is_newer("0.1.2fix2", "0.1.2fix"));
        assert!(is_newer("0.1.3", "0.1.2fix"));
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(!is_newer("v0.1.2fix", "0.1.2fix"));
        assert!(!is_newer("v0.1.1", "0.1.1"));
        assert!(!is_newer("0.1.0", "0.1.1"));
        assert!(parse_https_url("http://example.com/a").is_err());
        assert!(parse_https_url("https://example.com/a").is_ok());
    }
}
