pub mod atomic;
pub mod config;
pub mod history;

use std::path::PathBuf;

use snip_core::ports::CoreError;

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data_root: PathBuf,
    pub config_file: PathBuf,
    pub index_file: PathBuf,
    pub history_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub default_output_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve_default() -> Result<Self, CoreError> {
        let base_dirs = directories::BaseDirs::new().ok_or_else(|| {
            CoreError::InvalidPath("unable to resolve Windows BaseDirs".to_string())
        })?;
        let user_dirs = directories::UserDirs::new();
        let data_root = base_dirs.data_local_dir().join("SnippingToolRust");
        let default_output_dir = user_dirs
            .as_ref()
            .and_then(|u| u.picture_dir())
            .map(|p| p.join("SnippingToolRust"))
            .unwrap_or_else(|| data_root.join("Captures"));

        Ok(Self::from_roots(data_root, default_output_dir))
    }

    pub fn from_roots(data_root: PathBuf, default_output_dir: PathBuf) -> Self {
        Self {
            config_file: data_root.join("config.toml"),
            index_file: data_root.join("index.json"),
            history_dir: data_root.join("history"),
            logs_dir: data_root.join("logs"),
            data_root,
            default_output_dir,
        }
    }

    pub fn ensure_internal_dirs(&self) -> Result<(), CoreError> {
        for dir in [&self.data_root, &self.history_dir, &self.logs_dir] {
            std::fs::create_dir_all(dir).map_err(|e| map_io_err("create internal dir", e))?;
        }
        Ok(())
    }
}

pub(crate) fn map_io_err(op: &str, err: std::io::Error) -> CoreError {
    if err.kind() == std::io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(5) {
        CoreError::PermissionDenied(format!("{op}: {err}"))
    } else {
        CoreError::TransientIo(format!("{op}: {err}"))
    }
}
