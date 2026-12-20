use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::config::set_mode_0600;
use crate::models::{Profile, RunMarker};

pub fn profiles_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("profiles")
}

pub fn state_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("state")
}

pub fn chrome_profiles_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("chrome-profiles")
}

pub fn chrome_profile_dir(data_dir: &Path, id: &str) -> io::Result<PathBuf> {
    if !validate_profile_id(id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid profile id",
        ));
    }
    Ok(chrome_profiles_dir(data_dir).join(id))
}

pub fn run_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(".run")
}

pub fn logs_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("logs")
}

pub fn validate_profile_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn profile_path(data_dir: &Path, id: &str) -> io::Result<PathBuf> {
    if !validate_profile_id(id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid profile id",
        ));
    }
    Ok(profiles_dir(data_dir).join(format!("{id}.json")))
}

pub fn state_path(data_dir: &Path, id: &str) -> io::Result<PathBuf> {
    if !validate_profile_id(id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid profile id",
        ));
    }
    Ok(state_dir(data_dir).join(format!("{id}.json")))
}

fn state_revision_path(data_dir: &Path, id: &str) -> io::Result<PathBuf> {
    if !validate_profile_id(id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid profile id",
        ));
    }
    Ok(state_dir(data_dir).join(format!("{id}.rev")))
}

/// Monotonic revision of a profile's saved storage state. It advances on
/// successful PUT and explicit DELETE so a session holding an old snapshot
/// cannot silently write back after the user cleared it.
pub fn read_state_revision(data_dir: &Path, id: &str) -> io::Result<u64> {
    let path = state_revision_path(data_dir, id)?;
    match fs::read_to_string(&path) {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(0);
            }
            trimmed.parse::<u64>().map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid storage-state revision: {e}"),
                )
            })
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e),
    }
}

pub fn bump_state_revision(data_dir: &Path, id: &str) -> io::Result<u64> {
    let current = read_state_revision(data_dir, id)?;
    let next = current.checked_add(1).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "storage-state revision overflow")
    })?;
    let path = state_revision_path(data_dir, id)?;
    atomic_write_0600(&path, format!("{next}\n").as_bytes())?;
    Ok(next)
}

pub fn run_marker_path(data_dir: &Path, id: &str) -> io::Result<PathBuf> {
    if !validate_profile_id(id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid profile id",
        ));
    }
    Ok(run_dir(data_dir).join(format!("{id}.json")))
}

pub fn log_file_path(data_dir: &Path, id: &str) -> io::Result<PathBuf> {
    if !validate_profile_id(id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid profile id",
        ));
    }
    let dir = logs_dir(data_dir);
    fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{id}.log")))
}

/// Atomically write bytes to `target` with 0600 permissions using temp file + sync + rename.
pub fn atomic_write_0600(target: &Path, contents: &[u8]) -> io::Result<()> {
    let parent = target.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "target path has no parent")
    })?;
    fs::create_dir_all(parent)?;

    let tmp_name = format!(".tmp.{}", Uuid::new_v4());
    let tmp_path = parent.join(tmp_name);

    let write_res = (|| -> io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        set_mode_0600(&tmp_path)?;
        fs::rename(&tmp_path, target)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

pub fn save_profile(data_dir: &Path, profile: &Profile) -> io::Result<()> {
    let path = profile_path(data_dir, &profile.id)?;
    let bytes = serde_json::to_vec_pretty(profile)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    atomic_write_0600(&path, &bytes)
}

pub fn load_profile(data_dir: &Path, id: &str) -> io::Result<Profile> {
    let path = profile_path(data_dir, id)?;
    let raw = fs::read_to_string(&path)?;
    serde_json::from_str::<Profile>(&raw)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Load all valid profiles sorted by created_at (then name, id), skipping corrupted files.
pub fn list_profiles(data_dir: &Path) -> io::Result<(Vec<Profile>, Vec<String>)> {
    let dir = profiles_dir(data_dir);
    if !dir.exists() {
        return Ok((Vec::new(), Vec::new()));
    }

    let mut profiles = Vec::new();
    let mut warnings = Vec::new();

    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let file_name = match path.file_name().and_then(|s| s.to_str()) {
            Some(name) => name.to_string(),
            None => continue,
        };
        if file_name.starts_with('.') || !file_name.ends_with(".json") {
            continue;
        }

        match fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|raw| serde_json::from_str::<Profile>(&raw).map_err(|e| e.to_string()))
        {
            Ok(profile) => profiles.push(profile),
            Err(err) => warnings.push(format!("skipped corrupted profile {file_name}: {err}")),
        }
    }

    profiles.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
    warnings.sort();

    Ok((profiles, warnings))
}

pub fn delete_profile(data_dir: &Path, id: &str) -> io::Result<bool> {
    let path = profile_path(data_dir, id)?;
    if !path.exists() {
        return Ok(false);
    }

    // Clean derived data first. Keep the primary profile file until every
    // derived artifact is gone so a partial failure remains retryable.
    if let Ok(marker) = run_marker_path(data_dir, id) {
        remove_file_if_exists(&marker)?;
    }
    delete_storage_state(data_dir, id)?;
    remove_file_if_exists(&state_revision_path(data_dir, id)?)?;
    let chrome_dir = chrome_profile_dir(data_dir, id)?;
    if chrome_dir.exists() {
        fs::remove_dir_all(&chrome_dir)?;
    }
    remove_file_if_exists(&path)?;
    Ok(true)
}

fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn read_storage_state(data_dir: &Path, id: &str) -> io::Result<Option<Vec<u8>>> {
    let path = state_path(data_dir, id)?;
    match fs::read(&path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn write_storage_state(data_dir: &Path, id: &str, contents: &[u8]) -> io::Result<()> {
    let path = state_path(data_dir, id)?;
    atomic_write_0600(&path, contents)
}

pub fn delete_storage_state(data_dir: &Path, id: &str) -> io::Result<()> {
    let path = state_path(data_dir, id)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn storage_state_metadata(data_dir: &Path, id: &str) -> (bool, Option<DateTime<Utc>>) {
    let Ok(path) = state_path(data_dir, id) else {
        return (false, None);
    };
    let Ok(meta) = fs::metadata(&path) else {
        return (false, None);
    };
    if !meta.is_file() {
        return (false, None);
    }
    let updated_at = meta.modified().ok().map(DateTime::<Utc>::from);
    (true, updated_at)
}

pub fn write_run_marker(data_dir: &Path, marker: &RunMarker) -> io::Result<()> {
    let path = run_marker_path(data_dir, &marker.id)?;
    let bytes = serde_json::to_vec_pretty(marker)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    atomic_write_0600(&path, &bytes)
}

/// Remove a marker only when it still belongs to the given process generation.
/// This prevents a late supervisor of an old process from deleting the marker
/// written by a newer launch of the same profile.
pub fn remove_run_marker_if_matches(data_dir: &Path, id: &str, pid: u32, generation: u64) {
    let Ok(path) = run_marker_path(data_dir, id) else {
        return;
    };
    let Ok(raw) = fs::read_to_string(&path) else {
        return;
    };
    let Ok(marker) = serde_json::from_str::<RunMarker>(&raw) else {
        return;
    };
    if marker.pid == pid && marker.generation == generation {
        let _ = fs::remove_file(path);
    }
}

pub fn clear_stale_run_markers(data_dir: &Path) {
    let dir = run_dir(data_dir);
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let _ = fs::remove_file(path);
            }
        }
    }
}
