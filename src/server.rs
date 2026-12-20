use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use rand::Rng;
use serde::de::DeserializeOwned;
use serde_json::Value;
use uuid::Uuid;

use crate::config::SidecarTarget;
use crate::models::{
    is_valid_engine, is_valid_os, ApiError, ChromeFingerprintSummary, CreateProfileReq,
    FingerprintResponse, FingerprintSummary, HealthResp, LaunchReq, PatchProfileReq, Profile,
    ProfileListItem, ProfileListResp, ProfileResponse, ProxyCheckReq, StopResp,
};
use crate::sidecar::RuntimeManager;
use crate::storage;

#[derive(Clone)]
pub struct AppState {
    pub data_dir: PathBuf,
    pub token: Arc<String>,
    pub runtime: RuntimeManager,
}

impl AppState {
    pub fn new(data_dir: PathBuf, token: String, sidecar: SidecarTarget) -> Self {
        Self {
            runtime: RuntimeManager::new(data_dir.clone(), sidecar),
            data_dir,
            token: Arc::new(token),
        }
    }
}

pub fn build_router(state: AppState) -> Router {
    let protected = Router::new()
        .route("/v1/profiles", get(list_profiles).post(create_profile))
        .route(
            "/v1/profiles/{id}",
            get(get_profile).patch(patch_profile).delete(delete_profile),
        )
        .route("/v1/profiles/{id}/fingerprint", get(get_fingerprint))
        .route("/v1/profiles/{id}/preset/redraw", post(redraw_preset))
        .route("/v1/profiles/{id}/launch", post(launch_profile))
        .route("/v1/profiles/{id}/stop", post(stop_profile))
        .route("/v1/profiles/{id}/status", get(profile_status))
        .route(
            "/v1/profiles/{id}/storage-state",
            get(get_storage_state)
                .put(put_storage_state)
                .delete(delete_storage_state),
        )
        .route("/v1/proxies/check", post(proxy_check))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_bearer));

    Router::new()
        .route("/v1/health", get(health))
        .merge(protected)
        .with_state(state)
}

pub async fn run_server(state: AppState, port: u16, token_path: &std::path::Path) -> std::io::Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let local_addr = listener.local_addr()?;

    println!("catman listening on http://{local_addr}");
    println!("token file: {}", token_path.display());

    let shutdown_runtime = state.runtime.clone();
    let app = build_router(state);

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            shutdown_runtime.shutdown_all().await;
        })
        .await
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

async fn require_bearer(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let expected = format!("Bearer {}", state.token);
    let authorized = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|val| constant_time_eq(val.as_bytes(), expected.as_bytes()))
        .unwrap_or(false);

    if !authorized {
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .body(Body::empty())
            .unwrap_or_else(|_| StatusCode::UNAUTHORIZED.into_response());
    }

    next.run(req).await
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn parse_json_body<T: DeserializeOwned>(body: &Bytes) -> Result<T, ApiError> {
    serde_json::from_slice::<T>(body)
        .map_err(|e| ApiError::bad_request("INVALID_JSON", format!("invalid JSON body: {e}")))
}

fn load_profile_or_error(data_dir: &std::path::Path, id: &str) -> Result<Profile, ApiError> {
    if !storage::validate_profile_id(id) {
        return Err(ApiError::bad_request("INVALID_ID", "invalid profile id"));
    }
    match storage::load_profile(data_dir, id) {
        Ok(p) => Ok(p),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(ApiError::not_found(format!("profile {id} not found")))
        }
        Err(e) => Err(ApiError::internal(
            "STORAGE_ERROR",
            format!("failed to load profile {id}: {e}"),
        )),
    }
}

async fn health(State(state): State<AppState>) -> Json<HealthResp> {
    let profiles_running = state.runtime.running_count().await;
    Json(HealthResp {
        version: env!("CARGO_PKG_VERSION").to_string(),
        profiles_running,
    })
}

