#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[path = "../brand_icon.rs"]
mod brand_icon;

use anyhow::{bail, Result};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Pos2, Rect,
    Sense, Stroke, Vec2, Visuals,
};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::Instant;

include!(concat!(env!("OUT_DIR"), "/installer_meta.rs"));

const PAYLOAD_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/installer_payload.gz"));
const ICON_ICO: &[u8] = include_bytes!("../../assets/logo.ico");
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(windows)]
const UNINSTALL_REG_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\RCT-Rust";
#[cfg(windows)]
const APP_DISPLAY_NAME: &str = "RCT — Remote Control Terminal";

const BG_SIDEBAR: Color32 = Color32::from_rgb(13, 18, 28); // #0D121C
const BG_MAIN: Color32 = Color32::from_rgb(17, 23, 34); // #111722
const BG_CARD: Color32 = Color32::from_rgb(21, 29, 43); // #151D2B
const BG_INPUT: Color32 = Color32::from_rgb(11, 15, 22); // #0B0F16
const BORDER_SUBTLE: Color32 = Color32::from_rgb(30, 40, 55); // #1E2837
const BORDER_STRONG: Color32 = Color32::from_rgb(47, 62, 84); // #2F3E54
const TEXT_PRIMARY: Color32 = Color32::from_rgb(230, 237, 243);
const TEXT_MUTED: Color32 = Color32::from_rgb(138, 154, 176);
const ACCENT_BLUE: Color32 = Color32::from_rgb(37, 99, 235);
const ACCENT_BLUE_LIGHT: Color32 = Color32::from_rgb(96, 165, 250);
const ACCENT_EMERALD: Color32 = Color32::from_rgb(34, 197, 94);
const ACCENT_RED: Color32 = Color32::from_rgb(239, 68, 68);
const CLOSE_HOVER: Color32 = Color32::from_rgb(225, 29, 72);

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct InstallManifest {
    version: String,
    install_dir: String,
    files: BTreeMap<String, String>,
}

fn sha256_bytes(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for block in padded.as_chunks::<64>().0 {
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
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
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
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }
    let mut out = String::with_capacity(64);
    for word in state {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

fn sha256_file(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(sha256_bytes(&bytes))
}

fn default_install_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    base.join("Programs").join("RCT")
}

/// Ensures user-picked folders get their own `\RCT` subdirectory so uninstall never touches unrelated files.
fn ensure_rct_subdir(dir: &Path) -> PathBuf {
    let ends_with_rct = dir
        .file_name()
        .map(|n| n.to_string_lossy().eq_ignore_ascii_case("rct"))
        .unwrap_or(false);
    if ends_with_rct {
        dir.to_path_buf()
    } else {
        dir.join("RCT")
    }
}

fn start_menu_shortcut_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join(r"Microsoft\Windows\Start Menu\Programs")
            .join("RCT.lnk"),
    )
}

fn desktop_shortcut_path() -> Option<PathBuf> {
    let profile = std::env::var_os("USERPROFILE")?;
    Some(PathBuf::from(profile).join("Desktop").join("RCT.lnk"))
}

fn required_space_mb() -> u64 {
    let raw = PAYLOAD_EXE_SIZE.saturating_add(ICON_ICO.len() as u64).saturating_mul(2);
    (raw / (1024 * 1024)).max(12)
}

fn format_gb(bytes: u64) -> String {
    format!("{:.1}", (bytes as f64) / (1024.0 * 1024.0 * 1024.0))
}

fn drive_root_for(path_str: &str) -> String {
    let trimmed = path_str.trim();
    #[cfg(windows)]
    {
        if trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
            let letter = trimmed.as_bytes()[0] as char;
            return format!("{letter}:\\");
        }
        r"C:\".to_owned()
    }
    #[cfg(not(windows))]
    {
        let _ = trimmed;
        "/".to_owned()
    }
}

#[cfg(windows)]
fn query_free_disk_bytes(drive_root: &str) -> Option<u64> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let w = HSTRING::from(drive_root);
    let mut avail: u64 = 0;
    unsafe {
        GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut avail), None, None).ok()?;
    }
    Some(avail)
}

#[cfg(not(windows))]
fn query_free_disk_bytes(_drive_root: &str) -> Option<u64> {
    None
}

fn apply_differential_sync(
    install_dir: &Path,
    new_version: &str,
    new_files: BTreeMap<String, Vec<u8>>,
) -> Result<(usize, usize)> {
    std::fs::create_dir_all(install_dir)?;
    let manifest_path = install_dir.join("install_manifest.json");
    let old_manifest: Option<InstallManifest> = std::fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());

    let mut removed = 0usize;
    if let Some(old) = old_manifest {
        for old_rel in old.files.keys() {
            if !new_files.contains_key(old_rel) {
                let p = install_dir.join(old_rel);
                if p.is_file() {
                    let _ = std::fs::remove_file(&p);
                    removed += 1;
                }
            }
        }
    }

    let mut manifest = InstallManifest {
        version: new_version.to_owned(),
        install_dir: install_dir.display().to_string(),
        files: BTreeMap::new(),
    };
    let mut updated = 0usize;

    for (rel, bytes) in new_files {
        let new_hash = sha256_bytes(&bytes);
        let target = install_dir.join(&rel);
        let current_hash = sha256_file(&target);
        if current_hash.as_deref() != Some(new_hash.as_str()) {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let tmp = install_dir.join(format!("{rel}.tmp"));
            std::fs::write(&tmp, &bytes)?;
            let mut written = false;
            for _ in 0..20 {
                if std::fs::rename(&tmp, &target).is_ok() {
                    written = true;
                    break;
                }
                let _ = std::fs::remove_file(&target);
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            if !written {
                let _ = std::fs::remove_file(&tmp);
                bail!("failed to replace {}", target.display());
            }
            updated += 1;
        }
        manifest.files.insert(rel, new_hash);
    }

    let manifest_json = serde_json::to_vec_pretty(&manifest)?;
    std::fs::write(&manifest_path, manifest_json)?;
    Ok((updated, removed))
}

