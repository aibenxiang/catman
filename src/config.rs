use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rand::RngCore;

pub const DEFAULT_URL: &str = "http://127.0.0.1:41080";
pub const DEFAULT_PORT: u16 = 41080;
pub const DEFAULT_PYTHON: &str = "python3";
pub const CHROME_REL_PATH: &str = "engines/Chromium-148.app/Contents/MacOS/Chromium";
pub const CHROME_BROWSER_VERSION: &str = "148.0.7778.215";
pub const DEFAULT_CHROME_READY_TIMEOUT_MS: u64 = 30_000;

#[derive(Clone, Debug)]
pub enum SidecarTarget {
    Python { python: PathBuf, script: PathBuf },
    Binary(PathBuf),
}

/// Resolve the data directory (`CATMAN_DATA_DIR` or `dirs::data_dir()/catman`).
pub fn data_dir() -> PathBuf {
    if let Ok(val) = std::env::var("CATMAN_DATA_DIR") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let base = dirs::data_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("catman")
}

/// Resolve the bearer token file path (`CATMAN_TOKEN_FILE` or `~/.config/catman/token`).
pub fn token_file() -> PathBuf {
    if let Ok(val) = std::env::var("CATMAN_TOKEN_FILE") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join(".config").join("catman").join("token")
}

/// Resolve the daemon base URL (`CATMAN_URL` or `http://127.0.0.1:41080`).
pub fn catman_url() -> String {
    if let Ok(val) = std::env::var("CATMAN_URL") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return trimmed.trim_end_matches('/').to_string();
        }
    }
    DEFAULT_URL.to_string()
}

/// Resolve how to invoke the sidecar (`CATMAN_SIDECAR_BIN` or `<python> <script>`).
pub fn sidecar_target() -> SidecarTarget {
    if let Ok(bin) = std::env::var("CATMAN_SIDECAR_BIN") {
        let trimmed = bin.trim();
        if !trimmed.is_empty() {
            return SidecarTarget::Binary(PathBuf::from(trimmed));
        }
    }

    let python = std::env::var("CATMAN_PYTHON")
        .ok()
        .and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
        })
        .unwrap_or_else(|| PathBuf::from(DEFAULT_PYTHON));

    let script = std::env::var("CATMAN_SIDECAR")
        .ok()
        .and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
        })
        .unwrap_or_else(default_sidecar_script);

    SidecarTarget::Python { python, script }
}

fn default_sidecar_script() -> PathBuf {
    if let Ok(cwd) = std::env::current_dir() {
        let candidate = cwd.join("sidecar").join("catman_sidecar.py");
        if candidate.exists() {
            return candidate;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1) {
            let candidate = ancestor.join("sidecar").join("catman_sidecar.py");
            if candidate.exists() {
                return candidate;
            }
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("sidecar")
        .join("catman_sidecar.py")
}

/// Resolve the Chromium binary path (`CATMAN_CHROME_BIN` -> exe/../engines/... -> exe/../../engines/... -> `$HOME/.local/share/catman/engines/...`).
pub fn resolve_chrome_bin() -> Result<PathBuf, Vec<PathBuf>> {
    let env_bin = std::env::var("CATMAN_CHROME_BIN")
        .ok()
        .and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
        })
        .map(PathBuf::from);
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let home_dir = dirs::home_dir();

    resolve_chrome_bin_from(
        env_bin.as_deref(),
        exe_dir.as_deref(),
        home_dir.as_deref(),
    )
}

/// Pure testable helper for resolving the Chromium binary path in priority order.
pub fn resolve_chrome_bin_from(
    env_bin: Option<&Path>,
    exe_dir: Option<&Path>,
    home_dir: Option<&Path>,
) -> Result<PathBuf, Vec<PathBuf>> {
    if let Some(path) = env_bin {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        return Err(vec![path.to_path_buf()]);
    }

    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        let one_up = dir
            .parent()
            .map(|p| p.join(CHROME_REL_PATH))
            .unwrap_or_else(|| dir.join("..").join(CHROME_REL_PATH));
        let two_up = dir
            .parent()
            .and_then(|p| p.parent())
            .map(|p| p.join(CHROME_REL_PATH))
            .unwrap_or_else(|| dir.join("..").join("..").join(CHROME_REL_PATH));
        candidates.push(one_up);
        candidates.push(two_up);
    }
    if let Some(home) = home_dir {
        candidates.push(
            home.join(".local")
                .join("share")
                .join("catman")
                .join(CHROME_REL_PATH),
        );
    }

    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }

    Err(candidates)
}

/// Resolve Chrome readiness polling timeout (`CATMAN_CHROME_READY_TIMEOUT_MS` or 30000 ms).
pub fn chrome_ready_timeout() -> Duration {
    if let Ok(val) = std::env::var("CATMAN_CHROME_READY_TIMEOUT_MS") {
        if let Ok(ms) = val.trim().parse::<u64>() {
            if ms > 0 {
                return Duration::from_millis(ms);
            }
        }
    }
    Duration::from_millis(DEFAULT_CHROME_READY_TIMEOUT_MS)
}

/// Load existing token or generate a new 32-byte random hex token with 0600 permissions.
pub fn ensure_token(path: &Path) -> io::Result<String> {
    if path.exists() {
        let existing = fs::read_to_string(path)?;
        let trimmed = existing.trim().to_string();
        if !trimmed.is_empty() {
            set_mode_0600(path)?;
            return Ok(trimmed);
        }
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();

    write_0600(path, format!("{token}\n").as_bytes())?;
    Ok(token)
}

/// Read bearer token from disk for CLI client calls.
pub fn read_token(path: &Path) -> io::Result<String> {
    let raw = fs::read_to_string(path)?;
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("token file is empty: {}", path.display()),
        ));
    }
    Ok(trimmed)
}

pub fn set_mode_0600(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub fn write_0600(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(contents)?;
    file.sync_all()?;
    set_mode_0600(path)?;
    Ok(())
}