async fn list_profiles(State(state): State<AppState>) -> Result<Json<ProfileListResp>, ApiError> {
    let (profiles, warnings) = storage::list_profiles(&state.data_dir).map_err(|e| {
        ApiError::internal("STORAGE_ERROR", format!("failed to list profiles: {e}"))
    })?;

    let mut items = Vec::with_capacity(profiles.len());
    for p in profiles {
        let proc_info = state.runtime.get_running(&p.id).await;
        let (has_storage_state, storage_state_updated_at) =
            storage::storage_state_metadata(&state.data_dir, &p.id);
        items.push(ProfileListItem {
            id: p.id,
            name: p.name,
            engine: p.engine,
            chrome_seed: p.chrome_seed,
            os: p.os,
            proxy_url: p.proxy_url,
            headless: p.headless,
            running: proc_info.is_some(),
            ws: proc_info.as_ref().and_then(|r| r.ws.clone()),
            cdp: proc_info.as_ref().and_then(|r| r.cdp.clone()),
            pid: proc_info.as_ref().map(|r| r.pid),
            has_storage_state,
            storage_state_updated_at,
        });
    }

    let total = items.len();
    Ok(Json(ProfileListResp {
        profiles: items,
        total,
        warnings,
    }))
}

fn draw_chrome_seed() -> u32 {
    rand::thread_rng().gen_range(1..=u32::MAX)
}

