use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const VALID_OS: [&str; 3] = ["macos", "windows", "linux"];
pub const VALID_ENGINES: [&str; 2] = ["camoucat", "chrome"];

pub fn default_engine() -> String {
    "camoucat".to_string()
}

pub fn is_valid_os(os: &str) -> bool {
    VALID_OS.contains(&os)
}

pub fn is_valid_engine(engine: &str) -> bool {
    VALID_ENGINES.contains(&engine)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default = "default_engine")]
    pub engine: String,
    #[serde(default)]
    pub chrome_seed: Option<u32>,
    pub os: String,
    #[serde(default)]
    pub preset: Value,
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub headless: bool,
    /// Spoof timezone/language from the proxy exit (off by default: keeps YouTube playback working on Chrome 148).
    #[serde(default)]
    pub spoof_timezone_lang: bool,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub start_urls: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProfileListItem {
    pub id: String,
    pub name: String,
    #[serde(default = "default_engine")]
    pub engine: String,
    #[serde(default)]
    pub chrome_seed: Option<u32>,
    pub os: String,
    pub proxy_url: Option<String>,
    pub headless: bool,
    #[serde(default)]
    pub spoof_timezone_lang: bool,
    pub running: bool,
    pub ws: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cdp: Option<String>,
    pub pid: Option<u32>,
    pub has_storage_state: bool,
    pub storage_state_updated_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProfileResponse {
    #[serde(flatten)]
    pub profile: Profile,
    pub has_storage_state: bool,
    pub storage_state_updated_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProfileListResp {
    pub profiles: Vec<ProfileListItem>,
    pub total: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CreateProfileReq {
    pub name: String,
    pub engine: Option<String>,
    pub chrome_seed: Option<u32>,
    pub os: Option<String>,
    pub proxy_url: Option<String>,
    pub headless: Option<bool>,
    pub spoof_timezone_lang: Option<bool>,
    pub notes: Option<String>,
    pub start_urls: Option<Vec<String>>,
}

#[derive(Clone, Debug, Deserialize, Default)]
pub struct PatchProfileReq {
    pub name: Option<String>,
    pub engine: Option<String>,
    pub chrome_seed: Option<u32>,
    pub os: Option<String>,
    pub proxy_url: Option<String>,
    pub clear_proxy: Option<bool>,
    pub headless: Option<bool>,
    pub spoof_timezone_lang: Option<bool>,
    pub notes: Option<String>,
    pub start_urls: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ScreenSummary {
    pub width: u64,
    pub height: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FingerprintSummary {
    pub os: String,
    pub user_agent: String,
    pub platform: String,
    pub screen: ScreenSummary,
    pub webgl_renderer: String,
}

impl FingerprintSummary {
    pub fn from_profile(profile: &Profile) -> Self {
        let user_agent = profile
            .preset
            .pointer("/navigator/userAgent")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let platform = profile
            .preset
            .pointer("/navigator/platform")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let width = profile
            .preset
            .pointer("/screen/width")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let height = profile
            .preset
            .pointer("/screen/height")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let webgl_renderer = profile
            .preset
            .pointer("/webgl/unmaskedRenderer")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        Self {
            os: profile.os.clone(),
            user_agent,
            platform,
            screen: ScreenSummary { width, height },
            webgl_renderer,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChromeFingerprintSummary {
    pub engine: String,
    pub chrome_seed: u32,
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum FingerprintResponse {
    Chrome(ChromeFingerprintSummary),
    Camoucat(FingerprintSummary),
}

impl ChromeFingerprintSummary {
    pub fn from_profile(profile: &Profile) -> Self {
        Self {
            engine: "chrome".to_string(),
            chrome_seed: profile.chrome_seed.unwrap_or(0),
            note: "identity comes from fingerprint-chromium launch flags".to_string(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Default)]
pub struct LaunchReq {
    pub url: Option<String>,
    pub headless: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LaunchResp {
    pub ws: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cdp: Option<String>,
    pub port: u16,
    pub pid: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attached: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StopResp {
    pub stopped: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StatusResp {
    pub running: bool,
    pub ws: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cdp: Option<String>,
    pub port: Option<u16>,
    pub pid: Option<u32>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HealthResp {
    pub version: String,
    pub profiles_running: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProxyCheckReq {
    pub proxy_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProxyCheckResp {
    pub ok: bool,
    pub exit_ip: Option<String>,
    pub country: Option<String>,
    pub region: Option<String>,
    pub city: Option<String>,
    pub timezone: Option<String>,
    pub org: Option<String>,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunMarker {
    pub id: String,
    #[serde(default = "default_engine")]
    pub engine: String,
    pub pid: u32,
    pub port: u16,
    pub ws: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cdp: Option<String>,
    pub started_at: DateTime<Utc>,
    /// Monotonic per-daemon process generation so an old supervisor cannot
    /// remove the marker belonging to a newer launch with the same profile id.
    #[serde(default)]
    pub generation: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ErrorDetail {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub error: ErrorDetail,
}

#[derive(Clone, Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn bad_request(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "NOT_FOUND", message)
    }

    pub fn conflict(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    pub fn internal(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, code, message)
    }

    pub fn service_unavailable(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "SHUTTING_DOWN",
            message,
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Json(ErrorEnvelope {
            error: ErrorDetail {
                code: self.code,
                message: self.message,
            },
        });
        (self.status, body).into_response()
    }
}