fn decompress_payload() -> Result<Vec<u8>> {
    let mut decoder = GzDecoder::new(PAYLOAD_GZ);
    let mut out = Vec::new();
    decoder.read_to_end(&mut out)?;
    if out.is_empty() {
        bail!("installer payload is empty (build with RCT_INSTALLER_PAYLOAD set)");
    }
    if !PAYLOAD_EXE_SHA256.is_empty() {
        let actual = sha256_bytes(&out);
        if actual != PAYLOAD_EXE_SHA256.to_lowercase() {
            bail!("payload SHA-256 mismatch");
        }
    }
    Ok(out)
}

#[cfg(windows)]
fn wait_for_pid(pid: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    if pid == 0 {
        return;
    }
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(handle, 15_000);
            let _ = CloseHandle(handle);
        }
    }
}

#[cfg(not(windows))]
fn wait_for_pid(_pid: u32) {}

#[cfg(windows)]
fn write_uninstall_registry(install_dir: &Path, version: &str, est_kb: u32) -> Result<()> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
        REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    fn set_sz(hkey: HKEY, name: &str, value: &str) {
        let name_w = HSTRING::from(name);
        let val_w = HSTRING::from(value);
        let bytes = unsafe {
            std::slice::from_raw_parts(val_w.as_ptr().cast::<u8>(), (val_w.len() + 1) * 2)
        };
        unsafe {
            let _ = RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), None, REG_SZ, Some(bytes));
        }
    }

    fn set_dword(hkey: HKEY, name: &str, value: u32) {
        let name_w = HSTRING::from(name);
        let bytes = value.to_le_bytes();
        unsafe {
            let _ = RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), None, REG_DWORD, Some(&bytes));
        }
    }

    let key_w = HSTRING::from(UNINSTALL_REG_KEY);
    let mut hkey = HKEY::default();
    unsafe {
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        );
        if rc.is_err() {
            bail!("RegCreateKeyExW failed: {:?}", rc);
        }

        let ico = install_dir.join("logo.ico");
        let uninst = install_dir.join("uninstall.exe");
        set_sz(hkey, "DisplayName", APP_DISPLAY_NAME);
        set_sz(hkey, "DisplayVersion", version);
        set_sz(hkey, "Publisher", "thetimeuser");
        set_sz(hkey, "InstallLocation", &install_dir.display().to_string());
        set_sz(hkey, "DisplayIcon", &ico.display().to_string());
        set_sz(
            hkey,
            "UninstallString",
            &format!("\"{}\" --uninstall", uninst.display()),
        );
        set_sz(
            hkey,
            "QuietUninstallString",
            &format!("\"{}\" --uninstall --quiet", uninst.display()),
        );
        set_sz(
            hkey,
            "URLInfoAbout",
            "https://github.com/thetimeuser/rct-rust",
        );
        set_dword(hkey, "NoModify", 1);
        set_dword(hkey, "NoRepair", 1);
        set_dword(hkey, "EstimatedSize", est_kb);

        let _ = RegCloseKey(hkey);
    }
    Ok(())
}

#[cfg(not(windows))]
fn write_uninstall_registry(_install_dir: &Path, _version: &str, _est_kb: u32) -> Result<()> {
    Ok(())
}

#[cfg(windows)]
fn delete_uninstall_registry() {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
    let key_w = HSTRING::from(UNINSTALL_REG_KEY);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()));
    }
}

#[cfg(not(windows))]
fn delete_uninstall_registry() {}

#[cfg(windows)]
fn create_shortcut(
    lnk_path: &Path,
    target_exe: &Path,
    work_dir: &Path,
    icon_ico: &Path,
) -> Result<()> {
    use windows::core::{Interface, HSTRING, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

    if let Some(parent) = lnk_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let need_uninit = hr.is_ok();
        let res = (|| -> Result<()> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let target_w = HSTRING::from(target_exe.as_os_str());
            let work_w = HSTRING::from(work_dir.as_os_str());
            let icon_w = HSTRING::from(icon_ico.as_os_str());
            let desc_w = HSTRING::from("RCT — SSH & SFTP Client");
            link.SetPath(PCWSTR(target_w.as_ptr()))?;
            link.SetWorkingDirectory(PCWSTR(work_w.as_ptr()))?;
            link.SetIconLocation(PCWSTR(icon_w.as_ptr()), 0)?;
            link.SetDescription(PCWSTR(desc_w.as_ptr()))?;

            let persist: IPersistFile = link.cast()?;
            let lnk_w = HSTRING::from(lnk_path.as_os_str());
            persist.Save(PCWSTR(lnk_w.as_ptr()), true)?;
            Ok(())
        })();
        if need_uninit {
            CoUninitialize();
        }
        res
    }
}

#[cfg(not(windows))]
fn create_shortcut(
    _lnk_path: &Path,
    _target_exe: &Path,
    _work_dir: &Path,
    _icon_ico: &Path,
) -> Result<()> {
    Ok(())
}

