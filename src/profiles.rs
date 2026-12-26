use crate::crypto::{write_atomic, VaultCipher};
use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerProfile {
    pub id: Uuid,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub encrypted_password: String,
    #[serde(default)]
    pub last_connected_at: Option<i64>,
}

impl ServerProfile {
    pub fn endpoint_label(&self) -> String {
        if self.host.contains(':') {
            format!("{}@[{}]:{}", self.username, self.host, self.port)
        } else {
            format!("{}@{}:{}", self.username, self.host, self.port)
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProfilesFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    profiles: Vec<ServerProfile>,
}

fn default_version() -> u32 {
    1
}

/// Parse inputs like `192.168.1.10`, `192.168.1.10:2222`, or `[::1]:2222`.
pub fn parse_host_and_port(raw_host: &str, fallback_port: u16) -> (String, u16) {
    let trimmed = raw_host.trim();
    if trimmed.is_empty() {
        return (String::new(), fallback_port);
    }

    // Bracketed IPv6: [::1]:2222 or [::1]
    if let Some(rest) = trimmed.strip_prefix('[')
        && let Some((host, after)) = rest.split_once(']')
    {
        if let Some(port_str) = after.strip_prefix(':')
            && let Ok(port) = port_str.parse::<u16>()
            && port > 0
        {
            return (host.trim().to_string(), port);
        }
        return (host.trim().to_string(), fallback_port);
    }

    // Single colon host:port (avoid mis-parsing raw IPv6 literals)
    if let Some((host, port_str)) = trimmed.rsplit_once(':')
        && !host.contains(':')
        && let Ok(port) = port_str.parse::<u16>()
        && port > 0
    {
        return (host.trim().to_string(), port);
    }

    (trimmed.to_string(), fallback_port)
}

pub struct ProfileStore {
    profiles_path: PathBuf,
    vault: VaultCipher,
    profiles: Vec<ServerProfile>,
    readonly: bool,
}

impl ProfileStore {
    pub fn default_data_dir() -> PathBuf {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("RCT-Rust");
        }
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            return PathBuf::from(home).join(".rct-rust");
        }
        PathBuf::from("rct-rust-data")
    }

    pub fn open_default() -> Result<Self> {
        Self::open_in_dir(&Self::default_data_dir())
    }

    pub fn open_in_dir(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let key_path = dir.join("master.key");
        let profiles_path = dir.join("profiles.json");
        let vault = VaultCipher::load_or_create(&key_path)?;

        let profiles = if profiles_path.exists() {
            let text = std::fs::read_to_string(&profiles_path)
                .with_context(|| format!("Не удалось прочитать {}", profiles_path.display()))?;
            let parsed: ProfilesFile = serde_json::from_str(&text)
                .with_context(|| format!("Ошибка разбора {}", profiles_path.display()))?;
            parsed.profiles
        } else {
            Vec::new()
        };

        Ok(Self {
            profiles_path,
            vault,
            profiles,
            readonly: false,
        })
    }

    pub fn open_readonly_empty() -> Self {
        Self {
            profiles_path: PathBuf::new(),
            vault: VaultCipher::in_memory_ephemeral(),
            profiles: Vec::new(),
            readonly: true,
        }
    }

    pub fn is_readonly(&self) -> bool {
        self.readonly
    }

    pub fn profiles(&self) -> &[ServerProfile] {
        &self.profiles
    }

    pub fn data_dir(&self) -> Option<&Path> {
        self.profiles_path.parent()
    }

    pub fn vault(&self) -> &VaultCipher {
        &self.vault
    }

    pub fn find(&self, id: Uuid) -> Option<&ServerProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn decrypt_password(&self, profile: &ServerProfile) -> Result<String> {
        if profile.encrypted_password.is_empty() {
            return Ok(String::new());
        }
        self.vault.decrypt_secret(&profile.encrypted_password)
    }

