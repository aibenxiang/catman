use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, RwLock};

use crate::config::{self, SidecarTarget};
use crate::models::{ApiError, LaunchReq, LaunchResp, Profile, ProxyCheckResp, RunMarker, StatusResp};
use crate::storage;

const STDERR_BUFFER_MAX_BYTES: usize = 8192;
const STDERR_TAIL_MAX_CHARS: usize = 400;
const READY_TIMEOUT: Duration = Duration::from_secs(90);
const LAUNCH_PROXY_CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const STOP_GRACE_TIMEOUT: Duration = Duration::from_secs(5);
const CHROME_POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Debug)]
pub struct RunningProcess {
    pub pid: u32,
    pub port: u16,
    pub ws: Option<String>,
    pub cdp: Option<String>,
    pub is_process_group: bool,
    pub intentionally_stopped: Arc<AtomicBool>,
}

#[derive(Deserialize)]
struct ReadyPayload {
    ws: String,
}

#[derive(Clone)]
pub struct RuntimeManager {
    data_dir: PathBuf,
    sidecar: SidecarTarget,
    running: Arc<RwLock<HashMap<String, RunningProcess>>>,
    last_errors: Arc<RwLock<HashMap<String, String>>>,
    launch_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
}

impl RuntimeManager {
    pub fn new(data_dir: PathBuf, sidecar: SidecarTarget) -> Self {
        storage::clear_stale_run_markers(&data_dir);
        Self {
            data_dir,
            sidecar,
            running: Arc::new(RwLock::new(HashMap::new())),
            last_errors: Arc::new(RwLock::new(HashMap::new())),
            launch_locks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    async fn lock_for(&self, id: &str) -> Arc<Mutex<()>> {
        let mut map = self.launch_locks.lock().await;
        map.entry(id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub async fn running_count(&self) -> usize {
        self.running.read().await.len()
    }

    pub async fn get_running(&self, id: &str) -> Option<RunningProcess> {
        self.running.read().await.get(id).cloned()
    }

    pub async fn is_running(&self, id: &str) -> bool {
        self.running.read().await.contains_key(id)
    }

    pub async fn status(&self, id: &str) -> StatusResp {
        let running = self.running.read().await.get(id).cloned();
        let last_error = self.last_errors.read().await.get(id).cloned();
        match running {
            Some(proc) => StatusResp {
                running: true,
                ws: proc.ws,
                cdp: proc.cdp,
                port: Some(proc.port),
                pid: Some(proc.pid),
                last_error,
            },
            None => StatusResp {
                running: false,
                ws: None,
                cdp: None,
                port: None,
                pid: None,
                last_error,
            },
        }
    }

    pub async fn draw_preset(&self, os: &str) -> Result<Value, ApiError> {
        draw_preset(&self.sidecar, os).await
    }

    pub async fn check_proxy(&self, proxy_url: &str, timeout: Duration) -> Result<ProxyCheckResp, ApiError> {
        check_proxy(&self.sidecar, proxy_url, timeout).await
    }

    pub async fn launch(&self, profile: &Profile, req: LaunchReq) -> Result<LaunchResp, ApiError> {
        let lock = self.lock_for(&profile.id).await;
        let _guard = lock.lock().await;

        if let Some(existing) = self.get_running(&profile.id).await {
            return Ok(LaunchResp {
                ws: existing.ws,
                cdp: existing.cdp,
                port: existing.port,
                pid: existing.pid,
                attached: Some(true),
            });
        }

        let validated_url = if profile.engine == "chrome" {
            match req.url.as_deref() {
                Some(raw) => Some(validate_http_url(raw)?),
                None => None,
            }
        } else {
            req.url.clone()
        };

        let mut proxy_probe: Option<ProxyCheckResp> = None;
        if let Some(ref proxy_url) = profile.proxy_url {
            if !proxy_url.trim().is_empty() {
                let probe = check_proxy(&self.sidecar, proxy_url, LAUNCH_PROXY_CHECK_TIMEOUT).await?;
                if !probe.ok {
                    let reason = probe
                        .error
                        .unwrap_or_else(|| "proxy check failed".to_string());
                    return Err(ApiError::conflict(
                        "PROXY_UNREACHABLE",
                        format!("proxy unreachable: {reason}"),
                    ));
                }
                proxy_probe = Some(probe);
            }
        }

        if profile.engine == "chrome" {
            return self
                .launch_chrome(profile, req.headless.unwrap_or(profile.headless), validated_url, proxy_probe)
                .await;
        }

        self.launch_camoucat(profile, req).await
    }

    async fn launch_camoucat(&self, profile: &Profile, req: LaunchReq) -> Result<LaunchResp, ApiError> {
        let port = allocate_free_port().map_err(|e| {
            ApiError::internal("PORT_ALLOC_FAILED", format!("failed to allocate port: {e}"))
        })?;

        let launch_cfg = json!({
            "id": profile.id,
            "os": profile.os,
            "preset": profile.preset,
            "proxy_url": profile.proxy_url,
            "headless": req.headless.unwrap_or(profile.headless),
            "url": req.url,
            "ws_path": "camoucat",
            "port": port,
        });
        let cfg_bytes = serde_json::to_vec_pretty(&launch_cfg).map_err(|e| {
            ApiError::internal("CONFIG_SERIALIZE_FAILED", format!("failed to serialize launch config: {e}"))
        })?;
        let launch_cfg_path = storage::run_dir(&self.data_dir).join(format!("{}.launch.json", profile.id));
        storage::atomic_write_0600(&launch_cfg_path, &cfg_bytes).map_err(|e| {
            ApiError::internal("CONFIG_WRITE_FAILED", format!("failed to write launch config: {e}"))
        })?;

        let log_path = storage::log_file_path(&self.data_dir, &profile.id).map_err(|e| {
            let _ = std::fs::remove_file(&launch_cfg_path);
            ApiError::internal("LOG_OPEN_FAILED", format!("failed to prepare log dir: {e}"))
        })?;

        let mut cmd = build_sidecar_command(&self.sidecar);
        cmd.arg("serve")
            .arg("--config")
            .arg(&launch_cfg_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = std::fs::remove_file(&launch_cfg_path);
                return Err(ApiError::internal(
                    "SIDECAR_FAILED",
                    format!("failed to spawn sidecar: {e}"),
                ));
            }
        };

        let pid = match child.id() {
            Some(p) => p,
            None => {
                let _ = child.kill().await;
                let _ = std::fs::remove_file(&launch_cfg_path);
                return Err(ApiError::internal(
                    "SIDECAR_FAILED",
                    "sidecar process exited before pid was captured",
                ));
            }
        };

        let stdout = child.stdout.take().ok_or_else(|| {
            ApiError::internal("SIDECAR_FAILED", "missing sidecar stdout pipe")
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            ApiError::internal("SIDECAR_FAILED", "missing sidecar stderr pipe")
        })?;

        let stderr_tail = Arc::new(StdMutex::new(String::new()));
        let stderr_tail_clone = stderr_tail.clone();
        let stderr_task = tokio::spawn(async move {
            pump_stderr(stderr, log_path, stderr_tail_clone).await;
        });

        let mut stdout_lines = BufReader::new(stdout).lines();
        let ready_res = tokio::time::timeout(READY_TIMEOUT, async {
            while let Some(line) = stdout_lines
                .next_line()
                .await
                .map_err(|e| format!("failed reading sidecar stdout: {e}"))?
            {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("READY ") {
                    let parsed: ReadyPayload = serde_json::from_str(rest.trim())
                        .map_err(|e| format!("invalid READY payload: {e}"))?;
                    return Ok(parsed.ws);
                }
            }
            Err("sidecar exited before emitting READY".to_string())
        })
        .await;

        let ws = match ready_res {
            Ok(Ok(ws)) => ws,
            Ok(Err(reason)) => {
                send_signal(pid, libc::SIGKILL);
                let _ = child.wait().await;
                let _ = tokio::time::timeout(Duration::from_millis(500), stderr_task).await;
                let _ = std::fs::remove_file(&launch_cfg_path);
                let tail = read_stderr_tail(&stderr_tail);
                let msg = format_sidecar_failure(&reason, &tail);
                self.last_errors
                    .write()
                    .await
                    .insert(profile.id.clone(), msg.clone());
                return Err(ApiError::internal("SIDECAR_FAILED", msg));
            }
            Err(_) => {
                send_signal(pid, libc::SIGKILL);
                let _ = child.wait().await;
                let _ = tokio::time::timeout(Duration::from_millis(500), stderr_task).await;
                let _ = std::fs::remove_file(&launch_cfg_path);
                let tail = read_stderr_tail(&stderr_tail);
                let msg = format_sidecar_failure("sidecar READY timed out after 90s", &tail);
                self.last_errors
                    .write()
                    .await
                    .insert(profile.id.clone(), msg.clone());
                return Err(ApiError::internal("SIDECAR_FAILED", msg));
            }
        };

        let _ = std::fs::remove_file(&launch_cfg_path);

        let intentionally_stopped = Arc::new(AtomicBool::new(false));
        let proc_info = RunningProcess {
            pid,
            port,
            ws: Some(ws.clone()),
            cdp: None,
            is_process_group: false,
            intentionally_stopped: intentionally_stopped.clone(),
        };

        self.running
            .write()
            .await
            .insert(profile.id.clone(), proc_info);
        self.last_errors.write().await.remove(&profile.id);

        let marker = RunMarker {
            id: profile.id.clone(),
            engine: "camoucat".to_string(),
            pid,
            port,
            ws: Some(ws.clone()),
            cdp: None,
            started_at: Utc::now(),
        };
        if let Err(e) = storage::write_run_marker(&self.data_dir, &marker) {
            eprintln!("warning: failed to write run marker for {}: {e}", profile.id);
        }

        let running_map = self.running.clone();
        let last_errors_map = self.last_errors.clone();
        let data_dir = self.data_dir.clone();
        let profile_id = profile.id.clone();

        tokio::spawn(async move {
            // Drain stdout until EOF so the child never blocks on stdout writes.
            while let Ok(Some(_)) = stdout_lines.next_line().await {}
            let exit_status = child.wait().await;
            let _ = tokio::time::timeout(Duration::from_millis(500), stderr_task).await;

            {
                let mut map = running_map.write().await;
                if map.get(&profile_id).map(|p| p.pid) == Some(pid) {
                    map.remove(&profile_id);
                }
            }
            storage::remove_run_marker(&data_dir, &profile_id);

            if !intentionally_stopped.load(Ordering::SeqCst) {
                let reason = match exit_status {
                    Ok(status) => format!("sidecar exited unexpectedly ({status})"),
                    Err(err) => format!("sidecar wait error: {err}"),
                };
                let tail = read_stderr_tail(&stderr_tail);
                let msg = format_sidecar_failure(&reason, &tail);
                last_errors_map.write().await.insert(profile_id, msg);
            }
        });

        Ok(LaunchResp {
            ws: Some(ws),
            cdp: None,
            port,
            pid,
            attached: None,
        })
    }

    async fn launch_chrome(
        &self,
        profile: &Profile,
        headless: bool,
        url: Option<String>,
        proxy_probe: Option<ProxyCheckResp>,
    ) -> Result<LaunchResp, ApiError> {
        let chrome_bin = config::resolve_chrome_bin().map_err(|searched| {
            let paths = searched
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            ApiError::internal(
                "ENGINE_NOT_FOUND",
                format!("chrome engine binary not found; searched: {paths}"),
            )
        })?;

        let port = allocate_free_port().map_err(|e| {
            ApiError::internal("PORT_ALLOC_FAILED", format!("failed to allocate port: {e}"))
        })?;

        let user_data_dir = storage::chrome_profile_dir(&self.data_dir, &profile.id).map_err(|e| {
            ApiError::internal("STORAGE_ERROR", format!("invalid chrome profile dir: {e}"))
        })?;
        std::fs::create_dir_all(&user_data_dir).map_err(|e| {
            ApiError::internal(
                "STORAGE_ERROR",
                format!("failed to create chrome profile dir {}: {e}", user_data_dir.display()),
            )
        })?;

        let log_path = storage::log_file_path(&self.data_dir, &profile.id).map_err(|e| {
            ApiError::internal("LOG_OPEN_FAILED", format!("failed to prepare log dir: {e}"))
        })?;

        let seed = profile.chrome_seed.unwrap_or(1).max(1);
        let proxy_url = profile
            .proxy_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let timezone = proxy_probe
            .as_ref()
            .and_then(|p| p.timezone.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let country = proxy_probe
            .as_ref()
            .and_then(|p| p.country.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let args = build_chrome_launch_args(ChromeLaunchSpec {
            chrome_seed: seed,
            os: &profile.os,
            timezone,
            country,
            proxy_url,
            user_data_dir: &user_data_dir,
            port,
            headless,
            url: url.as_deref(),
        });

        let mut cmd = Command::new(&chrome_bin);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd.spawn().map_err(|e| {
            ApiError::internal(
                "ENGINE_FAILED",
                format!("failed to spawn chrome binary {}: {e}", chrome_bin.display()),
            )
        })?;

        let pid = match child.id() {
            Some(p) => p,
            None => {
                let _ = child.kill().await;
                return Err(ApiError::internal(
                    "ENGINE_FAILED",
                    "chrome process exited before pid was captured",
                ));
            }
        };

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ApiError::internal("ENGINE_FAILED", "missing chrome stdout pipe"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| ApiError::internal("ENGINE_FAILED", "missing chrome stderr pipe"))?;

        let opened_log = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .await
            .ok();
        let shared_log = Arc::new(Mutex::new(opened_log));
        let log_tail = Arc::new(StdMutex::new(String::new()));

        let stdout_task = tokio::spawn(pump_stream_to_log(
            stdout,
            shared_log.clone(),
            log_tail.clone(),
        ));
        let stderr_task = tokio::spawn(pump_stream_to_log(
            stderr,
            shared_log,
            log_tail.clone(),
        ));

        let ready_timeout = config::chrome_ready_timeout();
        let version_url = format!("http://127.0.0.1:{port}/json/version");
        let http = reqwest::Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| ApiError::internal("ENGINE_FAILED", format!("failed building http client: {e}")))?;

        let deadline = tokio::time::Instant::now() + ready_timeout;
        let ready_err: Option<String> = loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    break Some(format!("chrome exited early ({status})"));
                }
                Ok(None) => {}
                Err(e) => {
                    break Some(format!("failed checking chrome process status: {e}"));
                }
            }

            let now = tokio::time::Instant::now();
            if now >= deadline {
                break Some(format!(
                    "chrome CDP readiness timed out after {}ms",
                    ready_timeout.as_millis()
                ));
            }
            let remaining = deadline.saturating_duration_since(now);
            let req_timeout = remaining.min(Duration::from_millis(500));

            if let Ok(resp) = http.get(&version_url).timeout(req_timeout).send().await {
                if resp.status().is_success() {
                    if let Ok(val) = resp.json::<Value>().await {
                        if val.is_object() {
                            break None;
                        }
                    }
                }
            }

            let after = tokio::time::Instant::now();
            if after >= deadline {
                break Some(format!(
                    "chrome CDP readiness timed out after {}ms",
                    ready_timeout.as_millis()
                ));
            }
            let sleep_dur = deadline
                .saturating_duration_since(after)
                .min(CHROME_POLL_INTERVAL);
            tokio::time::sleep(sleep_dur).await;
        };

        if let Some(reason) = ready_err {
            send_group_signal(pid, libc::SIGKILL);
            let _ = child.wait().await;
            let _ = tokio::time::timeout(Duration::from_millis(500), stdout_task).await;
            let _ = tokio::time::timeout(Duration::from_millis(500), stderr_task).await;
            let tail = read_stderr_tail(&log_tail);
            let msg = format_engine_failure(&reason, &tail);
            self.last_errors
                .write()
                .await
                .insert(profile.id.clone(), msg.clone());
            return Err(ApiError::internal("ENGINE_FAILED", msg));
        }

        let cdp = format!("http://127.0.0.1:{port}");
        let intentionally_stopped = Arc::new(AtomicBool::new(false));
        let proc_info = RunningProcess {
            pid,
            port,
            ws: None,
            cdp: Some(cdp.clone()),
            is_process_group: true,
            intentionally_stopped: intentionally_stopped.clone(),
        };

        self.running
            .write()
            .await
            .insert(profile.id.clone(), proc_info);
        self.last_errors.write().await.remove(&profile.id);

        let marker = RunMarker {
            id: profile.id.clone(),
            engine: "chrome".to_string(),
            pid,
            port,
            ws: None,
            cdp: Some(cdp.clone()),
            started_at: Utc::now(),
        };
        if let Err(e) = storage::write_run_marker(&self.data_dir, &marker) {
            eprintln!("warning: failed to write run marker for {}: {e}", profile.id);
        }

        let running_map = self.running.clone();
        let last_errors_map = self.last_errors.clone();
        let data_dir = self.data_dir.clone();
        let profile_id = profile.id.clone();

        tokio::spawn(async move {
            let exit_status = child.wait().await;
            let _ = tokio::time::timeout(Duration::from_millis(500), stdout_task).await;
            let _ = tokio::time::timeout(Duration::from_millis(500), stderr_task).await;

            {
                let mut map = running_map.write().await;
                if map.get(&profile_id).map(|p| p.pid) == Some(pid) {
                    map.remove(&profile_id);
                }
            }
            storage::remove_run_marker(&data_dir, &profile_id);

            if !intentionally_stopped.load(Ordering::SeqCst) {
                let reason = match exit_status {
                    Ok(status) => format!("chrome exited unexpectedly ({status})"),
                    Err(err) => format!("chrome wait error: {err}"),
                };
                let tail = read_stderr_tail(&log_tail);
                let msg = format_engine_failure(&reason, &tail);
                last_errors_map.write().await.insert(profile_id, msg);
            }
        });

        Ok(LaunchResp {
            ws: None,
            cdp: Some(cdp),
            port,
            pid,
            attached: None,
        })
    }

    pub async fn stop(&self, id: &str) -> Result<bool, ApiError> {
        let proc_info = match self.get_running(id).await {
            Some(p) => p,
            None => return Ok(false),
        };

        proc_info.intentionally_stopped.store(true, Ordering::SeqCst);
        // Send SIGTERM to the main browser PID first so Chromium can gracefully flush
        // Cookies/LocalStorage and shut down child helper processes; escalate to process-group
        // SIGKILL only if it does not exit within the grace period.
        send_signal(proc_info.pid, libc::SIGTERM);

        let deadline = tokio::time::Instant::now() + STOP_GRACE_TIMEOUT;
        while tokio::time::Instant::now() < deadline {
            if self.get_running(id).await.map(|p| p.pid) != Some(proc_info.pid) {
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Timed out after SIGTERM; escalate to SIGKILL.
        if proc_info.is_process_group {
            send_group_signal(proc_info.pid, libc::SIGKILL);
        } else {
            send_signal(proc_info.pid, libc::SIGKILL);
        }
        let kill_deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while tokio::time::Instant::now() < kill_deadline {
            if self.get_running(id).await.map(|p| p.pid) != Some(proc_info.pid) {
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        {
            let mut map = self.running.write().await;
            if map.get(id).map(|p| p.pid) == Some(proc_info.pid) {
                map.remove(id);
            }
        }
        storage::remove_run_marker(&self.data_dir, id);
        Ok(true)
    }

    pub async fn shutdown_all(&self) {
        let ids: Vec<String> = self.running.read().await.keys().cloned().collect();
        for id in ids {
            let _ = self.stop(&id).await;
        }
    }
}

pub fn build_sidecar_command(target: &SidecarTarget) -> Command {
    match target {
        SidecarTarget::Python { python, script } => {
            let mut cmd = Command::new(python);
            cmd.arg(script);
            cmd
        }
        SidecarTarget::Binary(bin) => Command::new(bin),
    }
}

pub async fn draw_preset(target: &SidecarTarget, os: &str) -> Result<Value, ApiError> {
    let mut cmd = build_sidecar_command(target);
    cmd.arg("draw-preset")
        .arg("--os")
        .arg(os)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let child = cmd.spawn().map_err(|e| {
        ApiError::internal("SIDECAR_FAILED", format!("failed to spawn draw-preset: {e}"))
    })?;

    let output = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
        .await
        .map_err(|_| ApiError::internal("SIDECAR_FAILED", "draw-preset timed out"))?
        .map_err(|e| ApiError::internal("SIDECAR_FAILED", format!("draw-preset wait error: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = format_sidecar_failure(
            &format!("draw-preset exited with {}", output.status),
            stderr.trim(),
        );
        return Err(ApiError::internal("SIDECAR_FAILED", msg));
    }

    let val: Value = serde_json::from_slice(&output.stdout).map_err(|e| {
        ApiError::internal(
            "SIDECAR_FAILED",
            format!("invalid JSON from draw-preset: {e}"),
        )
    })?;
    if !val.is_object() {
        return Err(ApiError::internal(
            "SIDECAR_FAILED",
            "draw-preset output is not a JSON object",
        ));
    }
    Ok(val)
}

pub async fn check_proxy(
    target: &SidecarTarget,
    proxy_url: &str,
    timeout: Duration,
) -> Result<ProxyCheckResp, ApiError> {
    let mut cmd = build_sidecar_command(target);
    cmd.arg("proxy-check")
        .arg("--proxy-url")
        .arg(proxy_url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| {
        ApiError::internal("SIDECAR_FAILED", format!("failed to spawn proxy-check: {e}"))
    })?;

    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let wait_res = tokio::time::timeout(timeout, child.wait()).await;
    let status = match wait_res {
        Ok(Ok(status)) => status,
        Ok(Err(e)) => {
            return Ok(ProxyCheckResp {
                ok: false,
                exit_ip: None,
                country: None,
                region: None,
                city: None,
                timezone: None,
                org: None,
                latency_ms: timeout.as_millis() as u64,
                error: Some(format!("proxy-check wait failed: {e}")),
            });
        }
        Err(_) => {
            if let Some(p) = pid {
                send_signal(p, libc::SIGKILL);
            }
            let _ = child.wait().await;
            return Ok(ProxyCheckResp {
                ok: false,
                exit_ip: None,
                country: None,
                region: None,
                city: None,
                timezone: None,
                org: None,
                latency_ms: timeout.as_millis() as u64,
                error: Some("proxy check timed out".to_string()),
            });
        }
    };

    let mut out_bytes = Vec::new();
    if let Some(mut out) = stdout {
        let _ = out.read_to_end(&mut out_bytes).await;
    }
    let mut err_bytes = Vec::new();
    if let Some(mut err) = stderr {
        let _ = err.read_to_end(&mut err_bytes).await;
    }

    if let Ok(parsed) = serde_json::from_slice::<ProxyCheckResp>(&out_bytes) {
        return Ok(parsed);
    }

    let stderr_str = String::from_utf8_lossy(&err_bytes).trim().to_string();
    let err_msg = if stderr_str.is_empty() {
        format!("proxy-check exited with {status} and produced invalid output")
    } else {
        truncate_tail_chars(&stderr_str, STDERR_TAIL_MAX_CHARS)
    };
    Ok(ProxyCheckResp {
        ok: false,
        exit_ip: None,
        country: None,
        region: None,
        city: None,
        timezone: None,
        org: None,
        latency_ms: 0,
        error: Some(err_msg),
    })
}

fn allocate_free_port() -> std::io::Result<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    Ok(listener.local_addr()?.port())
}

fn send_signal(pid: u32, sig: i32) {
    unsafe {
        libc::kill(pid as libc::pid_t, sig);
    }
}

fn send_group_signal(pgid: u32, sig: i32) {
    #[cfg(unix)]
    unsafe {
        libc::killpg(pgid as libc::pid_t, sig);
    }
    #[cfg(not(unix))]
    send_signal(pgid, sig);
}

#[derive(Clone, Debug)]
pub struct ChromeLaunchSpec<'a> {
    pub chrome_seed: u32,
    pub os: &'a str,
    pub timezone: Option<&'a str>,
    pub country: Option<&'a str>,
    pub proxy_url: Option<&'a str>,
    pub user_data_dir: &'a Path,
    pub port: u16,
    pub headless: bool,
    pub url: Option<&'a str>,
}

/// Map profile OS to `--fingerprint-platform-version`.
pub fn chrome_platform_version(os: &str) -> &'static str {
    match os {
        "macos" => "15.2.0",
        "windows" => "10.0.0",
        "linux" => "6.8.0",
        _ => "15.2.0",
    }
}

/// Map proxy exit ISO country code to `--lang` value.
pub fn chrome_lang_for_country(country: Option<&str>) -> &'static str {
    let Some(raw) = country else {
        return "en-US";
    };
    match raw.trim().to_ascii_uppercase().as_str() {
        "US" => "en-US",
        "GB" => "en-GB",
        "CA" => "en-CA",
        "AU" => "en-AU",
        "JP" => "ja-JP",
        "KR" => "ko-KR",
        "SG" => "en-US",
        "DE" => "de-DE",
        "FR" => "fr-FR",
        "CN" => "zh-CN",
        "TW" => "zh-TW",
        "HK" => "zh-HK",
        _ => "en-US",
    }
}

/// Validate a launch URL as `http://` or `https://`.
pub fn validate_http_url(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    let parsed = reqwest::Url::parse(trimmed).map_err(|e| {
        ApiError::bad_request("INVALID_URL", format!("invalid url {trimmed:?}: {e}"))
    })?;
    let scheme = parsed.scheme();
    if (scheme != "http" && scheme != "https") || !parsed.has_host() {
        return Err(ApiError::bad_request(
            "INVALID_URL",
            format!("url must use http or https scheme with host: {trimmed:?}"),
        ));
    }
    Ok(trimmed.to_string())
}

/// Pure function assembling fingerprint-chromium CLI flags.
pub fn build_chrome_launch_args(spec: ChromeLaunchSpec<'_>) -> Vec<String> {
    let proxy = spec
        .proxy_url
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let lang = if proxy.is_some() {
        chrome_lang_for_country(spec.country)
    } else {
        "en-US"
    };
    let base_lang = lang.split('-').next().unwrap_or(lang);

    let mut args = vec![
        "--use-mock-keychain".to_string(),
        "--password-store=basic".to_string(),
        format!("--fingerprint={}", spec.chrome_seed),
        format!("--fingerprint-platform={}", spec.os),
        format!(
            "--fingerprint-platform-version={}",
            chrome_platform_version(spec.os)
        ),
        "--fingerprint-brand=Chrome".to_string(),
    ];

    if proxy.is_some() {
        if let Some(tz) = spec.timezone.map(str::trim).filter(|s| !s.is_empty()) {
            args.push(format!("--timezone={tz}"));
        }
    }

    args.push(format!("--lang={lang}"));
    args.push(format!("--accept-lang={lang},{base_lang}"));

    if let Some(proxy_url) = proxy {
        args.push(format!("--proxy-server={proxy_url}"));
    }

    args.push(format!("--user-data-dir={}", spec.user_data_dir.display()));
    args.push(format!("--remote-debugging-port={}", spec.port));
    args.push("--no-first-run".to_string());
    args.push("--no-default-browser-check".to_string());

    if spec.headless {
        args.push("--headless=new".to_string());
    }

    let target_url = spec
        .url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("about:blank");
    args.push(target_url.to_string());

    args
}

async fn pump_stream_to_log<R: AsyncRead + Unpin>(
    mut reader: R,
    log_file: Arc<Mutex<Option<tokio::fs::File>>>,
    tail_buf: Arc<StdMutex<String>>,
) {
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let chunk = &buf[..n];
                {
                    let mut guard = log_file.lock().await;
                    if let Some(ref mut f) = *guard {
                        let _ = f.write_all(chunk).await;
                        let _ = f.flush().await;
                    }
                }
                let text = String::from_utf8_lossy(chunk);
                if let Ok(mut guard) = tail_buf.lock() {
                    guard.push_str(&text);
                    if guard.len() > STDERR_BUFFER_MAX_BYTES {
                        let excess = guard.len() - STDERR_BUFFER_MAX_BYTES;
                        let mut cut = excess;
                        while cut < guard.len() && !guard.is_char_boundary(cut) {
                            cut += 1;
                        }
                        guard.drain(..cut);
                    }
                }
            }
        }
    }
}

