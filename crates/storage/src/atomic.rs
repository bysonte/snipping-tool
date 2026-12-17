use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use snip_core::ports::CoreError;

use crate::map_io_err;

pub fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    let parent = target.parent().ok_or_else(|| {
        CoreError::InvalidPath(format!("path without parent: {}", target.display()))
    })?;
    fs::create_dir_all(parent).map_err(|e| map_io_err("create parent dir", e))?;

    let tmp_path = temp_path_for(target);
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp_path)
            .map_err(|e| map_io_err("open temp file", e))?;
        file.write_all(bytes)
            .map_err(|e| map_io_err("write temp file", e))?;
        file.sync_all()
            .map_err(|e| map_io_err("sync temp file", e))?;
    }

    let retry_delays_ms = [10u64, 25, 60, 120];
    let mut attempt = 0usize;
    loop {
        match fs::rename(&tmp_path, target) {
            Ok(()) => return Ok(()),
            Err(err) => {
                let is_sharing_or_access = matches!(err.raw_os_error(), Some(32 | 5));
                if is_sharing_or_access && attempt < retry_delays_ms.len() {
                    thread::sleep(Duration::from_millis(retry_delays_ms[attempt]));
                    attempt += 1;
                    continue;
                }
                let _ = fs::remove_file(&tmp_path);
                return Err(map_io_err("atomic rename", err));
            }
        }
    }
}

pub fn validate_writable_dir(dir: &Path) -> Result<(), CoreError> {
    fs::create_dir_all(dir).map_err(|e| map_io_err("create output_dir", e))?;
    let probe = dir.join(format!(".snip_write_probe_{}.tmp", std::process::id()));
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&probe)
        .map_err(|e| map_io_err("probe output_dir", e))?;
    drop(file);
    let _ = fs::remove_file(&probe);
    Ok(())
}

fn temp_path_for(target: &Path) -> PathBuf {
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact");
    target.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()))
}

#[allow(dead_code)]
fn _touch_file_type(_: File) {}
