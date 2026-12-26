use anyhow::{Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use std::path::{Path, PathBuf};

#[cfg(windows)]
mod platform {
    use anyhow::{bail, Result};
    use core::ffi::c_void;
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB,
    };

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    const ENTROPY: &[u8] = b"RCT-Rust-MasterKey-v1";

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>> {
        let mut input = data.to_vec();
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(input.len())?,
            pbData: input.as_mut_ptr(),
        };
        let mut entropy = ENTROPY.to_vec();
        let entropy_blob = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(entropy.len())?,
            pbData: entropy.as_mut_ptr(),
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        let descr = to_wide_null("RCT Rust Vault Key");

        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                descr.as_ptr(),
                &entropy_blob,
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            bail!("Windows DPAPI CryptProtectData failed: {err}");
        }

        let protected =
            unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) }
                .to_vec();
        unsafe {
            LocalFree(out_blob.pbData as *mut c_void);
        }
        Ok(protected)
    }

    pub fn dpapi_unprotect(blob: &[u8]) -> Result<Vec<u8>> {
        let mut input = blob.to_vec();
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(input.len())?,
            pbData: input.as_mut_ptr(),
        };
        let mut entropy = ENTROPY.to_vec();
        let entropy_blob = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(entropy.len())?,
            pbData: entropy.as_mut_ptr(),
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();

        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                ptr::null_mut(),
                &entropy_blob,
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            bail!("Windows DPAPI CryptUnprotectData failed: {err}");
        }

        let plain =
            unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) }
                .to_vec();
        unsafe {
            LocalFree(out_blob.pbData as *mut c_void);
        }
        Ok(plain)
    }
}

#[cfg(not(windows))]
mod platform {
    use anyhow::Result;

    pub fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>> {
        Ok(data.to_vec())
    }

    pub fn dpapi_unprotect(blob: &[u8]) -> Result<Vec<u8>> {
        Ok(blob.to_vec())
    }
}

use aes_gcm::{
    aead::{Aead, Generate, Key, KeyInit},
    Aes256Gcm, Nonce,
};

const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

pub struct VaultCipher {
    key_bytes: [u8; KEY_LEN],
}

#[cfg(unix)]
fn set_unix_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn set_unix_mode(_path: &Path, _mode: u32) {}

impl VaultCipher {
    /// Load or generate a 32-byte AES-256 master key protected on disk by Windows DPAPI
    /// (or restricted to 0600 permissions inside a 0700 directory on Unix).
    pub fn load_or_create(key_path: &Path) -> Result<Self> {
        if let Some(parent) = key_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
            set_unix_mode(parent, 0o700);
        }
        if key_path.exists() {
            set_unix_mode(key_path, 0o600);
            let protected = std::fs::read(key_path)
                .with_context(|| format!("Не удалось прочитать ключ хранилища: {}", key_path.display()))?;
            let raw = platform::dpapi_unprotect(&protected)
                .context("Не удалось загрузить ключ хранилища")?;
            if raw.len() != KEY_LEN {
                anyhow::bail!("Некорректный ключ хранилища");
            }
            let mut key_bytes = [0u8; KEY_LEN];
            key_bytes.copy_from_slice(&raw);
            Ok(Self { key_bytes })
        } else {
            let generated = Key::<Aes256Gcm>::generate();
            let mut key_bytes = [0u8; KEY_LEN];
            key_bytes.copy_from_slice(generated.as_slice());

            let protected = platform::dpapi_protect(&key_bytes)
                .context("Не удалось сохранить ключ хранилища")?;
            write_atomic(key_path, &protected)?;
            set_unix_mode(key_path, 0o600);
            Ok(Self { key_bytes })
        }
    }

    pub fn in_memory_ephemeral() -> Self {
        let mut key_bytes = [0u8; KEY_LEN];
        key_bytes.copy_from_slice(Key::<Aes256Gcm>::generate().as_slice());
        Self { key_bytes }
    }

    fn cipher(&self) -> Result<Aes256Gcm> {
        let key = Key::<Aes256Gcm>::try_from(self.key_bytes.as_slice())
            .map_err(|_| anyhow::anyhow!("Некорректный ключ хранилища"))?;
        Ok(Aes256Gcm::new(&key))
    }

    pub fn encrypt_secret(&self, plaintext: &str) -> Result<String> {
        let cipher = self.cipher()?;
        let nonce = Nonce::generate();
        let ciphertext = cipher
            .encrypt(&nonce, plaintext.as_bytes())
            .map_err(|_| anyhow::anyhow!("Ошибка защиты данных"))?;

        let mut payload = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        payload.extend_from_slice(nonce.as_slice());
        payload.extend_from_slice(&ciphertext);
        Ok(BASE64.encode(payload))
    }

    pub fn decrypt_secret(&self, encoded: &str) -> Result<String> {
        let payload = BASE64
            .decode(encoded.trim())
            .context("Некорректный формат данных")?;
        if payload.len() < NONCE_LEN + 16 {
            anyhow::bail!("Некорректный формат данных");
        }
        let (nonce_bytes, ciphertext) = payload.split_at(NONCE_LEN);
        let nonce = Nonce::try_from(nonce_bytes)
            .map_err(|_| anyhow::anyhow!("Некорректный формат данных"))?;
        let cipher = self.cipher()?;
        let plaintext = cipher
            .decrypt(&nonce, ciphertext)
            .map_err(|_| anyhow::anyhow!("Ошибка чтения данных"))?;
        String::from_utf8(plaintext).context("Некорректный формат данных")
    }
}

