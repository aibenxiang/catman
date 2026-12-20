use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const DEFAULT_URL: &str = "http://127.0.0.1:41080";
const DEFAULT_PORT: u16 = 41080;

pub struct AppState {
    pub http: Client,
}

#[derive(Debug, Serialize)]
pub struct GuiError {
    pub kind: String,
    pub status: Option<u16>,
    pub code: String,
    pub message: String,
}

impl GuiError {
    fn daemon_unreachable(detail: impl std::fmt::Display) -> Self {
        Self {
            kind: "daemon_unreachable".to_string(),
            status: None,
            code: "DAEMON_UNREACHABLE".to_string(),
            message: format!("daemon 未运行（{detail}）"),
        }
    }

    fn unauthorized() -> Self {
        Self {
            kind: "unauthorized".to_string(),
            status: Some(401),
            code: "UNAUTHORIZED".to_string(),
            message: "token 不对".to_string(),
        }
    }

    fn client_error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: "client_error".to_string(),
            status: None,
            code: code.into(),
            message: message.into(),
        }
    }

    fn api_error(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: "api_error".to_string(),
            status: Some(status),
            code: code.into(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct ErrorEnvelope {
    error: ErrorDetail,
}

#[derive(Debug, Deserialize)]
struct ErrorDetail {
    code: String,
    message: String,
}

fn catman_url() -> String {
    if let Ok(val) = std::env::var("CATMAN_URL") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return trimmed.trim_end_matches('/').to_string();
        }
    }
    DEFAULT_URL.to_string()
}

fn daemon_port_from_url(url: &str) -> u16 {
    let without_scheme = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url);
    let host_port = without_scheme.split('/').next().unwrap_or("");
    if let Some((_, port_str)) = host_port.rsplit_once(':') {
        if let Ok(port) = port_str.parse::<u16>() {
            return port;
        }
    }
    DEFAULT_PORT
}

fn token_file() -> PathBuf {
    if let Ok(val) = std::env::var("CATMAN_TOKEN_FILE") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join(".config").join("catman").join("token")
}

fn read_token() -> Result<String, GuiError> {
    let path = token_file();
    let raw = fs::read_to_string(&path).map_err(|_| {
        GuiError::client_error(
            "TOKEN_MISSING",
            format!("未找到 token 文件（{}），请先启动 daemon", path.display()),
        )
    })?;
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        return Err(GuiError::client_error(
            "TOKEN_EMPTY",
            format!("token 文件为空（{}）", path.display()),
        ));
    }
    Ok(trimmed)
}

fn repo_root_hint() -> Option<PathBuf> {
    let raw = std::env::var("CATMAN_DEV_ROOT").ok()?;
    let root = PathBuf::from(raw.trim());
    if root.join("sidecar").join("catman_sidecar.py").is_file() {
        Some(root)
    } else {
        None
    }
}