    pub fn upsert_profile(
        &mut self,
        existing_id: Option<Uuid>,
        name: String,
        host: String,
        port: u16,
        username: String,
        plaintext_password: &str,
    ) -> Result<ServerProfile> {
        let encrypted_password = if plaintext_password.is_empty() {
            String::new()
        } else {
            self.vault.encrypt_secret(plaintext_password)?
        };

        let profile = if let Some(id) = existing_id
            && let Some(pos) = self.profiles.iter().position(|p| p.id == id)
        {
            let prev_ts = self.profiles[pos].last_connected_at;
            let updated = ServerProfile {
                id,
                name,
                host,
                port,
                username,
                encrypted_password,
                last_connected_at: prev_ts,
            };
            self.profiles[pos] = updated.clone();
            updated
        } else {
            let created = ServerProfile {
                id: Uuid::new_v4(),
                name,
                host,
                port,
                username,
                encrypted_password,
                last_connected_at: None,
            };
            self.profiles.push(created.clone());
            created
        };

        self.save()?;
        Ok(profile)
    }

    pub fn delete_profile(&mut self, id: Uuid) -> Result<()> {
        self.profiles.retain(|p| p.id != id);
        self.save()
    }

    pub fn touch_last_connected(&mut self, id: Uuid) -> Result<()> {
        if let Some(profile) = self.profiles.iter_mut().find(|p| p.id == id) {
            profile.last_connected_at = Some(Utc::now().timestamp());
            self.save()?;
        }
        Ok(())
    }

    fn save(&self) -> Result<()> {
        if self.readonly {
            anyhow::bail!("Хранилище профилей открыто в режиме только для чтения (ошибка загрузки profiles.json)");
        }
        let payload = ProfilesFile {
            version: 1,
            profiles: self.profiles.clone(),
        };
        let json = serde_json::to_vec_pretty(&payload)?;
        write_atomic(&self.profiles_path, &json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_host_and_port_cases() {
        assert_eq!(parse_host_and_port("10.0.0.5", 22), ("10.0.0.5".into(), 22));
        assert_eq!(
            parse_host_and_port("10.0.0.5:2222", 22),
            ("10.0.0.5".into(), 2222)
        );
        assert_eq!(
            parse_host_and_port("[::1]:2022", 22),
            ("::1".into(), 2022)
        );
        assert_eq!(parse_host_and_port("[::1]", 22), ("::1".into(), 22));
        assert_eq!(parse_host_and_port("2001:db8::1", 22), ("2001:db8::1".into(), 22));
        assert_eq!(
            parse_host_and_port("  example.com:2200  ", 22),
            ("example.com".into(), 2200)
        );
    }

    #[test]
    fn store_persists_encrypted_without_plaintext_leak() {
        let dir = std::env::temp_dir().join(format!("rct_profiles_test_{}", Uuid::new_v4()));
        let mut store = ProfileStore::open_in_dir(&dir).expect("open store");
        let secret = "UltraSecretPass_98765!";

        let saved = store
            .upsert_profile(
                None,
                "Prod Server".into(),
                "192.168.0.42".into(),
                2222,
                "root".into(),
                secret,
            )
            .expect("upsert");

        let disk_json = std::fs::read_to_string(dir.join("profiles.json")).expect("read json");
        assert!(
            !disk_json.contains(secret),
            "plaintext password must never appear on disk"
        );
        assert!(disk_json.contains("Prod Server"));

        let reloaded = ProfileStore::open_in_dir(&dir).expect("reload store");
        assert_eq!(reloaded.profiles().len(), 1);
        let p = reloaded.find(saved.id).unwrap();
        assert_eq!(p.host, "192.168.0.42");
        assert_eq!(p.port, 2222);
        assert_eq!(reloaded.decrypt_password(p).expect("decrypt"), secret);

        let mut reloaded_mut = reloaded;
        reloaded_mut.delete_profile(saved.id).expect("delete");
        assert!(reloaded_mut.profiles().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