pub fn generate_random_bytes() -> [u8; 32] {
    let generated = Key::<Aes256Gcm>::generate();
    let mut out = [0u8; 32];
    out.copy_from_slice(generated.as_slice());
    out
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
        set_unix_mode(parent, 0o700);
    }
    let fname = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let tmp_name = format!(
        ".{fname}.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    );
    let tmp_path: PathBuf = path
        .parent()
        .map(|p| p.join(&tmp_name))
        .unwrap_or_else(|| PathBuf::from(&tmp_name));

    let write_res = (|| -> Result<()> {
        let mut f = std::fs::File::create(&tmp_path)?;
        set_unix_mode(&tmp_path, 0o600);
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        // Fallback for Windows cases where destination exists and rename refuses to overwrite.
        let copy_res = std::fs::copy(&tmp_path, path)
            .with_context(|| format!("Ошибка записи {}: {err}", path.display()));
        let _ = std::fs::remove_file(&tmp_path);
        copy_res?;
    }
    set_unix_mode(path, 0o600);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_roundtrip_works() {
        let secret = b"test-master-key-bytes-32-length!";
        let wrapped = platform::dpapi_protect(secret).expect("dpapi protect");
        #[cfg(windows)]
        assert_ne!(wrapped.as_slice(), secret);
        let unwrapped = platform::dpapi_unprotect(&wrapped).expect("dpapi unprotect");
        assert_eq!(unwrapped.as_slice(), secret);
    }

    #[test]
    fn vault_cipher_roundtrip_and_tamper_detection() {
        let dir = std::env::temp_dir().join(format!("rct_crypto_test_{}", uuid::Uuid::new_v4()));
        let key_path = dir.join("master.key");

        let vault = VaultCipher::load_or_create(&key_path).expect("create vault");
        let plaintext = "СекретныйПароль!2026#$";
        let enc1 = vault.encrypt_secret(plaintext).expect("encrypt 1");
        let enc2 = vault.encrypt_secret(plaintext).expect("encrypt 2");
        assert_ne!(enc1, enc2, "each encryption must use a fresh random nonce");
        assert!(!enc1.contains(plaintext));

        let reloaded = VaultCipher::load_or_create(&key_path).expect("reload vault");
        assert_eq!(reloaded.decrypt_secret(&enc1).expect("decrypt 1"), plaintext);
        assert_eq!(reloaded.decrypt_secret(&enc2).expect("decrypt 2"), plaintext);

        let mut raw = BASE64.decode(&enc1).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xFF;
        let tampered = BASE64.encode(raw);
        assert!(reloaded.decrypt_secret(&tampered).is_err(), "tampered ciphertext must fail");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