fn find_catman_bin() -> Option<PathBuf> {
    if let Ok(val) = std::env::var("CATMAN_BIN") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    if let Some(home) = dirs::home_dir() {
        let candidate = home.join(".local").join("bin").join("catman");
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("catman");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        let candidate = cwd.join("target").join("release").join("catman");
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    if let Some(root) = repo_root_hint() {
        let candidate = root.join("target").join("release").join("catman");
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

fn validate_path_segment(id: &str) -> Result<(), GuiError> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(GuiError::client_error("INVALID_ID", "非法的配置 ID"));
    }
    Ok(())
}

async fn request_daemon(
    http: &Client,
    method: Method,
    path: &str,
    auth: bool,
    body: Option<Value>,
    timeout: Duration,
) -> Result<Value, GuiError> {
    let url = format!("{}{}", catman_url(), path);
    let mut req = http.request(method, &url).timeout(timeout);

    if auth {
        let token = read_token()?;
        req = req.bearer_auth(token);
    }

    if let Some(json_body) = body {
        req = req.json(&json_body);
    }

    let resp = req.send().await.map_err(|e| {
        if e.is_connect() || e.is_timeout() {
            GuiError::daemon_unreachable("连接失败")
        } else {
            GuiError::daemon_unreachable(e)
        }
    })?;

    let status = resp.status();
    if status == StatusCode::UNAUTHORIZED {
        return Err(GuiError::unauthorized());
    }
    if status == StatusCode::NO_CONTENT {
        return Ok(Value::Null);
    }

    let text = resp
        .text()
        .await
        .map_err(|e| GuiError::client_error("READ_ERROR", format!("读取响应失败: {e}")))?;

    if !status.is_success() {
        if let Ok(env) = serde_json::from_str::<ErrorEnvelope>(&text) {
            return Err(GuiError::api_error(
                status.as_u16(),
                env.error.code,
                env.error.message,
            ));
        }
        return Err(GuiError::api_error(
            status.as_u16(),
            "HTTP_ERROR",
            if text.trim().is_empty() {
                format!("HTTP {}", status.as_u16())
            } else {
                text
            },
        ));
    }

    if text.trim().is_empty() {
        return Ok(Value::Null);
    }

    serde_json::from_str::<Value>(&text)
        .map_err(|e| GuiError::client_error("INVALID_JSON", format!("响应 JSON 解析失败: {e}")))
}

#[tauri::command]
async fn check_health(state: tauri::State<'_, AppState>) -> Result<Value, GuiError> {
    request_daemon(
        &state.http,
        Method::GET,
        "/v1/health",
        false,
        None,
        Duration::from_secs(3),
    )
    .await
}

#[tauri::command]
async fn start_daemon(state: tauri::State<'_, AppState>) -> Result<Value, GuiError> {
    if let Ok(health) = request_daemon(
        &state.http,
        Method::GET,
        "/v1/health",
        false,
        None,
        Duration::from_secs(2),
    )
    .await
    {
        return Ok(health);
    }

    let bin = find_catman_bin().ok_or_else(|| {
        GuiError::client_error(
            "BIN_NOT_FOUND",
            "找不到 catman 二进制：请设置 CATMAN_BIN，或将其放入 ~/.local/bin 或 PATH；也可在终端执行 catman serve --port 41080",
        )
    })?;

    let port = daemon_port_from_url(&catman_url());
    let mut cmd = Command::new(&bin);
    cmd.args(["serve", "--port", &port.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    if let Some(root) = repo_root_hint() {
        if root.join("sidecar").join("catman_sidecar.py").is_file() {
            cmd.current_dir(root);
        }
    }

    let mut child = cmd.spawn().map_err(|e| {
        GuiError::client_error(
            "SPAWN_FAILED",
            format!("启动 daemon 失败（{}）: {e}", bin.display()),
        )
    })?;

    for _ in 0..35 {
        if let Ok(Some(exit_status)) = child.try_wait() {
            return Err(GuiError::client_error(
                "DAEMON_EXITED",
                format!("daemon 启动后立即退出（{exit_status}）"),
            ));
        }

        if let Ok(health) = request_daemon(
            &state.http,
            Method::GET,
            "/v1/health",
            false,
            None,
            Duration::from_secs(1),
        )
        .await
        {
            return Ok(health);
        }

        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    Err(GuiError::client_error(
        "DAEMON_TIMEOUT",
        format!(
            "等待 daemon 就绪超时，请检查端口 {port} 或手动运行: {} serve --port {port}",
            bin.display()
        ),
    ))
}

#[tauri::command]
async fn list_profiles(state: tauri::State<'_, AppState>) -> Result<Value, GuiError> {
    request_daemon(
        &state.http,
        Method::GET,
        "/v1/profiles",
        true,
        None,
        Duration::from_secs(10),
    )
    .await
}

#[tauri::command]
async fn get_profile(state: tauri::State<'_, AppState>, id: String) -> Result<Value, GuiError> {
    validate_path_segment(&id)?;
    request_daemon(
        &state.http,
        Method::GET,
        &format!("/v1/profiles/{id}"),
        true,
        None,
        Duration::from_secs(10),
    )
    .await
}

#[tauri::command]
async fn create_profile(
    state: tauri::State<'_, AppState>,
    payload: Value,
) -> Result<Value, GuiError> {
    request_daemon(
        &state.http,
        Method::POST,
        "/v1/profiles",
        true,
        Some(payload),
        Duration::from_secs(20),
    )
    .await
}

#[tauri::command]
async fn patch_profile(
    state: tauri::State<'_, AppState>,
    id: String,
    payload: Value,
) -> Result<Value, GuiError> {
    validate_path_segment(&id)?;
    request_daemon(
        &state.http,
        Method::PATCH,
        &format!("/v1/profiles/{id}"),
        true,
        Some(payload),
        Duration::from_secs(20),
    )
    .await
}

#[tauri::command]
async fn delete_profile(state: tauri::State<'_, AppState>, id: String) -> Result<Value, GuiError> {
    validate_path_segment(&id)?;
    request_daemon(
        &state.http,
        Method::DELETE,
        &format!("/v1/profiles/{id}"),
        true,
        None,
        Duration::from_secs(10),
    )
    .await
}

#[tauri::command]
async fn delete_storage_state(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<Value, GuiError> {
    validate_path_segment(&id)?;
    request_daemon(
        &state.http,
        Method::DELETE,
        &format!("/v1/profiles/{id}/storage-state"),
        true,
        None,
        Duration::from_secs(10),
    )
    .await
}

#[tauri::command]
async fn get_fingerprint(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<Value, GuiError> {
    validate_path_segment(&id)?;
    request_daemon(
        &state.http,
        Method::GET,
        &format!("/v1/profiles/{id}/fingerprint"),
        true,
        None,
        Duration::from_secs(10),
    )
    .await
}

#[tauri::command]
async fn get_profile_status(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<Value, GuiError> {
    validate_path_segment(&id)?;
    request_daemon(
        &state.http,
        Method::GET,
        &format!("/v1/profiles/{id}/status"),
        true,
        None,
        Duration::from_secs(10),
    )
    .await
}

#[tauri::command]
async fn launch_profile(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<Value, GuiError> {
    validate_path_segment(&id)?;
    request_daemon(
        &state.http,
        Method::POST,
        &format!("/v1/profiles/{id}/launch"),
        true,
        Some(json!({})),
        Duration::from_secs(95),
    )
    .await
}

#[tauri::command]
async fn stop_profile(state: tauri::State<'_, AppState>, id: String) -> Result<Value, GuiError> {
    validate_path_segment(&id)?;
    request_daemon(
        &state.http,
        Method::POST,
        &format!("/v1/profiles/{id}/stop"),
        true,
        None,
        Duration::from_secs(15),
    )
    .await
}

#[tauri::command]
async fn check_proxy(
    state: tauri::State<'_, AppState>,
    proxy_url: String,
) -> Result<Value, GuiError> {
    request_daemon(
        &state.http,
        Method::POST,
        "/v1/proxies/check",
        true,
        Some(json!({ "proxy_url": proxy_url })),
        Duration::from_secs(25),
    )
    .await
}

#[tauri::command]
fn copy_text(text: String) -> Result<(), GuiError> {
    #[cfg(target_os = "macos")]
    {
        let mut child = Command::new("pbcopy")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| GuiError::client_error("CLIPBOARD_ERROR", format!("pbcopy 失败: {e}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes()).map_err(|e| {
                GuiError::client_error("CLIPBOARD_ERROR", format!("写入剪贴板失败: {e}"))
            })?;
        }
        let status = child.wait().map_err(|e| {
            GuiError::client_error("CLIPBOARD_ERROR", format!("剪贴板进程异常: {e}"))
        })?;
        if !status.success() {
            return Err(GuiError::client_error(
                "CLIPBOARD_ERROR",
                "pbcopy 返回非零状态",
            ));
        }
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = text;
        Err(GuiError::client_error(
            "CLIPBOARD_ERROR",
            "当前系统不支持内置剪贴板回退",
        ))
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let http = Client::builder()
        .no_proxy()
        .build()
        .expect("failed to build reqwest client");

    tauri::Builder::default()
        .manage(AppState { http })
        .invoke_handler(tauri::generate_handler![
            check_health,
            start_daemon,
            list_profiles,
            get_profile,
            create_profile,
            patch_profile,
            delete_profile,
            delete_storage_state,
            get_fingerprint,
            get_profile_status,
            launch_profile,
            stop_profile,
            check_proxy,
            copy_text,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