fn perform_install(
    install_dir: &Path,
    create_start_menu: bool,
    create_desktop: bool,
) -> Result<(usize, usize)> {
    let exe_bytes = decompress_payload()?;
    let self_bytes = std::fs::read(std::env::current_exe()?)?;
    let mut files = BTreeMap::new();
    files.insert("rct.exe".to_owned(), exe_bytes);
    files.insert("logo.ico".to_owned(), ICON_ICO.to_vec());
    files.insert("uninstall.exe".to_owned(), self_bytes);

    let est_kb = ((PAYLOAD_EXE_SIZE + ICON_ICO.len() as u64) / 1024).max(1024) as u32;
    let res = apply_differential_sync(install_dir, APP_VERSION, files)?;
    write_uninstall_registry(install_dir, APP_VERSION, est_kb)?;

    let target_exe = install_dir.join("rct.exe");
    let ico = install_dir.join("logo.ico");
    if create_start_menu && let Some(lnk) = start_menu_shortcut_path() {
        let _ = create_shortcut(&lnk, &target_exe, install_dir, &ico);
    }
    if create_desktop && let Some(lnk) = desktop_shortcut_path() {
        let _ = create_shortcut(&lnk, &target_exe, install_dir, &ico);
    }
    Ok(res)
}

fn perform_uninstall(install_dir: &Path) {
    if let Some(lnk) = start_menu_shortcut_path() {
        let _ = std::fs::remove_file(lnk);
    }
    if let Some(lnk) = desktop_shortcut_path() {
        let _ = std::fs::remove_file(lnk);
    }
    delete_uninstall_registry();

    let manifest_path = install_dir.join("install_manifest.json");
    if let Ok(text) = std::fs::read_to_string(&manifest_path)
        && let Ok(manifest) = serde_json::from_str::<InstallManifest>(&text)
    {
        for rel in manifest.files.keys() {
            if rel.eq_ignore_ascii_case("uninstall.exe") {
                continue;
            }
            let _ = std::fs::remove_file(install_dir.join(rel));
        }
    }
    let _ = std::fs::remove_file(&manifest_path);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let dir_esc = install_dir.to_string_lossy().replace('\'', "''");
        let ps = format!(
            "Start-Sleep -Milliseconds 600; Remove-Item -Force -Path '{dir_esc}\\uninstall.exe' -ErrorAction SilentlyContinue; if ((Test-Path '{dir_esc}') -and (@(Get-ChildItem -Force -Path '{dir_esc}').Count -eq 0)) {{ Remove-Item -Force -Path '{dir_esc}' -ErrorAction SilentlyContinue }}"
        );
        let _ = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for path in [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("win_ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "win_ui".to_owned());
            break;
        }
    }
    for path in [
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("win_mono".to_owned(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, "win_mono".to_owned());
            break;
        }
    }
    ctx.set_fonts(fonts);
}

fn install_dark_theme(ctx: &egui::Context) {
    let apply = |style: &mut egui::Style| {
        let mut visuals = Visuals::dark();
        visuals.dark_mode = true;
        visuals.panel_fill = BG_MAIN;
        visuals.window_fill = BG_CARD;
        visuals.extreme_bg_color = BG_INPUT;
        visuals.faint_bg_color = BG_CARD;
        visuals.override_text_color = Some(TEXT_PRIMARY);
        visuals.widgets.inactive.bg_fill = BG_CARD;
        visuals.widgets.inactive.weak_bg_fill = BG_CARD;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(30, 41, 59);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT_BLUE_LIGHT);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.widgets.active.bg_fill = ACCENT_BLUE;
        visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_BLUE_LIGHT);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.selection.bg_fill = ACCENT_BLUE;
        visuals.selection.stroke = Stroke::new(1.0, ACCENT_BLUE_LIGHT);
        style.visuals = visuals;
    };
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, apply);
    ctx.style_mut_of(egui::Theme::Light, apply);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Config,
    Installing,
    Done,
}

enum InstallResult {
    Ok(usize, usize),
    Err(String),
}

struct InstallerApp {
    english: bool,
    step: Step,
    step_anim_at: Instant,
    install_dir: String,
    cached_drive_root: String,
    cached_free_bytes: Option<u64>,
    start_menu: bool,
    desktop: bool,
    launch_after: bool,
    error: Option<String>,
    summary: Option<String>,
    install_rx: Option<mpsc::Receiver<InstallResult>>,
    install_started_at: Option<Instant>,
    req_mb: u64,
}

