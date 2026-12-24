use crate::crypto::write_atomic;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoadingStyle {
    Circle,
    Bar,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_loading_style")]
    pub loading_style: LoadingStyle,
    #[serde(default = "default_true")]
    pub blur_backdrop: bool,
    #[serde(default = "default_term_font")]
    pub terminal_font_size: f32,
}

fn default_loading_style() -> LoadingStyle {
    LoadingStyle::Circle
}

fn default_true() -> bool {
    true
}

fn default_term_font() -> f32 {
    14.0
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            loading_style: LoadingStyle::Circle,
            blur_backdrop: true,
            terminal_font_size: 14.0,
        }
    }
}

impl AppSettings {
    pub fn load_from_dir(dir: &Path) -> Self {
        let path = dir.join("settings.json");
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_to_dir(&self, dir: &Path) -> Result<()> {
        let path = dir.join("settings.json");
        let bytes = serde_json::to_vec_pretty(self)?;
        write_atomic(&path, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip() {
        let dir = std::env::temp_dir().join(format!("rct_settings_{}", uuid::Uuid::new_v4()));
        let s = AppSettings {
            loading_style: LoadingStyle::Bar,
            blur_backdrop: false,
            terminal_font_size: 15.5,
        };
        s.save_to_dir(&dir).unwrap();
        let loaded = AppSettings::load_from_dir(&dir);
        assert_eq!(loaded.loading_style, LoadingStyle::Bar);
        assert!(!loaded.blur_backdrop);
        assert!((loaded.terminal_font_size - 15.5).abs() < 0.01);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
