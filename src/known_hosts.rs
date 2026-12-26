use crate::crypto::write_atomic;
use crate::updater::Sha256Hasher;
use anyhow::Result;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const KNOWN_HOSTS_FILENAME: &str = "known_hosts.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostKeyRecord {
    pub algorithm: String,
    pub fingerprint_sha256: String,
    pub key_base64: String,
    pub first_seen_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyCheck {
    Trusted,
    Unknown {
        host_port: String,
        algorithm: String,
        fingerprint: String,
        key_base64: String,
    },
    Mismatch {
        host_port: String,
        expected_fp: String,
        actual_fp: String,
        algorithm: String,
    },
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct KnownHostsFile {
    #[serde(default)]
    hosts: BTreeMap<String, HostKeyRecord>,
}

pub fn fingerprint_sha256(key_blob: &[u8]) -> String {
    let mut h = Sha256Hasher::new();
    h.update(key_blob);
    let hex = h.finish_hex();
    let mut digest = Vec::with_capacity(32);
    for i in (0..hex.len()).step_by(2) {
        if let Ok(b) = u8::from_str_radix(&hex[i..i + 2], 16) {
            digest.push(b);
        }
    }
    format!("SHA256:{}", STANDARD_NO_PAD.encode(digest))
}

pub fn normalize_host_port(host: &str, port: u16) -> String {
    let h = host.trim().to_ascii_lowercase();
    if h.contains(':') && !h.starts_with('[') {
        format!("[{h}]:{port}")
    } else {
        format!("{h}:{port}")
    }
}

pub struct KnownHostsStore {
    path: PathBuf,
    hosts: BTreeMap<String, HostKeyRecord>,
}

impl KnownHostsStore {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(KNOWN_HOSTS_FILENAME);
        let hosts = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<KnownHostsFile>(&s).ok())
            .map(|f| f.hosts)
            .unwrap_or_default();
        Self { path, hosts }
    }

    pub fn check(&self, host_port: &str, algorithm: &str, key_blob: &[u8]) -> HostKeyCheck {
        let key_b64 = STANDARD_NO_PAD.encode(key_blob);
        let fp = fingerprint_sha256(key_blob);
        match self.hosts.get(host_port) {
            Some(rec) => {
                if rec.algorithm == algorithm && rec.key_base64 == key_b64 {
                    HostKeyCheck::Trusted
                } else {
                    HostKeyCheck::Mismatch {
                        host_port: host_port.to_owned(),
                        expected_fp: rec.fingerprint_sha256.clone(),
                        actual_fp: fp,
                        algorithm: algorithm.to_owned(),
                    }
                }
            }
            None => HostKeyCheck::Unknown {
                host_port: host_port.to_owned(),
                algorithm: algorithm.to_owned(),
                fingerprint: fp,
                key_base64: key_b64,
            },
        }
    }

    pub fn trust_and_save(
        &mut self,
        host_port: &str,
        algorithm: &str,
        fingerprint: &str,
        key_base64: &str,
    ) -> Result<()> {
        self.hosts.insert(
            host_port.to_owned(),
            HostKeyRecord {
                algorithm: algorithm.to_owned(),
                fingerprint_sha256: fingerprint.to_owned(),
                key_base64: key_base64.to_owned(),
                first_seen_at: Utc::now().timestamp(),
            },
        );
        let payload = KnownHostsFile {
            hosts: self.hosts.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&payload)?;
        write_atomic(&self.path, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_hosts_tofu_trust_and_mismatch() {
        let dir = std::env::temp_dir().join(format!("rct_kh_{}", uuid::Uuid::new_v4()));
        let mut store = KnownHostsStore::load(&dir);

        let k1 = b"ssh-ed25519-test-key-v1";
        let k2 = b"ssh-ed25519-test-key-v2";
        let hp = normalize_host_port("Example.COM", 22);
        assert_eq!(hp, "example.com:22");

        let (alg, fp, b64) = match store.check(&hp, "ssh-ed25519", k1) {
            HostKeyCheck::Unknown {
                algorithm,
                fingerprint,
                key_base64,
                ..
            } => (algorithm, fingerprint, key_base64),
            other => panic!("expected Unknown, got {other:?}"),
        };
        assert!(fp.starts_with("SHA256:"));

        store.trust_and_save(&hp, &alg, &fp, &b64).unwrap();
        let reloaded = KnownHostsStore::load(&dir);
        assert_eq!(reloaded.check(&hp, "ssh-ed25519", k1), HostKeyCheck::Trusted);
        assert!(matches!(
            reloaded.check(&hp, "ssh-ed25519", k2),
            HostKeyCheck::Mismatch { .. }
        ));
        assert!(matches!(
            reloaded.check(&hp, "ssh-rsa", k1),
            HostKeyCheck::Mismatch { .. }
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
