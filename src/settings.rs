use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::models::Profile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    Dark,
    Light,
}

impl Default for ThemeMode {
    fn default() -> Self {
        Self::Dark
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Th,
    En,
}

impl Default for Language {
    fn default() -> Self {
        Self::Th
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    pub theme: ThemeMode,
    pub language: Language,
    pub profile: Profile,
    pub output_dir: Option<PathBuf>,
    pub show_logs: bool,
    pub window_width: f32,
    pub window_height: f32,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Dark,
            language: Language::Th,
            profile: Profile::Print300,
            output_dir: None,
            show_logs: true,
            window_width: 920.0,
            window_height: 700.0,
        }
    }
}

pub fn settings_file_path() -> PathBuf {
    let base_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    base_dir.join("config").join("ui_settings.json")
}

pub fn load_settings_from(path: &Path) -> UiSettings {
    match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str::<UiSettings>(&raw).unwrap_or_default(),
        Err(_) => UiSettings::default(),
    }
}

pub fn save_settings_to(path: &Path, settings: &UiSettings) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        let _ = fs::write(path, json);
    }
}

pub fn load_settings() -> UiSettings {
    load_settings_from(&settings_file_path())
}

pub fn save_settings(settings: &UiSettings) {
    save_settings_to(&settings_file_path(), settings);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_settings_roundtrip() {
        let tmp = std::env::temp_dir()
            .join("pdf2img_test_cfg")
            .join("config")
            .join("ui_settings.json");
        let _ = fs::remove_file(&tmp);

        let orig = UiSettings {
            theme: ThemeMode::Light,
            language: Language::En,
            profile: Profile::PrintProMax1200,
            output_dir: Some(PathBuf::from(r"C:\Temp\Out")),
            show_logs: false,
            window_width: 1080.0,
            window_height: 760.0,
        };
        save_settings_to(&tmp, &orig);
        assert!(tmp.exists());

        let loaded = load_settings_from(&tmp);
        assert_eq!(loaded.theme, ThemeMode::Light);
        assert_eq!(loaded.language, Language::En);
        assert_eq!(loaded.profile, Profile::PrintProMax1200);
        assert_eq!(loaded.output_dir, Some(PathBuf::from(r"C:\Temp\Out")));
        assert!(!loaded.show_logs);
        assert_eq!(loaded.window_width, 1080.0);
        assert_eq!(loaded.window_height, 760.0);

        let _ = fs::remove_dir_all(std::env::temp_dir().join("pdf2img_test_cfg"));
    }
}
