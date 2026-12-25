#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{bail, Result};
use eframe::egui::{self, Color32, CornerRadius, Stroke, Vec2};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

include!(concat!(env!("OUT_DIR"), "/installer_meta.rs"));

const PAYLOAD_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/installer_payload.gz"));
const ICON_ICO: &[u8] = include_bytes!("../../assets/logo.ico");
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(windows)]
const UNINSTALL_REG_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\RCT-Rust";
#[cfg(windows)]
const APP_DISPLAY_NAME: &str = "RCT — Remote Control Terminal";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct InstallManifest {
    version: String,
    install_dir: String,
    files: BTreeMap<String, String>, // relative filename -> sha256 hex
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

/// Synchronizes `install_dir` with `new_files`: deletes obsolete files from the old manifest
/// and writes ONLY files whose on-disk SHA-256 differs from the packaged SHA-256.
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
            // Retry briefly in case a closing process still held the file lock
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
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
        REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    use windows::core::{HSTRING, PCWSTR};

    fn set_sz(hkey: HKEY, name: &str, value: &str) {
        let name_w = HSTRING::from(name);
        let val_w = HSTRING::from(value);
        let bytes = unsafe {
            std::slice::from_raw_parts(
                val_w.as_ptr().cast::<u8>(),
                (val_w.len() + 1) * 2,
            )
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
    use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
    use windows::core::{HSTRING, PCWSTR};
    let key_w = HSTRING::from(UNINSTALL_REG_KEY);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()));
    }
}

#[cfg(not(windows))]
fn delete_uninstall_registry() {}