fn format_engine_failure(reason: &str, log_tail: &str) -> String {
    if log_tail.is_empty() {
        reason.to_string()
    } else {
        let tail = truncate_tail_chars(log_tail, STDERR_TAIL_MAX_CHARS);
        format!("{reason}; log: {tail}")
    }
}

async fn pump_stderr(
    mut stderr: tokio::process::ChildStderr,
    log_path: PathBuf,
    tail_buf: Arc<StdMutex<String>>,
) {
    let mut log_file = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .await
        .ok();

    let mut buf = [0u8; 4096];
    loop {
        match stderr.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let chunk = &buf[..n];
                if let Some(ref mut f) = log_file {
                    let _ = f.write_all(chunk).await;
                    let _ = f.flush().await;
                }
                let text = String::from_utf8_lossy(chunk);
                if let Ok(mut guard) = tail_buf.lock() {
                    guard.push_str(&text);
                    if guard.len() > STDERR_BUFFER_MAX_BYTES {
                        let excess = guard.len() - STDERR_BUFFER_MAX_BYTES;
                        let mut cut = excess;
                        while cut < guard.len() && !guard.is_char_boundary(cut) {
                            cut += 1;
                        }
                        guard.drain(..cut);
                    }
                }
            }
        }
    }
}

fn read_stderr_tail(tail_buf: &Arc<StdMutex<String>>) -> String {
    match tail_buf.lock() {
        Ok(guard) => truncate_tail_chars(guard.trim(), STDERR_TAIL_MAX_CHARS),
        Err(_) => String::new(),
    }
}

fn truncate_tail_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    s.chars().skip(count - max_chars).collect()
}

fn format_sidecar_failure(reason: &str, stderr_tail: &str) -> String {
    if stderr_tail.is_empty() {
        reason.to_string()
    } else {
        let tail = truncate_tail_chars(stderr_tail, STDERR_TAIL_MAX_CHARS);
        format!("{reason}; stderr: {tail}")
    }
}
