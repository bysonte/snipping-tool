use std::path::Path;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::ports::CoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PathProfile {
    #[default]
    Windows,
    Wsl,
}

pub fn next_capture_filename<F>(timestamp: OffsetDateTime, mut exists: F) -> String
where
    F: FnMut(&str) -> bool,
{
    let base = format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}_{:03}",
        timestamp.year(),
        u8::from(timestamp.month()),
        timestamp.day(),
        timestamp.hour(),
        timestamp.minute(),
        timestamp.second(),
        timestamp.millisecond()
    );
    let candidate = format!("{base}.png");
    if !exists(&candidate) {
        return candidate;
    }

    let mut suffix = 1u32;
    loop {
        let next = format!("{base}_{suffix}.png");
        if !exists(&next) {
            return next;
        }
        suffix += 1;
    }
}

pub fn format_cli_path(path: &Path, profile: PathProfile) -> Result<String, CoreError> {
    let raw = path
        .to_str()
        .ok_or_else(|| CoreError::InvalidPath("non-UTF8 capture path".to_string()))?;

    match profile {
        PathProfile::Windows => {
            if raw.contains(' ') {
                Ok(format!("\"{raw}\""))
            } else {
                Ok(raw.to_string())
            }
        }
        PathProfile::Wsl => {
            if raw.starts_with(r"\\") {
                return Err(CoreError::InvalidPath(
                    "UNC network paths are not directly mapped to /mnt/<drive> in WSL profile"
                        .to_string(),
                ));
            }
            let bytes = raw.as_bytes();
            if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
                return Err(CoreError::InvalidPath(format!(
                    "expected drive-letter Windows path for WSL conversion, got: {raw}"
                )));
            }
            let drive = (bytes[0] as char).to_ascii_lowercase();
            let rest = raw[2..].replace('\\', "/");
            let wsl = format!("/mnt/{drive}{rest}");
            if wsl.contains(' ') {
                let escaped = wsl.replace('\'', "'\\''");
                Ok(format!("'{escaped}'"))
            } else {
                Ok(wsl)
            }
        }
    }
}
