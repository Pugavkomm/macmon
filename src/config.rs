use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

fn default_true() -> bool {
    true
}

fn default_interval_secs() -> u64 {
    2
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayStyle {
    Compact,   // "42°C  12%  8.2G"
    WithIcons, // "🌡 42°C  ⚡ 12%  🧠 8.2G"
    Minimal,   // "42° 12% 8G"
    Detailed,  // "CPU: 42°C 12% | RAM: 8.2G"
}

impl Default for DisplayStyle {
    fn default() -> Self {
        DisplayStyle::Compact
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeStyle {
    #[default]
    Default,
    Grayscale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TempUnit {
    Celsius,
    Fahrenheit,
}

impl Default for TempUnit {
    fn default() -> Self {
        TempUnit::Celsius
    }
}

impl TempUnit {
    pub fn convert(self, c: f32) -> f32 {
        match self {
            TempUnit::Celsius => c,
            TempUnit::Fahrenheit => c * 9.0 / 5.0 + 32.0,
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            TempUnit::Celsius => "°C",
            TempUnit::Fahrenheit => "°F",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MenuBarConfig {
    #[serde(default = "default_true")]
    pub show_temp: bool,
    #[serde(default = "default_true")]
    pub show_cpu_load: bool,
    #[serde(default = "default_true")]
    pub show_ram: bool,
    #[serde(default = "default_true")]
    pub show_swap: bool,
    #[serde(default)]
    pub show_power: bool,
    #[serde(default = "default_true")]
    pub show_mini_graph: bool,
}

impl Default for MenuBarConfig {
    fn default() -> Self {
        Self {
            show_temp: true,
            show_cpu_load: true,
            show_ram: true,
            show_swap: true,
            show_power: false,
            show_mini_graph: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DropdownSections {
    #[serde(default = "default_true")]
    pub show_charts: bool,
    #[serde(default = "default_true")]
    pub show_per_core: bool,
    #[serde(default = "default_true")]
    pub show_thermals: bool,
    #[serde(default = "default_true")]
    pub show_memory: bool,
    #[serde(default = "default_true")]
    pub show_activity: bool,
    #[serde(default = "default_true")]
    pub show_processes: bool,
}

impl Default for DropdownSections {
    fn default() -> Self {
        Self {
            show_charts: true,
            show_per_core: true,
            show_thermals: true,
            show_memory: true,
            show_activity: true,
            show_processes: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HudConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    #[serde(default)]
    pub style: DisplayStyle,
    #[serde(default = "default_interval_secs")]
    pub interval_secs: u64,
    #[serde(default)]
    pub temp_unit: TempUnit,
    #[serde(default)]
    pub menubar: MenuBarConfig,
    #[serde(default)]
    pub sections: DropdownSections,
    #[serde(default)]
    pub hud: HudConfig,
    #[serde(default = "default_true")]
    pub high_contrast_borders: bool,
    #[serde(default)]
    pub theme_style: ThemeStyle,
    #[serde(default = "default_true")]
    pub forecast_enabled: bool,
    #[serde(default = "default_true")]
    pub silicon_die_enabled: bool,
    #[serde(default = "default_true")]
    pub battery_vampire_enabled: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            style: DisplayStyle::Compact,
            interval_secs: 2,
            temp_unit: TempUnit::Celsius,
            menubar: MenuBarConfig::default(),
            sections: DropdownSections::default(),
            hud: HudConfig::default(),
            high_contrast_borders: true,
            theme_style: ThemeStyle::Default,
            forecast_enabled: true,
            silicon_die_enabled: true,
            battery_vampire_enabled: true,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_v0_1_0_json_backward_compatibility() {
        let legacy_json = r#"{"style":"Compact","interval_secs":2}"#;
        let cfg: AppConfig = serde_json::from_str(legacy_json).expect("v0.1.0 JSON should parse");

        assert_eq!(cfg.style, DisplayStyle::Compact);
        assert_eq!(cfg.interval_secs, 2);
        assert_eq!(cfg.temp_unit, TempUnit::Celsius);
        assert_eq!(cfg.menubar, MenuBarConfig::default());
        assert!(cfg.menubar.show_temp);
        assert!(cfg.menubar.show_cpu_load);
        assert!(cfg.menubar.show_ram);
        assert!(cfg.menubar.show_swap);
        assert!(!cfg.menubar.show_power);
        assert!(cfg.menubar.show_mini_graph);
        assert_eq!(cfg.sections, DropdownSections::default());
        assert!(cfg.sections.show_charts);
        assert!(cfg.sections.show_per_core);
        assert!(cfg.sections.show_thermals);
        assert!(cfg.sections.show_memory);
        assert!(cfg.sections.show_activity);
        assert!(cfg.sections.show_processes);
        assert!(!cfg.hud.enabled);
        assert_eq!(cfg.hud.x, None);
        assert_eq!(cfg.hud.y, None);
        assert!(cfg.high_contrast_borders);
        assert_eq!(cfg.theme_style, ThemeStyle::Default);
        assert!(cfg.forecast_enabled);
        assert!(cfg.silicon_die_enabled);
        assert!(cfg.battery_vampire_enabled);
    }

    #[test]
    fn test_partial_and_empty_json_defaults() {
        let empty: AppConfig = serde_json::from_str("{}").expect("empty JSON should parse");
        assert_eq!(empty, AppConfig::default());
        assert!(empty.forecast_enabled);
        assert!(empty.silicon_die_enabled);
        assert!(empty.battery_vampire_enabled);

        let partial = r#"{
            "style": "Detailed",
            "temp_unit": "Fahrenheit",
            "menubar": {
                "show_power": true,
                "show_ram": false
            },
            "sections": {
                "show_charts": false
            }
        }"#;
        let cfg: AppConfig = serde_json::from_str(partial).expect("partial JSON should parse");

        assert_eq!(cfg.style, DisplayStyle::Detailed);
        assert_eq!(cfg.interval_secs, 2);
        assert_eq!(cfg.temp_unit, TempUnit::Fahrenheit);
        assert!(cfg.menubar.show_temp);
        assert!(cfg.menubar.show_cpu_load);
        assert!(!cfg.menubar.show_ram);
        assert!(cfg.menubar.show_swap);
        assert!(cfg.menubar.show_power);
        assert!(cfg.menubar.show_mini_graph);
        assert!(!cfg.sections.show_charts);
        assert!(cfg.sections.show_per_core);
        assert!(cfg.sections.show_thermals);
        assert!(cfg.sections.show_memory);
        assert!(cfg.sections.show_activity);
        assert!(cfg.sections.show_processes);
        assert!(!cfg.hud.enabled);
        assert!(cfg.high_contrast_borders);
        assert_eq!(cfg.theme_style, ThemeStyle::Default);
        assert!(cfg.forecast_enabled);
        assert!(cfg.silicon_die_enabled);
        assert!(cfg.battery_vampire_enabled);
    }

    #[test]
    fn test_v2_0_0_json_without_hud_or_processes_backward_compatibility() {
        let v2_json = r#"{
            "style": "Compact",
            "interval_secs": 2,
            "temp_unit": "Celsius",
            "menubar": {
                "show_temp": true,
                "show_cpu_load": true,
                "show_ram": true,
                "show_swap": true,
                "show_power": false,
                "show_mini_graph": true
            },
            "sections": {
                "show_charts": true,
                "show_per_core": true,
                "show_thermals": true,
                "show_memory": true,
                "show_activity": true
            }
        }"#;
        let cfg: AppConfig = serde_json::from_str(v2_json).expect("v2.0.0 JSON should parse");
        assert!(cfg.sections.show_processes);
        assert_eq!(cfg.hud, HudConfig::default());
        assert!(cfg.high_contrast_borders);
        assert_eq!(cfg.theme_style, ThemeStyle::Default);
        assert!(cfg.forecast_enabled);
        assert!(cfg.silicon_die_enabled);
        assert!(cfg.battery_vampire_enabled);
    }

    #[test]
    fn test_config_round_trip_serialization() {
        let original = AppConfig {
            style: DisplayStyle::WithIcons,
            interval_secs: 5,
            temp_unit: TempUnit::Fahrenheit,
            menubar: MenuBarConfig {
                show_temp: true,
                show_cpu_load: false,
                show_ram: true,
                show_swap: false,
                show_power: true,
                show_mini_graph: false,
            },
            sections: DropdownSections {
                show_charts: false,
                show_per_core: true,
                show_thermals: false,
                show_memory: true,
                show_activity: false,
                show_processes: true,
            },
            hud: HudConfig {
                enabled: true,
                x: Some(1120),
                y: Some(740),
            },
            high_contrast_borders: false,
            theme_style: ThemeStyle::Grayscale,
            forecast_enabled: false,
            silicon_die_enabled: false,
            battery_vampire_enabled: false,
        };

        let json = serde_json::to_string_pretty(&original).expect("serialize config");
        let parsed: AppConfig = serde_json::from_str(&json).expect("deserialize config");
        assert_eq!(parsed, original);

        // Explicit opt-out must persist cleanly
        assert!(!parsed.high_contrast_borders);
        assert_eq!(parsed.theme_style, ThemeStyle::Grayscale);
        assert!(!parsed.forecast_enabled);
        assert!(!parsed.silicon_die_enabled);
        assert!(!parsed.battery_vampire_enabled);
    }

    #[test]
    fn test_temp_unit_conversion_and_symbols() {
        assert_eq!(TempUnit::Celsius.symbol(), "°C");
        assert_eq!(TempUnit::Fahrenheit.symbol(), "°F");

        assert!((TempUnit::Celsius.convert(42.5) - 42.5).abs() < 1e-4);
        assert!((TempUnit::Fahrenheit.convert(0.0) - 32.0).abs() < 1e-4);
        assert!((TempUnit::Fahrenheit.convert(100.0) - 212.0).abs() < 1e-4);
        assert!((TempUnit::Fahrenheit.convert(37.5) - 99.5).abs() < 1e-4);
        assert!((TempUnit::Fahrenheit.convert(-40.0) - (-40.0)).abs() < 1e-4);
    }
}