impl InstallerApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        install_dark_theme(&cc.egui_ctx);
        let dir = default_install_dir().display().to_string();
        let root = drive_root_for(&dir);
        let free = query_free_disk_bytes(&root);
        let past = Instant::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        Self {
            english: false,
            step: Step::Config,
            step_anim_at: past,
            install_dir: dir,
            cached_drive_root: root,
            cached_free_bytes: free,
            start_menu: true,
            desktop: true,
            launch_after: true,
            error: None,
            summary: None,
            install_rx: None,
            install_started_at: None,
            req_mb: required_space_mb(),
        }
    }

    fn t<'a>(&self, ru: &'a str, en: &'a str) -> &'a str {
        if self.english { en } else { ru }
    }

    fn set_step(&mut self, next: Step) {
        if self.step != next {
            self.step = next;
            self.step_anim_at = Instant::now();
        }
    }

    fn refresh_free_space_if_drive_changed(&mut self) {
        let root = drive_root_for(&self.install_dir);
        if root != self.cached_drive_root {
            self.cached_free_bytes = query_free_disk_bytes(&root);
            self.cached_drive_root = root;
        }
    }

    fn start_install(&mut self, ctx: egui::Context) {
        self.error = None;
        self.set_step(Step::Installing);
        self.install_started_at = Some(Instant::now());

        let dir = PathBuf::from(self.install_dir.trim());
        let sm = self.start_menu;
        let dk = self.desktop;
        let launch = self.launch_after;
        let (tx, rx) = mpsc::channel();
        self.install_rx = Some(rx);

        std::thread::spawn(move || {
            let res = perform_install(&dir, sm, dk);
            let msg = match res {
                Ok((updated, removed)) => {
                    if launch {
                        let _ = std::process::Command::new(dir.join("rct.exe")).spawn();
                    }
                    InstallResult::Ok(updated, removed)
                }
                Err(e) => InstallResult::Err(e.to_string()),
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
    }

    fn poll_install(&mut self) {
        let done_msg = self
            .install_rx
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());
        if let Some(msg) = done_msg {
            self.install_rx = None;
            match msg {
                InstallResult::Ok(updated, removed) => {
                    self.summary = Some(format!(
                        "{}: {updated}  •  {}: {removed}",
                        self.t("Обновлено файлов", "Files updated"),
                        self.t("Удалено устаревших", "Obsolete removed")
                    ));
                    self.set_step(Step::Done);
                }
                InstallResult::Err(e) => {
                    self.error = Some(e);
                    self.set_step(Step::Config);
                }
            }
        }
    }
}

fn draw_checkbox_row(ui: &mut egui::Ui, checked: &mut bool, label: &str) {
    let h = 24.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::click());
    if resp.clicked() {
        *checked = !*checked;
    }
    let p = ui.painter_at(rect);
    let box_r = Rect::from_center_size(Pos2::new(rect.min.x + 9.0, rect.center().y), Vec2::splat(16.0));
    if *checked {
        p.rect_filled(box_r, CornerRadius::same(4), ACCENT_BLUE);
        p.rect_stroke(box_r, CornerRadius::same(4), Stroke::new(1.0, ACCENT_BLUE_LIGHT), egui::StrokeKind::Inside);
        let c = box_r.center();
        p.line_segment(
            [Pos2::new(c.x - 3.6, c.y + 0.1), Pos2::new(c.x - 1.0, c.y + 2.8)],
            Stroke::new(1.8, Color32::WHITE),
        );
        p.line_segment(
            [Pos2::new(c.x - 1.0, c.y + 2.8), Pos2::new(c.x + 3.8, c.y - 2.6)],
            Stroke::new(1.8, Color32::WHITE),
        );
    } else {
        p.rect_filled(box_r, CornerRadius::same(4), BG_INPUT);
        p.rect_stroke(
            box_r,
            CornerRadius::same(4),
            Stroke::new(1.0, if resp.hovered() { ACCENT_BLUE_LIGHT } else { BORDER_STRONG }),
            egui::StrokeKind::Inside,
        );
    }
    p.text(
        Pos2::new(box_r.max.x + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.8),
        if resp.hovered() { Color32::WHITE } else { TEXT_PRIMARY },
    );
}

fn draw_folder_mini_icon(p: &egui::Painter, c: Pos2, col: Color32) {
    let body = Rect::from_center_size(Pos2::new(c.x, c.y + 1.0), Vec2::new(13.0, 9.0));
    let tab = Rect::from_min_size(Pos2::new(body.min.x, body.min.y - 2.2), Vec2::new(5.5, 2.5));
    p.rect_stroke(body, CornerRadius::same(1), Stroke::new(1.2, col), egui::StrokeKind::Inside);
    p.rect_filled(tab, CornerRadius::same(1), col);
}

fn draw_download_mini_icon(p: &egui::Painter, c: Pos2, col: Color32) {
    let s = Stroke::new(1.5, col);
    p.line_segment([Pos2::new(c.x, c.y - 5.0), Pos2::new(c.x, c.y + 2.0)], s);
    p.line_segment([Pos2::new(c.x - 3.2, c.y - 0.8), Pos2::new(c.x, c.y + 2.3)], s);
    p.line_segment([Pos2::new(c.x + 3.2, c.y - 0.8), Pos2::new(c.x, c.y + 2.3)], s);
    p.line_segment([Pos2::new(c.x - 5.0, c.y + 5.0), Pos2::new(c.x + 5.0, c.y + 5.0)], s);
}

