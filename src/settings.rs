use crate::crypto::write_atomic;
use crate::i18n::Language;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppTheme {
    #[default]
    Dark,
    Light,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_true")]
    pub blur_backdrop: bool,
    #[serde(default = "default_true")]
    pub snow_effect: bool,
    #[serde(default = "default_term_font")]
    pub terminal_font_size: f32,
    #[serde(default)]
    pub language: Language,
    #[serde(default)]
    pub theme: AppTheme,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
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
            blur_backdrop: true,
            snow_effect: true,
            terminal_font_size: 14.0,
            language: Language::Ru,
            theme: AppTheme::Dark,
            auto_check_updates: true,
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
            blur_backdrop: false,
            snow_effect: false,
            terminal_font_size: 15.5,
            language: Language::En,
            theme: AppTheme::Light,
            auto_check_updates: false,
        };
        s.save_to_dir(&dir).unwrap();
        let loaded = AppSettings::load_from_dir(&dir);
        assert!(!loaded.blur_backdrop);
        assert!(!loaded.snow_effect);
        assert!((loaded.terminal_font_size - 15.5).abs() < 0.01);
        assert_eq!(loaded.language, Language::En);
        assert_eq!(loaded.theme, AppTheme::Light);
        assert!(!loaded.auto_check_updates);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
