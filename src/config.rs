use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayStyle {
    Compact,   // "42°C  12%  8.2G"
    WithIcons, // "🌡 42°C  ⚡ 12%  🧠 8.2G"
    Minimal,   // "42° 12% 8G"
    Detailed,  // "CPU 42°C 12% | RAM 8.2G"
}

impl Default for DisplayStyle {
    fn default() -> Self {
        DisplayStyle::Compact
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub style: DisplayStyle,
    pub interval_secs: u64,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            style: DisplayStyle::Compact,
            interval_secs: 2,
        }
    }
}

impl AppConfig {
    pub fn config_file_path() -> Option<PathBuf> {
        let home = std::env::var("HOME").ok()?;
        Some(PathBuf::from(home).join(".config/macmon/config.json"))
    }

    pub fn load() -> Self {
        if let Some(path) = Self::config_file_path() {
            if let Ok(content) = fs::read_to_string(&path) {
                if let Ok(cfg) = serde_json::from_str::<AppConfig>(&content) {
                    return cfg;
                }
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        if let Some(path) = Self::config_file_path() {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(json) = serde_json::to_string_pretty(self) {
                let _ = fs::write(path, json);
            }
        }
    }
}