impl eframe::App for InstallerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_install();
        self.refresh_free_space_if_drive_changed();

        let full = ctx.content_rect();
        let sidebar_w = 264.0_f32;
        let sidebar_rect = Rect::from_min_max(full.min, Pos2::new(full.min.x + sidebar_w, full.max.y));
        let right_rect = Rect::from_min_max(Pos2::new(sidebar_rect.max.x, full.min.y), full.max);

        // ── Left Hero Sidebar ──
        let sp = ui.painter_at(sidebar_rect);
        sp.rect_filled(sidebar_rect, CornerRadius::ZERO, BG_SIDEBAR);
        sp.line_segment(
            [Pos2::new(sidebar_rect.max.x - 0.5, sidebar_rect.min.y), Pos2::new(sidebar_rect.max.x - 0.5, sidebar_rect.max.y)],
            Stroke::new(1.0, BORDER_SUBTLE),
        );

        let logo_center = Pos2::new(sidebar_rect.center().x, sidebar_rect.min.y + 150.0);
        // Subtle cyan + violet ambient glow behind logo (matches mockup)
        for (r, a) in [(98.0, 12u8), (72.0, 18), (50.0, 26)] {
            sp.circle_filled(
                Pos2::new(logo_center.x - 10.0, logo_center.y - 8.0),
                r,
                Color32::from_rgba_unmultiplied(34, 211, 238, a),
            );
            sp.circle_filled(
                Pos2::new(logo_center.x + 12.0, logo_center.y + 14.0),
                r * 0.9,
                Color32::from_rgba_unmultiplied(168, 85, 247, a),
            );
        }
        if let Some(tex) = brand_icon::logo_texture(&ctx) {
            let lrect = Rect::from_center_size(logo_center, Vec2::splat(118.0));
            sp.image(
                tex.id(),
                lrect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }

        // Brand row: "RCT" + version badge
        let title_y = logo_center.y + 92.0;
        let title_gal = ui.fonts_mut(|f| {
            f.layout_no_wrap("RCT".to_owned(), FontId::proportional(26.0), Color32::WHITE)
        });
        let ver_text = format!("v{APP_VERSION}");
        let ver_gal = ui.fonts_mut(|f| {
            f.layout_no_wrap(ver_text.clone(), FontId::monospace(12.0), TEXT_MUTED)
        });
        let ver_pill_w = ver_gal.size().x + 14.0;
        let total_brand_w = title_gal.size().x + 10.0 + ver_pill_w;
        let bx = sidebar_rect.center().x - total_brand_w * 0.5;
        sp.galley(Pos2::new(bx, title_y - title_gal.size().y * 0.5), title_gal.clone(), Color32::WHITE);
        let pill_rect = Rect::from_center_size(
            Pos2::new(bx + title_gal.size().x + 10.0 + ver_pill_w * 0.5, title_y + 1.0),
            Vec2::new(ver_pill_w, 22.0),
        );
        sp.rect_filled(pill_rect, CornerRadius::same(6), Color32::from_rgb(24, 33, 49));
        sp.rect_stroke(pill_rect, CornerRadius::same(6), Stroke::new(1.0, BORDER_STRONG), egui::StrokeKind::Inside);
        sp.galley(
            Pos2::new(pill_rect.center().x - ver_gal.size().x * 0.5, pill_rect.center().y - ver_gal.size().y * 0.5),
            ver_gal,
            TEXT_MUTED,
        );

        let sub_text = self.t(
            "Клиент SSH и SFTP\nдля Windows",
            "SSH & SFTP Client\nfor Windows",
        );
        sp.text(
            Pos2::new(sidebar_rect.center().x, title_y + 38.0),
            Align2::CENTER_CENTER,
            sub_text,
            FontId::proportional(13.0),
            TEXT_MUTED,
        );

        // Bottom step indicator pinned cleanly
        let step_y = sidebar_rect.max.y - 29.0;
        let s1 = self.t("1. Конфигурация", "1. Setup");
        let s2 = self.t("2. Установка", "2. Install");
        let s3 = self.t("3. Готово", "3. Done");
        let steps_list = [
            (s1, self.step == Step::Config),
            ("•", false),
            (s2, self.step == Step::Installing),
            ("•", false),
            (s3, self.step == Step::Done),
        ];
        let sfont = FontId::proportional(10.8);
        let mut sw_total = 0.0;
        let mut segs = Vec::with_capacity(steps_list.len());
        for (lbl, act) in steps_list {
            let w = ui.fonts_mut(|f| f.layout_no_wrap(lbl.to_owned(), sfont.clone(), Color32::WHITE).size().x);
            sw_total += w + 6.0;
            segs.push((lbl, act, w));
        }
        sw_total -= 6.0;
        let mut sx = sidebar_rect.center().x - sw_total * 0.5;
        for (lbl, act, w) in segs {
            sp.text(
                Pos2::new(sx, step_y),
                Align2::LEFT_CENTER,
                lbl,
                sfont.clone(),
                if act { Color32::WHITE } else { TEXT_MUTED },
            );
            sx += w + 6.0;
        }

        // ── Right Main Panel ──
        let rp = ui.painter_at(right_rect);
        rp.rect_filled(right_rect, CornerRadius::ZERO, BG_MAIN);

        let tb_h = 46.0;
        let footer_h = 58.0;
        let tb_rect = Rect::from_min_max(right_rect.min, Pos2::new(right_rect.max.x, right_rect.min.y + tb_h));
        let footer_rect = Rect::from_min_max(Pos2::new(right_rect.min.x, right_rect.max.y - footer_h), right_rect.max);
        let body_rect = Rect::from_min_max(
            Pos2::new(right_rect.min.x + 28.0, tb_rect.max.y + 24.0),
            Pos2::new(right_rect.max.x - 28.0, footer_rect.min.y - 16.0),
        );

        rp.line_segment(
            [Pos2::new(tb_rect.min.x, tb_rect.max.y - 0.5), Pos2::new(tb_rect.max.x, tb_rect.max.y - 0.5)],
            Stroke::new(1.0, BORDER_SUBTLE),
        );
        rp.line_segment(
            [Pos2::new(footer_rect.min.x, footer_rect.min.y + 0.5), Pos2::new(footer_rect.max.x, footer_rect.min.y + 0.5)],
            Stroke::new(1.0, BORDER_SUBTLE),
        );

        // Top bar: RU / EN pill toggle + window controls
        let lang_pill = Rect::from_center_size(Pos2::new(tb_rect.min.x + 62.0, tb_rect.center().y), Vec2::new(76.0, 26.0));
        let ru_rect = Rect::from_min_max(lang_pill.min + Vec2::splat(2.0), Pos2::new(lang_pill.center().x, lang_pill.max.y - 2.0));
        let en_rect = Rect::from_min_max(Pos2::new(lang_pill.center().x, lang_pill.min.y + 2.0), lang_pill.max - Vec2::splat(2.0));
        let ru_resp = ui.interact(ru_rect, egui::Id::unique("inst_lang_ru"), Sense::click());
        let en_resp = ui.interact(en_rect, egui::Id::unique("inst_lang_en"), Sense::click());
        rp.rect_filled(lang_pill, CornerRadius::same(7), BG_INPUT);
        rp.rect_stroke(lang_pill, CornerRadius::same(7), Stroke::new(1.0, BORDER_SUBTLE), egui::StrokeKind::Inside);
        if !self.english {
            rp.rect_filled(ru_rect, CornerRadius::same(5), Color32::from_rgb(30, 41, 59));
        } else {
            rp.rect_filled(en_rect, CornerRadius::same(5), Color32::from_rgb(30, 41, 59));
        }
        rp.text(ru_rect.center(), Align2::CENTER_CENTER, "RU", FontId::proportional(11.5), if !self.english { Color32::WHITE } else { TEXT_MUTED });
        rp.text(en_rect.center(), Align2::CENTER_CENTER, "EN", FontId::proportional(11.5), if self.english { Color32::WHITE } else { TEXT_MUTED });
        if ru_resp.clicked() {
            self.english = false;
        }
        if en_resp.clicked() {
            self.english = true;
        }

        // Window controls (— □ ×)
        let close_rect = Rect::from_center_size(Pos2::new(tb_rect.max.x - 24.0, tb_rect.center().y), Vec2::new(32.0, 26.0));
        let max_rect = Rect::from_center_size(Pos2::new(close_rect.min.x - 20.0, tb_rect.center().y), Vec2::new(32.0, 26.0));
        let min_rect = Rect::from_center_size(Pos2::new(max_rect.min.x - 20.0, tb_rect.center().y), Vec2::new(32.0, 26.0));
        let close_resp = ui.interact(close_rect, egui::Id::unique("inst_close"), Sense::click());
        let min_resp = ui.interact(min_rect, egui::Id::unique("inst_min"), Sense::click());
        if min_resp.hovered() {
            rp.rect_filled(min_rect, CornerRadius::same(5), BG_CARD);
        }
        rp.line_segment(
            [Pos2::new(min_rect.center().x - 5.0, min_rect.center().y), Pos2::new(min_rect.center().x + 5.0, min_rect.center().y)],
            Stroke::new(1.25, if min_resp.hovered() { Color32::WHITE } else { TEXT_MUTED }),
        );
        rp.rect_stroke(Rect::from_center_size(max_rect.center(), Vec2::splat(8.5)), 1.0, Stroke::new(1.1, Color32::from_rgb(76, 90, 110)), egui::StrokeKind::Inside);
        if close_resp.hovered() {
            rp.rect_filled(close_rect, CornerRadius::same(5), CLOSE_HOVER);
        }
        let cc = close_rect.center();
        let xcol = if close_resp.hovered() { Color32::WHITE } else { TEXT_MUTED };
        rp.line_segment([Pos2::new(cc.x - 4.2, cc.y - 4.2), Pos2::new(cc.x + 4.2, cc.y + 4.2)], Stroke::new(1.25, xcol));
        rp.line_segment([Pos2::new(cc.x + 4.2, cc.y - 4.2), Pos2::new(cc.x - 4.2, cc.y + 4.2)], Stroke::new(1.25, xcol));
        if min_resp.clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if close_resp.clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // Draggable zones (empty titlebar + sidebar)
        let drag_tb = Rect::from_min_max(Pos2::new(lang_pill.max.x + 8.0, tb_rect.min.y), Pos2::new(min_rect.min.x - 6.0, tb_rect.max.y));
        if ui.interact(drag_tb, egui::Id::unique("inst_drag_tb"), Sense::drag()).drag_started()
            || ui.interact(sidebar_rect, egui::Id::unique("inst_drag_sb"), Sense::drag()).drag_started()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }

        // ── Body content ──
        let mut body_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("inst_body")
                .max_rect(body_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        body_ui.set_clip_rect(body_rect);

        match self.step {
            Step::Config => {
                body_ui.label(
                    egui::RichText::new(self.t("Установка", "Installation"))
                        .size(21.0)
                        .strong()
                        .color(Color32::WHITE),
                );
                body_ui.add_space(16.0);
                body_ui.label(
                    egui::RichText::new(self.t("Папка установки", "Installation folder"))
                        .size(12.5)
                        .color(TEXT_MUTED),
                );
                body_ui.add_space(6.0);
                body_ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let browse_w = 104.0;
                    let input_w = (body_rect.width() - browse_w - 8.0).max(160.0);
                    egui::Frame::new()
                        .fill(BG_INPUT)
                        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.add_sized(
                                Vec2::new(input_w - 22.0, 20.0),
                                egui::TextEdit::singleline(&mut self.install_dir)
                                    .frame(egui::Frame::NONE)
                                    .font(FontId::monospace(12.0)),
                            );
                        });

                    let (brect, bresp) = ui.allocate_exact_size(Vec2::new(browse_w, 34.0), Sense::click());
                    let bp = ui.painter_at(brect);
                    bp.rect_filled(
                        brect,
                        CornerRadius::same(8),
                        if bresp.hovered() { Color32::from_rgb(30, 41, 59) } else { BG_CARD },
                    );
                    bp.rect_stroke(
                        brect,
                        CornerRadius::same(8),
                        Stroke::new(1.0, if bresp.hovered() { ACCENT_BLUE_LIGHT } else { BORDER_STRONG }),
                        egui::StrokeKind::Inside,
                    );
                    let fg = if bresp.hovered() { Color32::WHITE } else { TEXT_PRIMARY };
                    draw_folder_mini_icon(&bp, Pos2::new(brect.min.x + 18.0, brect.center().y), fg);
                    bp.text(
                        Pos2::new(brect.min.x + 32.0, brect.center().y),
                        Align2::LEFT_CENTER,
                        self.t("Обзор...", "Browse..."),
                        FontId::proportional(12.5),
                        fg,
                    );
                    if bresp.clicked()
                        && let Some(dir) = rfd::FileDialog::new().pick_folder()
                    {
                        self.install_dir = ensure_rct_subdir(&dir).display().to_string();
                    }
                });

                body_ui.add_space(18.0);
                egui::Frame::new()
                    .fill(BG_CARD)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(16, 14))
                    .show(&mut body_ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 10.0;
                        let l_start = self
                            .t(
                                "Ярлык в меню «Пуск» (поиск Windows)",
                                "Start Menu shortcut (Windows Search)",
                            )
                            .to_owned();
                        let l_desk = self.t("Ярлык на рабочем столе", "Desktop shortcut").to_owned();
                        let l_launch = self
                            .t("Запустить RCT после установки", "Launch RCT after install")
                            .to_owned();
                        draw_checkbox_row(ui, &mut self.start_menu, &l_start);
                        draw_checkbox_row(ui, &mut self.desktop, &l_desk);
                        draw_checkbox_row(ui, &mut self.launch_after, &l_launch);
                    });

                if let Some(ref err) = self.error {
                    body_ui.add_space(12.0);
                    body_ui.label(egui::RichText::new(err).color(ACCENT_RED).size(12.0));
                }
            }
            Step::Installing => {
                ctx.request_repaint();
                body_ui.add_space(56.0);
                body_ui.label(
                    egui::RichText::new(self.t("Установка RCT...", "Installing RCT..."))
                        .size(20.0)
                        .strong()
                        .color(Color32::WHITE),
                );
                body_ui.add_space(8.0);
                body_ui.label(
                    egui::RichText::new(self.t(
                        "Копирование файлов, регистрация в Windows и создание ярлыков",
                        "Copying files, registering with Windows, and creating shortcuts",
                    ))
                    .size(12.5)
                    .color(TEXT_MUTED),
                );
                body_ui.add_space(18.0);
                let elapsed = self
                    .install_started_at
                    .map(|s| s.elapsed().as_secs_f32())
                    .unwrap_or(0.0);
                let frac = (0.18 + (elapsed * 0.45).min(0.75)).clamp(0.0, 0.95);
                body_ui.add(
                    egui::ProgressBar::new(frac)
                        .desired_width(body_rect.width())
                        .animate(true),
                );
            }
            Step::Done => {
                body_ui.add_space(46.0);
                let (ck_rect, _) = body_ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
                let cp = body_ui.painter_at(ck_rect);
                cp.circle_filled(ck_rect.center(), 22.0, Color32::from_rgba_unmultiplied(34, 197, 94, 38));
                cp.circle_stroke(ck_rect.center(), 22.0, Stroke::new(1.5, ACCENT_EMERALD));
                let c = ck_rect.center();
                cp.line_segment([Pos2::new(c.x - 8.0, c.y + 0.5), Pos2::new(c.x - 2.0, c.y + 6.5)], Stroke::new(2.6, ACCENT_EMERALD));
                cp.line_segment([Pos2::new(c.x - 2.0, c.y + 6.5), Pos2::new(c.x + 9.0, c.y - 6.0)], Stroke::new(2.6, ACCENT_EMERALD));

                body_ui.add_space(14.0);
                body_ui.label(
                    egui::RichText::new(self.t("Установка завершена", "Installation complete"))
                        .size(20.0)
                        .strong()
                        .color(Color32::WHITE),
                );
                body_ui.add_space(6.0);
                if let Some(ref sum) = self.summary {
                    body_ui.label(egui::RichText::new(sum).size(12.5).color(ACCENT_EMERALD));
                }
                body_ui.add_space(6.0);
                body_ui.label(
                    egui::RichText::new(&self.install_dir)
                        .monospace()
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
            }
        }

        // Smooth 160ms step fade veil
        let t = (self.step_anim_at.elapsed().as_secs_f32() / 0.16).clamp(0.0, 1.0);
        if t < 1.0 {
            let eased = 1.0 - (1.0 - t).powi(3);
            let a = ((1.0 - eased) * 140.0) as u8;
            ui.painter_at(body_rect).rect_filled(
                body_rect,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(BG_MAIN.r(), BG_MAIN.g(), BG_MAIN.b(), a),
            );
            ctx.request_repaint();
        }

        // ── Bottom Footer ──
        let free_str = match self.cached_free_bytes {
            Some(b) => format!("{} {}", format_gb(b), self.t("ГБ", "GB")),
            None => "—".to_owned(),
        };
        let space_txt = format!(
            "{}: ~{} {}  •  {}: {free_str}",
            self.t("Требуется", "Required"),
            self.req_mb,
            self.t("МБ", "MB"),
            self.t("Доступно", "Available"),
        );
        rp.text(
            Pos2::new(footer_rect.min.x + 28.0, footer_rect.center().y),
            Align2::LEFT_CENTER,
            space_txt,
            FontId::proportional(11.5),
            TEXT_MUTED,
        );

        let btn_rect = Rect::from_center_size(
            Pos2::new(footer_rect.max.x - 28.0 - 66.0, footer_rect.center().y),
            Vec2::new(132.0, 34.0),
        );
        let btn_enabled = self.step != Step::Installing;
        let btn_resp = ui.interact(
            btn_rect,
            egui::Id::unique("inst_primary_action"),
            if btn_enabled { Sense::click() } else { Sense::hover() },
        );
        let bp = ui.painter_at(btn_rect);
        let bfill = if !btn_enabled {
            Color32::from_rgb(28, 42, 68)
        } else if btn_resp.hovered() {
            Color32::from_rgb(59, 130, 246)
        } else {
            ACCENT_BLUE
        };
        bp.rect_filled(btn_rect, CornerRadius::same(8), bfill);
        bp.rect_stroke(btn_rect, CornerRadius::same(8), Stroke::new(1.0, ACCENT_BLUE_LIGHT), egui::StrokeKind::Inside);

        let (blabel, show_dl_icon) = match self.step {
            Step::Config => (self.t("Установить", "Install"), true),
            Step::Installing => (self.t("Установка...", "Installing..."), false),
            Step::Done => (self.t("Готово", "Finish"), false),
        };
        if show_dl_icon {
            draw_download_mini_icon(&bp, Pos2::new(btn_rect.min.x + 22.0, btn_rect.center().y), Color32::WHITE);
            bp.text(
                Pos2::new(btn_rect.min.x + 36.0, btn_rect.center().y),
                Align2::LEFT_CENTER,
                blabel,
                FontId::proportional(13.0),
                Color32::WHITE,
            );
        } else {
            bp.text(
                btn_rect.center(),
                Align2::CENTER_CENTER,
                blabel,
                FontId::proportional(13.0),
                Color32::WHITE,
            );
        }

        if btn_resp.clicked() && btn_enabled {
            match self.step {
                Step::Config => self.start_install(ctx.clone()),
                Step::Done => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Step::Installing => {}
            }
        }

        // Outer 1px crisp border
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("inst_outer_border"),
        ))
        .rect_stroke(
            full,
            CornerRadius::ZERO,
            Stroke::new(1.0, BORDER_STRONG),
            egui::StrokeKind::Inside,
        );
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    if let Some(pos) = args.iter().position(|a| a == "--silent-update") {
        let install_dir = args
            .get(pos + 1)
            .map(PathBuf::from)
            .unwrap_or_else(default_install_dir);
        let wait_pid = args
            .iter()
            .position(|a| a == "--wait-pid")
            .and_then(|i| args.get(i + 1))
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let relaunch = args.iter().any(|a| a == "--relaunch");

        wait_for_pid(wait_pid);
        let _ = perform_install(&install_dir, false, false);
        if relaunch {
            let _ = std::process::Command::new(install_dir.join("rct.exe")).spawn();
        }
        return Ok(());
    }

    if args.iter().any(|a| a == "--uninstall") {
        let install_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(default_install_dir);
        perform_uninstall(&install_dir);
        return Ok(());
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(format!("RCT Setup v{APP_VERSION}"))
        .with_decorations(false)
        .with_inner_size([760.0, 468.0])
        .with_resizable(false);
    if let Some(icon) = brand_icon::window_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "RCT Setup",
        options,
        Box::new(|cc| Ok(Box::new(InstallerApp::new(cc)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differential_sync_updates_only_changed_and_removes_obsolete() {
        let dir = std::env::temp_dir().join(format!("rct_inst_test_{}", uuid::Uuid::new_v4()));
        let mut v1 = BTreeMap::new();
        v1.insert("rct.exe".to_owned(), b"binary_v1".to_vec());
        v1.insert("logo.ico".to_owned(), b"icon_same".to_vec());
        v1.insert("old_unused.dat".to_owned(), b"obsolete".to_vec());
        let (u1, r1) = apply_differential_sync(&dir, "0.2.0", v1).unwrap();
        assert_eq!(u1, 3);
        assert_eq!(r1, 0);
        assert!(dir.join("old_unused.dat").is_file());

        let mut v2 = BTreeMap::new();
        v2.insert("rct.exe".to_owned(), b"binary_v2".to_vec());
        v2.insert("logo.ico".to_owned(), b"icon_same".to_vec());
        let (u2, r2) = apply_differential_sync(&dir, "0.3.0", v2).unwrap();
        assert_eq!(u2, 1, "only changed rct.exe should be updated");
        assert_eq!(r2, 1, "old_unused.dat should be removed");
        assert!(!dir.join("old_unused.dat").exists());
        assert_eq!(std::fs::read(dir.join("rct.exe")).unwrap(), b"binary_v2");
        assert_eq!(std::fs::read(dir.join("logo.ico")).unwrap(), b"icon_same");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_space_formatting_helpers() {
        assert_eq!(format_gb(10 * 1024 * 1024 * 1024), "10.0");
        assert!(required_space_mb() >= 12);
        #[cfg(windows)]
        assert_eq!(drive_root_for(r"D:\Apps\RCT"), r"D:\");
    }

    #[test]
    fn ensure_rct_subdir_appends_when_needed() {
        assert_eq!(
            ensure_rct_subdir(Path::new(r"D:\Apps")),
            PathBuf::from(r"D:\Apps\RCT")
        );
        assert_eq!(
            ensure_rct_subdir(Path::new(r"D:\Apps\RCT")),
            PathBuf::from(r"D:\Apps\RCT")
        );
        assert_eq!(
            ensure_rct_subdir(Path::new(r"D:\Apps\rct")),
            PathBuf::from(r"D:\Apps\rct")
        );
    }
}
