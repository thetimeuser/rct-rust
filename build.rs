use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let entries = std::fs::read_dir(kits_bin).ok()?;
    let mut candidates: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let candidate = e.path().join("x64").join("rc.exe");
            candidate.is_file().then_some((name, candidate))
        })
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    candidates.pop().map(|(_, p)| p)
}

fn write_installer_payload(out_dir: &Path) {
    let dest = out_dir.join("installer_payload.gz");
    let meta_path = out_dir.join("installer_meta.rs");

    if let Ok(payload_src) = env::var("RCT_INSTALLER_PAYLOAD") {
        let src = Path::new(&payload_src);
        if src.is_file() {
            println!("cargo:rerun-if-changed={}", src.display());
            std::fs::copy(src, &dest).expect("failed to copy RCT_INSTALLER_PAYLOAD");
        } else {
            // Minimal valid empty gzip member for dev/test builds
            let empty_gz: [u8; 20] = [
                0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x03, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ];
            std::fs::write(&dest, empty_gz).expect("failed to write empty installer_payload.gz");
        }
    } else {
        let empty_gz: [u8; 20] = [
            0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x03, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        std::fs::write(&dest, empty_gz).expect("failed to write empty installer_payload.gz");
    }

    let sha = env::var("RCT_INSTALLER_EXE_SHA256").unwrap_or_default();
    let size: u64 = env::var("RCT_INSTALLER_EXE_SIZE")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let meta = format!(
        "pub const PAYLOAD_EXE_SHA256: &str = {sha:?};\npub const PAYLOAD_EXE_SIZE: u64 = {size};\n"
    );
    std::fs::write(&meta_path, meta).expect("failed to write installer_meta.rs");
}

fn main() {
    println!("cargo:rerun-if-changed=assets/logo.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RCT_INSTALLER_PAYLOAD");
    println!("cargo:rerun-if-env-changed=RCT_INSTALLER_EXE_SHA256");
    println!("cargo:rerun-if-env-changed=RCT_INSTALLER_EXE_SIZE");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    write_installer_payload(&out_dir);

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ico_path = manifest_dir.join("assets").join("logo.ico");
    if !ico_path.is_file() {
        panic!("missing icon file: {}", ico_path.display());
    }

    let rc_exe = find_rc_exe().expect("Windows SDK rc.exe not found");
    let rc_path = out_dir.join("app_icon.rc");
    let res_path = out_dir.join("app_icon.res");

    let escaped_ico = ico_path.to_string_lossy().replace('\\', "\\\\");
    std::fs::write(&rc_path, format!("1 ICON \"{escaped_ico}\"\n"))
        .expect("failed to write app_icon.rc");

    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .expect("failed to execute rc.exe");
    assert!(status.success(), "rc.exe failed with status {status}");

    println!("cargo:rustc-link-arg-bin=rct_rust={}", res_path.display());
    println!(
        "cargo:rustc-link-arg-bin=rct_installer={}",
        res_path.display()
    );
}