async fn create_profile(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<(StatusCode, Json<Profile>), ApiError> {
    let req: CreateProfileReq = parse_json_body(&body)?;
    let name = req.name.trim().to_string();
    if name.is_empty() {
        return Err(ApiError::bad_request("INVALID_NAME", "name must not be empty"));
    }

    let engine = req.engine.unwrap_or_else(|| "camoucat".to_string());
    if !is_valid_engine(&engine) {
        return Err(ApiError::bad_request(
            "INVALID_ENGINE",
            format!("unsupported engine {engine:?}; expected camoucat or chrome"),
        ));
    }

    let os = req.os.unwrap_or_else(|| "macos".to_string());
    if !is_valid_os(&os) {
        return Err(ApiError::bad_request(
            "INVALID_OS",
            format!("unsupported os {os:?}; expected macos, windows, or linux"),
        ));
    }

    let proxy_url = req
        .proxy_url
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (chrome_seed, preset) = if engine == "chrome" {
        let seed = match req.chrome_seed {
            Some(0) => {
                return Err(ApiError::bad_request(
                    "INVALID_CHROME_SEED",
                    "chrome_seed must be a non-zero 32-bit unsigned integer",
                ));
            }
            Some(s) => s,
            None => draw_chrome_seed(),
        };
        (Some(seed), Value::Null)
    } else {
        (None, state.runtime.draw_preset(&os).await?)
    };

    let now = Utc::now();
    let profile = Profile {
        id: Uuid::new_v4().to_string(),
        name,
        engine,
        chrome_seed,
        os,
        preset,
        proxy_url,
        headless: req.headless.unwrap_or(false),
        notes: req.notes.unwrap_or_default(),
        start_urls: req.start_urls.unwrap_or_default(),
        created_at: now,
        updated_at: now,
    };

    storage::save_profile(&state.data_dir, &profile).map_err(|e| {
        ApiError::internal("STORAGE_ERROR", format!("failed to save profile: {e}"))
    })?;

    Ok((StatusCode::CREATED, Json(profile)))
}

async fn get_profile(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ProfileResponse>, ApiError> {
    let profile = load_profile_or_error(&state.data_dir, &id)?;
    let (has_storage_state, storage_state_updated_at) =
        storage::storage_state_metadata(&state.data_dir, &profile.id);
    Ok(Json(ProfileResponse {
        profile,
        has_storage_state,
        storage_state_updated_at,
    }))
}

async fn patch_profile(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<Profile>, ApiError> {
    let req: PatchProfileReq = parse_json_body(&body)?;
    let mut profile = load_profile_or_error(&state.data_dir, &id)?;

    if let Some(ref name) = req.name {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(ApiError::bad_request("INVALID_NAME", "name must not be empty"));
        }
        profile.name = trimmed.to_string();
    }

    if let Some(ref new_engine) = req.engine {
        if !is_valid_engine(new_engine) {
            return Err(ApiError::bad_request(
                "INVALID_ENGINE",
                format!("unsupported engine {new_engine:?}; expected camoucat or chrome"),
            ));
        }
    }

    if let Some(ref new_os) = req.os {
        if !is_valid_os(new_os) {
            return Err(ApiError::bad_request(
                "INVALID_OS",
                format!("unsupported os {new_os:?}; expected macos, windows, or linux"),
            ));
        }
    }

    if let Some(0) = req.chrome_seed {
        return Err(ApiError::bad_request(
            "INVALID_CHROME_SEED",
            "chrome_seed must be a non-zero 32-bit unsigned integer",
        ));
    }

    let engine_changed = req
        .engine
        .as_ref()
        .map(|e| e != &profile.engine)
        .unwrap_or(false);
    let os_changed = req
        .os
        .as_ref()
        .map(|o| o != &profile.os)
        .unwrap_or(false);
    let seed_changed = req
        .chrome_seed
        .map(|s| Some(s) != profile.chrome_seed)
        .unwrap_or(false);

    if (engine_changed || os_changed || seed_changed) && state.runtime.is_running(&id).await {
        return Err(ApiError::conflict(
            "PROFILE_RUNNING",
            "cannot change engine, os, or chrome_seed while profile is running",
        ));
    }

    if let Some(new_os) = req.os {
        profile.os = new_os;
    }

    if let Some(new_engine) = req.engine {
        profile.engine = new_engine;
    }

    if profile.engine == "chrome" {
        if let Some(seed) = req.chrome_seed {
            profile.chrome_seed = Some(seed);
        } else if profile.chrome_seed.is_none() {
            profile.chrome_seed = Some(draw_chrome_seed());
        }
    } else {
        profile.chrome_seed = None;
        if os_changed || profile.preset.is_null() || !profile.preset.is_object() {
            profile.preset = state.runtime.draw_preset(&profile.os).await?;
        }
    }

    if req.clear_proxy == Some(true) {
        profile.proxy_url = None;
    } else if let Some(proxy_url) = req.proxy_url {
        let trimmed = proxy_url.trim().to_string();
        profile.proxy_url = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
    }

    if let Some(headless) = req.headless {
        profile.headless = headless;
    }
    if let Some(notes) = req.notes {
        profile.notes = notes;
    }
    if let Some(start_urls) = req.start_urls {
        profile.start_urls = start_urls;
    }

    profile.updated_at = Utc::now();
    storage::save_profile(&state.data_dir, &profile).map_err(|e| {
        ApiError::internal("STORAGE_ERROR", format!("failed to save profile: {e}"))
    })?;

    Ok(Json(profile))
}

async fn delete_profile(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !storage::validate_profile_id(&id) {
        return Err(ApiError::bad_request("INVALID_ID", "invalid profile id"));
    }
    if state.runtime.is_running(&id).await {
        return Err(ApiError::conflict(
            "PROFILE_RUNNING",
            "cannot delete a running profile",
        ));
    }

    let deleted = storage::delete_profile(&state.data_dir, &id).map_err(|e| {
        ApiError::internal("STORAGE_ERROR", format!("failed to delete profile: {e}"))
    })?;

    if !deleted {
        return Err(ApiError::not_found(format!("profile {id} not found")));
    }
    Ok(StatusCode::NO_CONTENT)
}

fn fingerprint_response(profile: &Profile) -> FingerprintResponse {
    if profile.engine == "chrome" {
        FingerprintResponse::Chrome(ChromeFingerprintSummary::from_profile(profile))
    } else {
        FingerprintResponse::Camoucat(FingerprintSummary::from_profile(profile))
    }
}

async fn get_fingerprint(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<FingerprintResponse>, ApiError> {
    let profile = load_profile_or_error(&state.data_dir, &id)?;
    Ok(Json(fingerprint_response(&profile)))
}

async fn redraw_preset(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<FingerprintResponse>, ApiError> {
    let mut profile = load_profile_or_error(&state.data_dir, &id)?;
    if state.runtime.is_running(&id).await {
        return Err(ApiError::conflict(
            "PROFILE_RUNNING",
            "cannot redraw fingerprint while profile is running",
        ));
    }

    if profile.engine == "chrome" {
        profile.chrome_seed = Some(draw_chrome_seed());
    } else {
        profile.preset = state.runtime.draw_preset(&profile.os).await?;
    }
    profile.updated_at = Utc::now();
    storage::save_profile(&state.data_dir, &profile).map_err(|e| {
        ApiError::internal("STORAGE_ERROR", format!("failed to save profile: {e}"))
    })?;

    Ok(Json(fingerprint_response(&profile)))
}

async fn launch_profile(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<crate::models::LaunchResp>, ApiError> {
    let profile = load_profile_or_error(&state.data_dir, &id)?;
    let req: LaunchReq = if body.iter().all(|b| b.is_ascii_whitespace()) {
        LaunchReq::default()
    } else {
        parse_json_body(&body)?
    };

    let resp = state.runtime.launch(&profile, req).await?;
    Ok(Json(resp))
}

async fn stop_profile(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<StopResp>, ApiError> {
    let _profile = load_profile_or_error(&state.data_dir, &id)?;
    let stopped = state.runtime.stop(&id).await?;
    Ok(Json(StopResp { stopped }))
}

async fn profile_status(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<crate::models::StatusResp>, ApiError> {
    let _profile = load_profile_or_error(&state.data_dir, &id)?;
    Ok(Json(state.runtime.status(&id).await))
}

async fn get_storage_state(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let _profile = load_profile_or_error(&state.data_dir, &id)?;
    let bytes = storage::read_storage_state(&state.data_dir, &id)
        .map_err(|e| ApiError::internal("STORAGE_ERROR", format!("failed to read storage state: {e}")))?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "NO_STORAGE_STATE",
                format!("no storage state for profile {id}"),
            )
        })?;

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()))
}

async fn put_storage_state(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let _profile = load_profile_or_error(&state.data_dir, &id)?;
    let parsed: serde_json::Value = serde_json::from_slice(&body).map_err(|e| {
        ApiError::bad_request("INVALID_STORAGE_STATE", format!("invalid JSON body: {e}"))
    })?;
    let valid_cookies = parsed
        .as_object()
        .and_then(|obj| obj.get("cookies"))
        .map(|cookies| cookies.is_array())
        .unwrap_or(false);
    if !valid_cookies {
        return Err(ApiError::bad_request(
            "INVALID_STORAGE_STATE",
            "storage state must be a JSON object with a 'cookies' array",
        ));
    }

    storage::write_storage_state(&state.data_dir, &id, &body).map_err(|e| {
        ApiError::internal("STORAGE_ERROR", format!("failed to save storage state: {e}"))
    })?;

    Ok(StatusCode::NO_CONTENT)
}

async fn delete_storage_state(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let _profile = load_profile_or_error(&state.data_dir, &id)?;
    storage::delete_storage_state(&state.data_dir, &id).map_err(|e| {
        ApiError::internal("STORAGE_ERROR", format!("failed to delete storage state: {e}"))
    })?;
    Ok(StatusCode::NO_CONTENT)
}

async fn proxy_check(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<crate::models::ProxyCheckResp>, ApiError> {
    let req: ProxyCheckReq = parse_json_body(&body)?;
    let url = req.proxy_url.trim();
    if url.is_empty() {
        return Err(ApiError::bad_request(
            "INVALID_PROXY_URL",
            "proxy_url must not be empty",
        ));
    }
    let resp = state
        .runtime
        .check_proxy(url, std::time::Duration::from_secs(20))
        .await?;
    Ok(Json(resp))
}
