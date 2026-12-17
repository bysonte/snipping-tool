use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use snip_core::document::{ColorRgba8, RedactionStyle};
use snip_core::path_format::PathProfile;
use snip_core::ports::CoreError;

use crate::atomic::{atomic_write_bytes, validate_writable_dir};
use crate::{map_io_err, AppPaths};

pub const CONFIG_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PrintScreenBackup {
    #[default]
    NotSet,
    MissingInRegistry,
    Value(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RedactionPreset {
    #[default]
    Solid,
    Mosaic,
}

impl RedactionPreset {
    pub fn to_style(self) -> RedactionStyle {
        match self {
            Self::Solid => RedactionStyle::Solid(ColorRgba8::new(15, 23, 42, 255)),
            Self::Mosaic => RedactionStyle::Mosaic { block_px: 16 },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FloatingCardCorner {
    #[default]
    BottomRight,
    BottomLeft,
    TopRight,
    TopLeft,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ExportSettings {
    pub max_long_edge_px: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub schema_version: u32,
    pub output_dir: PathBuf,
    pub custom_hotkey: String,
    pub private_capture_hotkey: String,
    pub history_hotkey: String,
    pub capture_print_screen: bool,
    pub print_screen_backup: PrintScreenBackup,
    pub history_limit: usize,
    pub cli_path_format: PathProfile,
    pub redaction_style: RedactionPreset,
    pub floating_card_corner: FloatingCardCorner,
    pub floating_card_timeout_secs: u64,
    pub export: ExportSettings,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            output_dir: PathBuf::from("Captures"),
            custom_hotkey: "Ctrl+Shift+S".to_string(),
            private_capture_hotkey: "Ctrl+Alt+Shift+S".to_string(),
            history_hotkey: "Ctrl+Shift+H".to_string(),
            capture_print_screen: false,
            print_screen_backup: PrintScreenBackup::NotSet,
            history_limit: 50,
            cli_path_format: PathProfile::Windows,
            redaction_style: RedactionPreset::Solid,
            floating_card_corner: FloatingCardCorner::BottomRight,
            floating_card_timeout_secs: 6,
            export: ExportSettings::default(),
        }
    }
}

impl AppConfig {
    pub fn default_with_paths(paths: &AppPaths) -> Self {
        Self {
            output_dir: paths.default_output_dir.clone(),
            ..Self::default()
        }
    }

    pub fn load_or_create(paths: &AppPaths) -> Result<Self, CoreError> {
        paths.ensure_internal_dirs()?;
        if !paths.config_file.exists() {
            let cfg = Self::default_with_paths(paths);
            cfg.save(paths)?;
            return Ok(cfg);
        }

        let raw = fs::read_to_string(&paths.config_file)
            .map_err(|e| map_io_err("read config.toml", e))?;
        match toml::from_str::<AppConfig>(&raw) {
            Ok(mut cfg) => {
                if cfg.output_dir.as_os_str().is_empty() {
                    cfg.output_dir = paths.default_output_dir.clone();
                }
                if cfg.history_limit == 0 {
                    cfg.history_limit = 50;
                }
                Ok(cfg)
            }
            Err(err) => {
                tracing::warn!("config.toml parse failed ({err}); falling back to defaults");
                let cfg = Self::default_with_paths(paths);
                Ok(cfg)
            }
        }
    }

    pub fn save(&self, paths: &AppPaths) -> Result<(), CoreError> {
        let toml_text = toml::to_string_pretty(self)
            .map_err(|e| CoreError::InvalidSchema(format!("serialize config.toml: {e}")))?;
        atomic_write_bytes(&paths.config_file, toml_text.as_bytes())
    }

    pub fn validate_output_dir(&self) -> Result<(), CoreError> {
        validate_writable_dir(&self.output_dir)
    }
}