#[cfg(windows)]
fn create_shortcut(lnk_path: &Path, target_exe: &Path, work_dir: &Path, icon_ico: &Path) -> Result<()> {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface, PCWSTR};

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
fn create_shortcut(_lnk_path: &Path, _target_exe: &Path, _work_dir: &Path, _icon_ico: &Path) -> Result<()> {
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

    // Schedule detached removal of uninstall.exe and empty directory
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let dir_esc = install_dir.to_string_lossy().replace('\'', "''");
        let ps = format!(
            "Start-Sleep -Milliseconds 600; Remove-Item -Force -Path '{dir_esc}\\uninstall.exe' -ErrorAction SilentlyContinue; Remove-Item -Force -Recurse -Path '{dir_esc}' -ErrorAction SilentlyContinue"
        );
        let _ = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

struct InstallerApp {
    english: bool,
    install_dir: String,
    start_menu: bool,
    desktop: bool,
    launch_after: bool,
    status: Option<String>,
    error: Option<String>,
    done: bool,
}

impl Default for InstallerApp {
    fn default() -> Self {
        Self {
            english: false,
            install_dir: default_install_dir().display().to_string(),
            start_menu: true,
            desktop: true,
            launch_after: true,
            status: None,
            error: None,
            done: false,
        }
    }
}

impl InstallerApp {
    fn t<'a>(&self, ru: &'a str, en: &'a str) -> &'a str {
        if self.english { en } else { ru }
    }
}

impl eframe::App for InstallerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(11, 15, 22);
        ui.ctx().set_visuals(visuals);

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(11, 15, 22))
                    .inner_margin(egui::Margin::same(22)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(
                        egui::RichText::new(format!("RCT Setup  v{APP_VERSION}"))
                            .size(20.0)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let lbl = if self.english { "Русский" } else { "English" };
                        if ui.button(lbl).clicked() {
                            self.english = !self.english;
                        }
                    });
                });
                ui.label(
                    egui::RichText::new(self.t(
                        "Установка нативного SSH & SFTP клиента в Windows (с регистрацией в реестре).",
                        "Install native Windows SSH & SFTP client (with Windows Registry entry).",
                    ))
                    .size(12.0)
                    .color(Color32::from_rgb(138, 154, 176)),
                );

                ui.add_space(16.0);
                ui.label(
                    egui::RichText::new(self.t("Папка установки:", "Installation folder:"))
                        .strong()
                        .size(12.5),
                );
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.install_dir)
                            .desired_width(356.0)
                            .min_size(Vec2::new(356.0, 28.0)),
                    );
                    if ui
                        .button(self.t("Обзор...", "Browse..."))
                        .clicked()
                        && let Some(dir) = rfd::FileDialog::new().pick_folder()
                    {
                        self.install_dir = dir.display().to_string();
                    }
                });

                ui.add_space(12.0);
                let l_start = self
                    .t(
                        "Ярлык в меню «Пуск» (поиск Windows)",
                        "Start Menu shortcut (Windows Search)",
                    )
                    .to_owned();
                let l_desk = self
                    .t("Ярлык на рабочем столе", "Desktop shortcut")
                    .to_owned();
                let l_launch = self
                    .t("Запустить RCT после установки", "Launch RCT after install")
                    .to_owned();
                ui.checkbox(&mut self.start_menu, l_start);
                ui.checkbox(&mut self.desktop, l_desk);
                ui.checkbox(&mut self.launch_after, l_launch);

                if let Some(ref err) = self.error {
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new(err).color(Color32::from_rgb(239, 68, 68)));
                }
                if let Some(ref st) = self.status {
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new(st).color(Color32::from_rgb(34, 197, 94)));
                }

                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.done {
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(self.t("Готово", "Finish"))
                                            .color(Color32::WHITE)
                                            .strong(),
                                    )
                                    .fill(Color32::from_rgb(37, 99, 235))
                                    .corner_radius(CornerRadius::same(7))
                                    .min_size(Vec2::new(110.0, 32.0)),
                                )
                                .clicked()
                            {
                                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        } else if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(self.t("Установить", "Install"))
                                        .color(Color32::WHITE)
                                        .strong(),
                                )
                                .fill(Color32::from_rgb(37, 99, 235))
                                .stroke(Stroke::new(1.0, Color32::from_rgb(59, 130, 246)))
                                .corner_radius(CornerRadius::same(7))
                                .min_size(Vec2::new(128.0, 32.0)),
                            )
                            .clicked()
                        {
                            let dir = PathBuf::from(self.install_dir.trim());
                            match perform_install(&dir, self.start_menu, self.desktop) {
                                Ok((updated, removed)) => {
                                    self.error = None;
                                    self.status = Some(format!(
                                        "{} ({updated} / -{removed})",
                                        self.t("Установка завершена", "Installation complete")
                                    ));
                                    self.done = true;
                                    if self.launch_after {
                                        let _ = std::process::Command::new(dir.join("rct.exe"))
                                            .spawn();
                                    }
                                }
                                Err(e) => {
                                    self.error = Some(e.to_string());
                                }
                            }
                        }
                    });
                });
            });
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    // Mode 1: Silent differential update triggered by auto-updater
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

    // Mode 2: Uninstall
    if args.iter().any(|a| a == "--uninstall") {
        let install_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(default_install_dir);
        perform_uninstall(&install_dir);
        return Ok(());
    }

    // Mode 3: Interactive GUI Installer
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("RCT Setup v{APP_VERSION}"))
            .with_inner_size([500.0, 320.0])
            .with_resizable(false),
        ..Default::default()
    };
    eframe::run_native(
        "RCT Setup",
        options,
        Box::new(|_cc| Ok(Box::new(InstallerApp::default()))),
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
        let (u1, r1) = apply_differential_sync(&dir, "0.1.1", v1).unwrap();
        assert_eq!(u1, 3);
        assert_eq!(r1, 0);
        assert!(dir.join("old_unused.dat").is_file());

        let mut v2 = BTreeMap::new();
        v2.insert("rct.exe".to_owned(), b"binary_v2".to_vec());
        v2.insert("logo.ico".to_owned(), b"icon_same".to_vec());
        let (u2, r2) = apply_differential_sync(&dir, "0.1.2", v2).unwrap();
        assert_eq!(u2, 1, "only changed rct.exe should be updated");
        assert_eq!(r2, 1, "old_unused.dat should be removed");
        assert!(!dir.join("old_unused.dat").exists());
        assert_eq!(std::fs::read(dir.join("rct.exe")).unwrap(), b"binary_v2");
        assert_eq!(std::fs::read(dir.join("logo.ico")).unwrap(), b"icon_same");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
