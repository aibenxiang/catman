use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use clap::Parser;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

use catman::cli::{Cli, Commands, ProfileCommands};
use catman::config::{self, SidecarTarget};
use catman::models::{
    ChromeFingerprintSummary, FingerprintSummary, HealthResp, LaunchReq, LaunchResp, Profile,
    ProfileListResp, ProfileResponse, ProxyCheckResp, RunMarker, StatusResp, StopResp,
};
use catman::server::{build_router, AppState};
use catman::sidecar::{
    build_chrome_launch_args, chrome_lang_for_country, draw_preset_with_timeout, ChromeLaunchSpec,
};
use catman::storage;

static CHROME_ENV_LOCK: StdMutex<()> = StdMutex::new(());

struct EnvGuard {
    key: &'static str,
    prev: Option<String>,
}

impl EnvGuard {
    fn set(key: &'static str, val: &str) -> Self {
        let prev = std::env::var(key).ok();
        std::env::set_var(key, val);
        Self { key, prev }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}

fn fake_sidecar_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fake_sidecar.sh")
}

fn make_state(tmp: &TempDir, sidecar_bin: PathBuf) -> (AppState, String) {
    let data_dir = tmp.path().join("data");
    let token_path = tmp.path().join("token");
    let token = config::ensure_token(&token_path).expect("ensure token");
    let state = AppState::new(data_dir, token.clone(), SidecarTarget::Binary(sidecar_bin));
    (state, token)
}

async fn body_bytes(resp: axum::response::Response) -> Vec<u8> {
    use axum::body::to_bytes;
    to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("read body")
        .to_vec()
}

async fn body_json<T: serde::de::DeserializeOwned>(resp: axum::response::Response) -> T {
    let bytes = body_bytes(resp).await;
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "failed to parse JSON ({e}): {}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

#[test]
fn storage_crud_atomic_and_corrupted_skip() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("catman");

    let now = Utc::now();
    let p1 = Profile {
        id: "11111111-1111-1111-1111-111111111111".into(),
        name: "alpha".into(),
        engine: "camoucat".into(),
        chrome_seed: None,
        os: "macos".into(),
        preset: json!({"navigator": {"userAgent": "UA1", "platform": "MacIntel"}, "screen": {"width": 1440, "height": 900}, "webgl": {"unmaskedRenderer": "Apple M1"}}),
        proxy_url: None,
        headless: false,
        spoof_timezone_lang: false,
        notes: "note1".into(),
        start_urls: vec!["https://example.com".into()],
        created_at: now,
        updated_at: now,
    };
    storage::save_profile(&data_dir, &p1).unwrap();

    // Verify 0600 permissions and no leftover .tmp files
    let p1_path = storage::profile_path(&data_dir, &p1.id).unwrap();
    let mode = fs::metadata(&p1_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let loaded = storage::load_profile(&data_dir, &p1.id).unwrap();
    assert_eq!(loaded, p1);

    // Write a corrupted json file into profiles/
    let bad_path = storage::profiles_dir(&data_dir).join("broken.json");
    fs::write(&bad_path, "{not valid json").unwrap();

    let (list, warnings) = storage::list_profiles(&data_dir).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, p1.id);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("broken.json"));

    // No temp files remain
    let entries: Vec<String> = fs::read_dir(storage::profiles_dir(&data_dir))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!entries.iter().any(|name| name.starts_with(".tmp.")));

    assert!(storage::delete_profile(&data_dir, &p1.id).unwrap());
    assert!(!storage::delete_profile(&data_dir, &p1.id).unwrap());
}

#[test]
fn token_generation_is_32_bytes_hex_0600() {
    let tmp = TempDir::new().unwrap();
    let token_path = tmp.path().join("nested").join("token");
    let tok1 = config::ensure_token(&token_path).unwrap();
    assert_eq!(tok1.len(), 64);
    assert!(tok1.chars().all(|c| c.is_ascii_hexdigit()));

    let mode = fs::metadata(&token_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let tok2 = config::ensure_token(&token_path).unwrap();
    assert_eq!(tok1, tok2);
}

#[tokio::test]
async fn rest_auth_and_profile_crud_lifecycle() {
    let tmp = TempDir::new().unwrap();
    let (state, token) = make_state(&tmp, fake_sidecar_path());
    let app = build_router(state.clone());

    // 1. /v1/health is public
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let health: HealthResp = body_json(resp).await;
    assert_eq!(health.profiles_running, 0);

    // 2. Missing or wrong token returns 401 with EMPTY body
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/profiles")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(body_bytes(resp).await.is_empty());

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/profiles")
                .header(header::AUTHORIZATION, "Bearer wrong-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(body_bytes(resp).await.is_empty());

    // 3. Create profile (defaults os to macos, draws preset)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/profiles")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "test-mac",
                        "proxy_url": "socks5://127.0.0.1:9999",
                        "notes": "hello"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created: Profile = body_json(resp).await;
    assert_eq!(created.os, "macos");
    assert_eq!(created.name, "test-mac");
    assert_eq!(created.proxy_url.as_deref(), Some("socks5://127.0.0.1:9999"));

    // 4. Fingerprint summary
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/profiles/{}/fingerprint", created.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let fp: FingerprintSummary = body_json(resp).await;
    assert_eq!(fp.os, "macos");
    assert_eq!(fp.platform, "MacIntel");
    assert_eq!(fp.screen.width, 2560);

    // 5. PATCH profile: change os -> linux (redraws preset) and clear_proxy
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/v1/profiles/{}", created.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "os": "linux",
                        "clear_proxy": true,
                        "headless": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let patched: Profile = body_json(resp).await;
    assert_eq!(patched.os, "linux");
    assert!(patched.proxy_url.is_none());
    assert!(patched.headless);
    assert_eq!(
        patched.preset.pointer("/navigator/platform").and_then(|v| v.as_str()),
        Some("Linux x86_64")
    );

    // 6. Redraw preset directly
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/v1/profiles/{}/preset/redraw", created.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 7. Bad JSON returns 400 JSON error
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/profiles")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from("{bad"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let err_val: Value = body_json(resp).await;
    assert_eq!(err_val["error"]["code"], "INVALID_JSON");

    // 8. List profiles
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/profiles")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let list: ProfileListResp = body_json(resp).await;
    assert_eq!(list.total, 1);

    // 9. Delete profile -> 204
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/v1/profiles/{}", created.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn launch_stop_attached_running_conflict_and_proxy_unreachable() {
    let tmp = TempDir::new().unwrap();
    let (state, token) = make_state(&tmp, fake_sidecar_path());
    let app = build_router(state.clone());

    // 1. Create profile with unreachable proxy socks5://127.0.0.1:1
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/profiles")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({
                        "name": "bad-proxy",
                        "os": "macos",
                        "proxy_url": "socks5://127.0.0.1:1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let bad_proxy_profile: Profile = body_json(resp).await;

    // Proxy check endpoint reports ok: false
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/proxies/check")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({ "proxy_url": "socks5://127.0.0.1:1" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let check_resp: ProxyCheckResp = body_json(resp).await;
    assert!(!check_resp.ok);

    // Launch with unreachable proxy fails closed with 409 PROXY_UNREACHABLE
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/v1/profiles/{}/launch", bad_proxy_profile.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let err_json: Value = body_json(resp).await;
    assert_eq!(err_json["error"]["code"], "PROXY_UNREACHABLE");

    // 2. Create normal profile without proxy, launch with fake sidecar
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/profiles")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(json!({ "name": "runner" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let runner: Profile = body_json(resp).await;

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/v1/profiles/{}/launch", runner.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let launched: LaunchResp = body_json(resp).await;
    assert_eq!(launched.ws.as_deref(), Some("ws://127.0.0.1:1/camoucat"));
    assert!(launched.cdp.is_none());
    assert!(launched.port > 0);
    assert!(launched.pid > 0);
    assert!(launched.attached.is_none());

    // .run/<id>.json exists
    let marker_path = storage::run_marker_path(&state.data_dir, &runner.id).unwrap();
    assert!(marker_path.exists());

    // Second launch attaches to existing
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/v1/profiles/{}/launch", runner.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let attached: LaunchResp = body_json(resp).await;
    assert_eq!(attached.pid, launched.pid);
    assert_eq!(attached.attached, Some(true));

    // Status shows running
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/profiles/{}/status", runner.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let st: StatusResp = body_json(resp).await;
    assert!(st.running);
    assert_eq!(st.pid, Some(launched.pid));

    // Health shows 1 running
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let health: HealthResp = body_json(resp).await;
    assert_eq!(health.profiles_running, 1);

    // Delete while running -> 409
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/v1/profiles/{}", runner.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    // Redraw while running -> 409
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/v1/profiles/{}/preset/redraw", runner.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    // Stop -> {stopped: true}
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/v1/profiles/{}/stop", runner.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let stop: StopResp = body_json(resp).await;
    assert!(stop.stopped);

    // Status after stop -> not running, no error, marker removed
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/profiles/{}/status", runner.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let st: StatusResp = body_json(resp).await;
    assert!(!st.running);
    assert!(st.last_error.is_none());
    assert!(!marker_path.exists());
}

#[tokio::test]
async fn launch_early_exit_returns_500_with_stderr_tail() {
    let tmp = TempDir::new().unwrap();
    let crashing_bin = tmp.path().join("crash_sidecar.sh");
    fs::write(
        &crashing_bin,
        r#"#!/bin/sh
case "${1:-}" in
  draw-preset)
    echo '{"navigator":{"userAgent":"UA","platform":"MacIntel"},"screen":{"width":1440,"height":900},"webgl":{"unmaskedRenderer":"Apple"}}'
    ;;
  serve)
    echo "simulated crash details on stderr" >&2
    exit 1
    ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&crashing_bin, fs::Permissions::from_mode(0o755)).unwrap();

    let (state, token) = make_state(&tmp, crashing_bin);
    let app = build_router(state);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/profiles")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(json!({ "name": "crashy" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let profile: Profile = body_json(resp).await;

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/v1/profiles/{}/launch", profile.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let err_json: Value = body_json(resp).await;
    assert_eq!(err_json["error"]["code"], "SIDECAR_FAILED");
    let msg = err_json["error"]["message"].as_str().unwrap();
    assert!(msg.contains("simulated crash details on stderr"));

    // Status records last_error
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/profiles/{}/status", profile.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let st: StatusResp = body_json(resp).await;
    assert!(!st.running);
    assert!(st
        .last_error
        .unwrap()
        .contains("simulated crash details on stderr"));
}

#[tokio::test]
async fn storage_state_lifecycle_and_cleanup() {
    let tmp = TempDir::new().unwrap();
    let (state, token) = make_state(&tmp, fake_sidecar_path());
    let app = build_router(state.clone());

    // 1. Missing profile -> 404 on GET/PUT/DELETE storage-state
    let missing_id = "00000000-0000-0000-0000-000000000000";
    for method in [Method::GET, Method::PUT, Method::DELETE] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(format!("/v1/profiles/{missing_id}/storage-state"))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::from(r#"{"cookies":[]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    // 2. Create profile
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/profiles")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(json!({ "name": "state-test" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let profile: Profile = body_json(resp).await;

    // Unauthorized without bearer
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/profiles/{}/storage-state", profile.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 3. Initial GET storage-state -> 404 NO_STORAGE_STATE
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/profiles/{}/storage-state", profile.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let err_val: Value = body_json(resp).await;
    assert_eq!(err_val["error"]["code"], "NO_STORAGE_STATE");

    // Profile list and detail report has_storage_state = false, storage_state_updated_at = null
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/profiles")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let list: ProfileListResp = body_json(resp).await;
    assert_eq!(list.profiles.len(), 1);
    assert!(!list.profiles[0].has_storage_state);
    assert!(list.profiles[0].storage_state_updated_at.is_none());

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/profiles/{}", profile.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let detail: ProfileResponse = body_json(resp).await;
    assert!(!detail.has_storage_state);
    assert!(detail.storage_state_updated_at.is_none());

    // 4. PUT valid storage-state -> 204
    let sample_state = json!({
        "cookies": [{"name": "exp", "value": "v1", "domain": "example.com", "path": "/"}],
        "origins": [{"origin": "https://example.com", "localStorage": [{"name": "k", "value": "v1"}]}]
    })
    .to_string();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/v1/profiles/{}/storage-state", profile.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(sample_state.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // State file exists with 0600 permissions
    let st_path = storage::state_path(&state.data_dir, &profile.id).unwrap();
    assert!(st_path.exists());
    let mode = fs::metadata(&st_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    // 5. GET storage-state -> 200 exact JSON
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/profiles/{}/storage-state", profile.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let got_bytes = body_bytes(resp).await;
    assert_eq!(String::from_utf8(got_bytes).unwrap(), sample_state);

    // Profile list and detail now report has_storage_state = true with timestamp
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/profiles")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let list: ProfileListResp = body_json(resp).await;
    assert!(list.profiles[0].has_storage_state);
    assert!(list.profiles[0].storage_state_updated_at.is_some());

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/profiles/{}", profile.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let detail: ProfileResponse = body_json(resp).await;
    assert!(detail.has_storage_state);
    assert!(detail.storage_state_updated_at.is_some());

    // 6. PUT invalid JSON or missing cookies array -> 400 INVALID_STORAGE_STATE
    for bad_body in ["{bad", "[]", "{}", r#"{"cookies":"not-array"}"#] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri(format!("/v1/profiles/{}/storage-state", profile.id))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::from(bad_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let err_val: Value = body_json(resp).await;
        assert_eq!(err_val["error"]["code"], "INVALID_STORAGE_STATE");
    }

    // 7. DELETE storage-state -> 204 (and idempotent second DELETE -> 204)
    for _ in 0..2 {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(format!("/v1/profiles/{}/storage-state", profile.id))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    }
    assert!(!st_path.exists());

    // 8. Re-PUT state, then DELETE profile -> 204 and state file disappears
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/v1/profiles/{}/storage-state", profile.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(sample_state))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert!(st_path.exists());

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/v1/profiles/{}", profile.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert!(!st_path.exists());
}

#[test]
fn reset_chrome_language_prefs_clears_only_intl_language_keys() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    let default_dir = dir.join("Default");
    std::fs::create_dir_all(&default_dir).unwrap();
    let prefs = default_dir.join("Preferences");
    std::fs::write(
        &prefs,
        r#"{"intl":{"accept_languages":"en-US,en","selected_languages":"en-US,en"},"profile":{"name":"keep"}}"#,
    )
    .unwrap();
    assert!(catman::sidecar::reset_chrome_profile_language_prefs(dir).unwrap());
    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&prefs).unwrap()).unwrap();
    assert!(after.get("intl").is_none());
    assert_eq!(after["profile"]["name"], "keep");
    assert!(!catman::sidecar::reset_chrome_profile_language_prefs(dir).unwrap());
    assert!(!catman::sidecar::reset_chrome_profile_language_prefs(&dir.join("missing")).unwrap());
}

#[test]
fn chrome_launch_args_and_bin_resolution() {
    let dir = PathBuf::from("/tmp/chrome-profiles/p1");
    let no_urls: Vec<String> = Vec::new();
    let example_urls = vec!["https://example.com/".to_string()];

    // macOS with US proxy & default about:blank
    let mac_args = build_chrome_launch_args(ChromeLaunchSpec {
        chrome_seed: 2023,
        os: "macos",
        platform_version: "27.3.0",
        hardware_concurrency: Some(14),
        timezone: Some("America/Los_Angeles"),
        country: Some("US"),
        spoof_timezone_lang: true,
        proxy_url: Some("socks5://203.0.113.10:1080"),
        user_data_dir: &dir,
        port: 9333,
        headless: false,
        urls: &no_urls,
    });
    assert_eq!(
        mac_args,
        vec![
            "--use-mock-keychain",
            "--password-store=basic",
            "--fingerprint=2023",
            "--fingerprint-platform=macos",
            "--fingerprint-platform-version=27.3.0",
            "--fingerprint-brand=Chrome",
            "--fingerprint-brand-version=148.0.7778.215",
            "--fingerprint-hardware-concurrency=14",
            "--disable-spoofing=gpu",
            "--timezone=America/Los_Angeles",
            "--lang=en-US",
            "--accept-lang=en-US,en",
            "--proxy-server=socks5://203.0.113.10:1080",
            "--user-data-dir=/tmp/chrome-profiles/p1",
            "--remote-debugging-port=9333",
            "--no-first-run",
            "--no-default-browser-check",
            "about:blank",
        ]
    );

    // Default (spoof_timezone_lang=false): keep host timezone/locale
    let default_args = build_chrome_launch_args(ChromeLaunchSpec {
        chrome_seed: 2023,
        os: "macos",
        platform_version: "27.3.0",
        hardware_concurrency: Some(14),
        timezone: Some("America/Los_Angeles"),
        country: Some("US"),
        spoof_timezone_lang: false,
        proxy_url: Some("socks5://203.0.113.10:1080"),
        user_data_dir: &dir,
        port: 9333,
        headless: false,
        urls: &no_urls,
    });
    assert!(!default_args.iter().any(|a| a.starts_with("--timezone=")));
    assert!(!default_args.iter().any(|a| a.starts_with("--lang=")));
    assert!(!default_args.iter().any(|a| a.starts_with("--accept-lang=")));
    assert!(default_args.contains(&"--fingerprint=2023".to_string()));
    assert!(default_args.contains(&"--proxy-server=socks5://203.0.113.10:1080".to_string()));

    // Windows with JP proxy & explicit URL
    let win_args = build_chrome_launch_args(ChromeLaunchSpec {
        chrome_seed: 42,
        os: "windows",
        platform_version: "10.0.0",
        hardware_concurrency: Some(14),
        timezone: Some("Asia/Tokyo"),
        country: Some("JP"),
        spoof_timezone_lang: true,
        proxy_url: Some("http://127.0.0.1:8080"),
        user_data_dir: &dir,
        port: 9444,
        headless: false,
        urls: &example_urls,
    });
    assert!(win_args.contains(&"--fingerprint-platform=windows".to_string()));
    assert!(win_args.contains(&"--fingerprint-platform-version=10.0.0".to_string()));
    assert!(win_args.contains(&"--fingerprint-brand-version=148.0.7778.215".to_string()));
    assert!(win_args.contains(&"--fingerprint-hardware-concurrency=14".to_string()));
    assert!(win_args.contains(&"--disable-spoofing=gpu".to_string()));
    assert!(win_args.contains(&"--timezone=Asia/Tokyo".to_string()));
    assert!(win_args.contains(&"--lang=ja-JP".to_string()));
    assert!(win_args.contains(&"--accept-lang=ja-JP,ja".to_string()));
    assert_eq!(win_args.last().map(String::as_str), Some("https://example.com/"));

    // Linux without proxy -> no --timezone, no --proxy-server, lang=en-US
    let linux_args = build_chrome_launch_args(ChromeLaunchSpec {
        chrome_seed: 99,
        os: "linux",
        platform_version: "6.8.0",
        hardware_concurrency: None,
        timezone: Some("Europe/Berlin"),
        country: Some("DE"),
        spoof_timezone_lang: true,
        proxy_url: None,
        user_data_dir: &dir,
        port: 9555,
        headless: false,
        urls: &no_urls,
    });
    assert!(linux_args.contains(&"--fingerprint-platform=linux".to_string()));
    assert!(linux_args.contains(&"--fingerprint-platform-version=6.8.0".to_string()));
    assert!(linux_args.contains(&"--fingerprint-brand-version=148.0.7778.215".to_string()));
    assert!(linux_args.contains(&"--disable-spoofing=gpu".to_string()));
    assert!(!linux_args.iter().any(|a| a.starts_with("--fingerprint-hardware-concurrency=")));
    assert!(linux_args.contains(&"--lang=en-US".to_string()));
    assert!(linux_args.contains(&"--accept-lang=en-US,en".to_string()));
    assert!(!linux_args.iter().any(|a| a.starts_with("--timezone=")));
    assert!(!linux_args.iter().any(|a| a.starts_with("--proxy-server=")));
    if cfg!(target_os = "macos") {
        let host_version = catman::sidecar::host_platform_version("macos");
        assert_eq!(host_version.split('.').count(), 3, "unexpected macOS version: {host_version}");
    }
    // Chrome 148 deviceMemory = {8,16,32}[seed % 3]; auto-drawn seeds must
    // match the host's memory bucket so new profiles stay consistent.
    assert_eq!(catman::sidecar::device_memory_bucket_for_bytes(8 * 1024u64.pow(3)), 0);
    assert_eq!(catman::sidecar::device_memory_bucket_for_bytes(16 * 1024u64.pow(3)), 1);
    assert_eq!(catman::sidecar::device_memory_bucket_for_bytes(48 * 1024u64.pow(3)), 2);
    for bucket in 0..=2u8 {
        for _ in 0..20 {
            let seed = catman::sidecar::draw_chrome_seed_for_device_bucket(bucket);
            assert!(seed > 0);
            assert_eq!(seed % 3, bucket as u32);
            assert_eq!(
                catman::sidecar::chrome_device_memory_for_seed(seed),
                catman::sidecar::CHROME_DEVICE_MEMORY_VALUES[bucket as usize]
            );
        }
    }
    if let Some(bytes) = catman::sidecar::host_physical_memory_bytes() {
        assert_eq!(
            catman::sidecar::host_device_memory_bucket(),
            Some(catman::sidecar::device_memory_bucket_for_bytes(bytes))
        );
    }

    // Country -> language table
    let cases = [
        ("US", "en-US"),
        ("GB", "en-GB"),
        ("CA", "en-CA"),
        ("AU", "en-AU"),
        ("JP", "ja-JP"),
        ("KR", "ko-KR"),
        ("SG", "en-US"),
        ("DE", "de-DE"),
        ("FR", "fr-FR"),
        ("CN", "zh-CN"),
        ("TW", "zh-TW"),
        ("HK", "zh-HK"),
        ("BR", "en-US"),
    ];
    for (country, expected_lang) in cases {
        assert_eq!(chrome_lang_for_country(Some(country)), expected_lang);
    }

    // Legacy profile JSON without engine/chrome_seed defaults to camoucat / null
    let legacy_json = json!({
        "id": "legacy-1",
        "name": "old",
        "os": "macos",
        "preset": {"navigator": {"userAgent": "UA", "platform": "MacIntel"}},
        "created_at": Utc::now(),
        "updated_at": Utc::now(),
    });
    let legacy: Profile = serde_json::from_value(legacy_json).unwrap();
    assert_eq!(legacy.engine, "camoucat");
    assert!(legacy.chrome_seed.is_none());
    assert!(!legacy.spoof_timezone_lang);

    // Chrome binary resolution order: env -> exe/../engines -> exe/../../engines -> $HOME/.local/share/catman/engines
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let exe_dir = tmp.path().join("root").join("target").join("release");
    fs::create_dir_all(&exe_dir).unwrap();

    let home_bin = home
        .join(".local")
        .join("share")
        .join("catman")
        .join(config::CHROME_REL_PATH);
    fs::create_dir_all(home_bin.parent().unwrap()).unwrap();
    fs::write(&home_bin, "home").unwrap();

    // 4th fallback: $HOME/.local/share/catman/engines/...
    assert_eq!(
        config::resolve_chrome_bin_from(None, Some(&exe_dir), Some(&home)).unwrap(),
        home_bin
    );

    // 3rd fallback: exe/../../engines/...
    let two_up_bin = tmp.path().join("root").join(config::CHROME_REL_PATH);
    fs::create_dir_all(two_up_bin.parent().unwrap()).unwrap();
    fs::write(&two_up_bin, "two_up").unwrap();
    assert_eq!(
        config::resolve_chrome_bin_from(None, Some(&exe_dir), Some(&home)).unwrap(),
        two_up_bin
    );

    // 2nd fallback: exe/../engines/...
    let one_up_bin = tmp
        .path()
        .join("root")
        .join("target")
        .join(config::CHROME_REL_PATH);
    fs::create_dir_all(one_up_bin.parent().unwrap()).unwrap();
    fs::write(&one_up_bin, "one_up").unwrap();
    assert_eq!(
        config::resolve_chrome_bin_from(None, Some(&exe_dir), Some(&home)).unwrap(),
        one_up_bin
    );

    // 1st priority: explicit env var
    let env_bin = tmp.path().join("custom-chrome");
    fs::write(&env_bin, "env").unwrap();
    assert_eq!(
        config::resolve_chrome_bin_from(Some(&env_bin), Some(&exe_dir), Some(&home)).unwrap(),
        env_bin
    );

    // Missing explicit env var fails immediately without falling back
    let missing = tmp.path().join("missing-chrome");
    let err_paths = config::resolve_chrome_bin_from(Some(&missing), Some(&exe_dir), Some(&home))
        .unwrap_err();
    assert_eq!(err_paths, vec![missing]);
}

#[tokio::test]
async fn chrome_profile_crud_redraw_and_patch_engine() {
    let tmp = TempDir::new().unwrap();
    let (state, token) = make_state(&tmp, fake_sidecar_path());
    let app = build_router(state);

    // 1. Create chrome profile without explicit seed -> draws non-zero seed
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/profiles")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({ "name": "chrome-auto", "engine": "chrome", "os": "macos" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created: Profile = body_json(resp).await;
    assert_eq!(created.engine, "chrome");
    let seed1 = created.chrome_seed.expect("chrome_seed must be present");
    assert!(seed1 > 0);
    assert_eq!(seed1 % 3, catman::sidecar::desired_host_device_memory_bucket() as u32);
    assert!(!created.spoof_timezone_lang, "YouTube-safe default must be off");

    // 2. Toggle per-profile timezone/language spoofing and verify persistence
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/v1/profiles/{}", created.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(json!({ "spoof_timezone_lang": true }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let patched: Profile = body_json(resp).await;
    assert!(patched.spoof_timezone_lang);

    // 3. Reject invalid seed=0 and invalid engine
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/profiles")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({ "name": "bad-seed", "engine": "chrome", "chrome_seed": 0 }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/profiles")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({ "name": "bad-eng", "engine": "safari" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // 3. GET /fingerprint for chrome profile
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/profiles/{}/fingerprint", created.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let fp: ChromeFingerprintSummary = body_json(resp).await;
    assert_eq!(fp.engine, "chrome");
    assert_eq!(fp.chrome_seed, seed1);
    assert_eq!(fp.note, "identity comes from fingerprint-chromium launch flags");

    // 4. Redraw changes chrome_seed
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/v1/profiles/{}/preset/redraw", created.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let redrawn: ChromeFingerprintSummary = body_json(resp).await;
    assert_ne!(redrawn.chrome_seed, seed1);
    assert!(redrawn.chrome_seed > 0);
    assert_eq!(redrawn.chrome_seed % 3, catman::sidecar::desired_host_device_memory_bucket() as u32);

    // 5. PATCH chrome -> camoucat draws preset & clears chrome_seed; PATCH camoucat -> chrome draws new seed
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/v1/profiles/{}", created.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(json!({ "engine": "camoucat" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let as_camoucat: Profile = body_json(resp).await;
    assert_eq!(as_camoucat.engine, "camoucat");
    assert!(as_camoucat.chrome_seed.is_none());
    assert!(as_camoucat.preset.is_object());

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/v1/profiles/{}", created.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(json!({ "engine": "chrome" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let back_to_chrome: Profile = body_json(resp).await;
    assert_eq!(back_to_chrome.engine, "chrome");
    assert!(back_to_chrome.chrome_seed.unwrap_or(0) > 0);
}

#[tokio::test]
async fn chrome_launch_cdp_stop_early_exit_timeout_and_missing_bin() {
    let _env_guard = CHROME_ENV_LOCK.lock().unwrap();

    let tmp = TempDir::new().unwrap();
    let (state, token) = make_state(&tmp, fake_sidecar_path());
    let app = build_router(state.clone());

    // Create a fake chrome script that serves /json/version on --remote-debugging-port
    let fake_chrome = tmp.path().join("fake_chrome.sh");
    fs::write(
        &fake_chrome,
        r#"#!/bin/sh
set -eu
port=""
for arg in "$@"; do
  case "$arg" in
    --remote-debugging-port=*)
      port="${arg#--remote-debugging-port=}"
      ;;
  esac
done
if [ "${FAKE_CHROME_MODE:-ok}" = "early_exit" ]; then
  echo "fake chrome fatal startup failure" >&2
  exit 1
fi
if [ "${FAKE_CHROME_MODE:-ok}" = "timeout" ]; then
  echo "fake chrome hanging before CDP ready" >&2
  sleep 10
  exit 0
fi
exec python3 - "$port" <<'PY'
import http.server, json, signal, sys

port = int(sys.argv[1])

class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/json/version":
            body = json.dumps({"Browser": "Chrome/148.0.7778.215", "webSocketDebuggerUrl": f"ws://127.0.0.1:{port}/devtools/browser/fake"}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()
    def log_message(self, *args):
        pass

signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
PY
"#,
    )
    .unwrap();
    fs::set_permissions(&fake_chrome, fs::Permissions::from_mode(0o755)).unwrap();

    // 1. Missing binary -> 500 ENGINE_NOT_FOUND with path
    let missing_bin = tmp.path().join("nonexistent-chromium");
    {
        let _bin_env = EnvGuard::set("CATMAN_CHROME_BIN", missing_bin.to_str().unwrap());
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/v1/profiles")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::from(
                        json!({ "name": "chrome-missing", "engine": "chrome" }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let prof: Profile = body_json(resp).await;

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/v1/profiles/{}/launch", prof.id))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let err_val: Value = body_json(resp).await;
        assert_eq!(err_val["error"]["code"], "ENGINE_NOT_FOUND");
        assert!(err_val["error"]["message"]
            .as_str()
            .unwrap()
            .contains("nonexistent-chromium"));
    }

    // 2. Early exit -> 500 ENGINE_FAILED with log tail
    {
        let _bin_env = EnvGuard::set("CATMAN_CHROME_BIN", fake_chrome.to_str().unwrap());
        let _mode_env = EnvGuard::set("FAKE_CHROME_MODE", "early_exit");

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/v1/profiles")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::from(
                        json!({ "name": "chrome-early", "engine": "chrome" }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let prof: Profile = body_json(resp).await;

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/v1/profiles/{}/launch", prof.id))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let err_val: Value = body_json(resp).await;
        assert_eq!(err_val["error"]["code"], "ENGINE_FAILED");
        assert!(err_val["error"]["message"]
            .as_str()
            .unwrap()
            .contains("fake chrome fatal startup failure"));
    }

    // 3. Timeout path (CATMAN_CHROME_READY_TIMEOUT_MS=300) -> 500 ENGINE_FAILED
    {
        let _bin_env = EnvGuard::set("CATMAN_CHROME_BIN", fake_chrome.to_str().unwrap());
        let _mode_env = EnvGuard::set("FAKE_CHROME_MODE", "timeout");
        let _timeout_env = EnvGuard::set("CATMAN_CHROME_READY_TIMEOUT_MS", "300");

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/v1/profiles")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::from(
                        json!({ "name": "chrome-timeout", "engine": "chrome" }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let prof: Profile = body_json(resp).await;

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/v1/profiles/{}/launch", prof.id))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let err_val: Value = body_json(resp).await;
        assert_eq!(err_val["error"]["code"], "ENGINE_FAILED");
        assert!(err_val["error"]["message"]
            .as_str()
            .unwrap()
            .contains("timed out"));
    }

    // 4. Successful launch, invalid url 400, proxy fail-closed 409, attached, list cdp, running 409, stop
    {
        let _bin_env = EnvGuard::set("CATMAN_CHROME_BIN", fake_chrome.to_str().unwrap());
        let _mode_env = EnvGuard::set("FAKE_CHROME_MODE", "ok");

        // Unreachable proxy -> 409 PROXY_UNREACHABLE
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/v1/profiles")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::from(
                        json!({
                            "name": "chrome-bad-proxy",
                            "engine": "chrome",
                            "proxy_url": "socks5://127.0.0.1:1"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let bad_prof: Profile = body_json(resp).await;

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/v1/profiles/{}/launch", bad_prof.id))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let err_val: Value = body_json(resp).await;
        assert_eq!(err_val["error"]["code"], "PROXY_UNREACHABLE");

        // Create normal chrome profile
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/v1/profiles")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::from(
                        json!({ "name": "chrome-ok", "engine": "chrome", "chrome_seed": 2023 })
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let prof: Profile = body_json(resp).await;

        // Invalid launch URL -> 400 INVALID_URL
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/v1/profiles/{}/launch", prof.id))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::from(json!({ "url": "ftp://bad.example.com" }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        // Launch -> {ws: null, cdp: "http://127.0.0.1:<port>", port, pid}
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/v1/profiles/{}/launch", prof.id))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::from(json!({ "url": "https://example.com" }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let launched: LaunchResp = body_json(resp).await;
        assert!(launched.ws.is_none());
        let expected_cdp = format!("http://127.0.0.1:{}", launched.port);
        assert_eq!(launched.cdp.as_deref(), Some(expected_cdp.as_str()));
        assert!(launched.pid > 0);
        assert!(launched.attached.is_none());

        // GET /v1/profiles shows engine=chrome and cdp
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/profiles")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let list: ProfileListResp = body_json(resp).await;
        let item = list.profiles.iter().find(|p| p.id == prof.id).unwrap();
        assert_eq!(item.engine, "chrome");
        assert!(item.ws.is_none());
        assert_eq!(item.cdp.as_deref(), Some(expected_cdp.as_str()));

        // Second launch attaches
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/v1/profiles/{}/launch", prof.id))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let attached: LaunchResp = body_json(resp).await;
        assert_eq!(attached.attached, Some(true));
        assert_eq!(attached.cdp, launched.cdp);

        // PATCH engine while running -> 409
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri(format!("/v1/profiles/{}", prof.id))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::from(json!({ "engine": "camoucat" }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);

        // Stop -> stopped: true
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/v1/profiles/{}/stop", prof.id))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let stop: StopResp = body_json(resp).await;
        assert!(stop.stopped);

        let st = state.runtime.status(&prof.id).await;
        assert!(!st.running);
        assert!(st.cdp.is_none());
    }
}

fn auth_request(method: Method, uri: impl Into<String>, token: &str, body: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri.into())
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    builder
        .body(body.map(|value| Body::from(value.to_string())).unwrap_or_else(Body::empty))
        .unwrap()
}

fn sample_profile(id: &str, engine: &str) -> Profile {
    let now = Utc::now();
    Profile {
        id: id.to_string(),
        name: "race-test".to_string(),
        engine: engine.to_string(),
        chrome_seed: (engine == "chrome").then_some(1234),
        os: "macos".to_string(),
        preset: json!({
            "navigator": {"userAgent": "UA", "platform": "MacIntel"},
            "screen": {"width": 1440, "height": 900},
            "webgl": {"unmaskedRenderer": "Apple"}
        }),
        proxy_url: None,
        headless: true,
        spoof_timezone_lang: false,
        notes: String::new(),
        start_urls: vec!["https://example.com/".to_string()],
        created_at: now,
        updated_at: now,
    }
}

fn write_slow_sidecar(dir: &TempDir) -> (PathBuf, PathBuf, PathBuf) {
    let script = dir.path().join("slow_sidecar.sh");
    let started = dir.path().join("started");
    let release = dir.path().join("release");
    let content = r#"#!/bin/sh
set -eu
cmd="${1:-}"
shift || true
case "$cmd" in
  draw-preset)
    echo '{"navigator":{"userAgent":"UA","platform":"MacIntel"},"screen":{"width":1440,"height":900},"webgl":{"unmaskedRenderer":"Apple"}}'
    ;;
  serve)
    echo $$ > "__STARTED__"
    while [ ! -f "__RELEASE__" ]; do sleep 0.02; done
    trap 'exit 0' TERM INT
    echo 'READY {"ws":"ws://127.0.0.1:1/camoucat"}'
    while true; do sleep 1; done
    ;;
  *)
    exit 2
    ;;
esac
"#
    .replace("__STARTED__", &started.display().to_string())
    .replace("__RELEASE__", &release.display().to_string());
    fs::write(&script, content).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    (script, started, release)
}

async fn wait_for_file(path: &Path) {
    for _ in 0..200 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {}", path.display());
}

#[tokio::test]
async fn state_revision_rejects_stale_writeback_after_clear() {
    let tmp = TempDir::new().unwrap();
    let (state, token) = make_state(&tmp, fake_sidecar_path());
    let app = build_router(state.clone());
    let profile = sample_profile("state-race", "camoucat");
    storage::save_profile(&state.data_dir, &profile).unwrap();

    let state_uri = format!("/v1/profiles/{}/storage-state", profile.id);
    let resp = app
        .clone()
        .oneshot(auth_request(Method::GET, &state_uri, &token, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let etag0 = resp
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let body = json!({"cookies": [{"name": "exp", "value": "v1"}]}).to_string();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(&state_uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::IF_MATCH, &etag0)
                .body(Body::from(body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    let resp = app
        .clone()
        .oneshot(auth_request(Method::GET, &state_uri, &token, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let etag1 = resp
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_ne!(etag0, etag1);

    let resp = app
        .clone()
        .oneshot(auth_request(Method::DELETE, &state_uri, &token, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Old session tries to write back after clear: must not resurrect the snapshot.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(&state_uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::IF_MATCH, &etag1)
                .body(Body::from(body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PRECONDITION_FAILED);
    let stale: Value = body_json(resp).await;
    assert_eq!(stale["error"]["code"], "STORAGE_STATE_STALE");
    assert!(!storage::state_path(&state.data_dir, &profile.id).unwrap().exists());

    // Re-open obtains the new ETag and can save normally.
    let resp = app
        .clone()
        .oneshot(auth_request(Method::GET, &state_uri, &token, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let etag2 = resp
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_ne!(etag1, etag2);
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(&state_uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::IF_MATCH, &etag2)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

#[test]
fn storage_delete_failure_keeps_profile_retryable() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let profile = sample_profile("delete-retry", "chrome");
    storage::save_profile(&data_dir, &profile).unwrap();
    storage::write_storage_state(&data_dir, &profile.id, br#"{"cookies":[]}"#).unwrap();
    let chrome_dir = storage::chrome_profile_dir(&data_dir, &profile.id).unwrap();
    fs::create_dir_all(&chrome_dir).unwrap();
    fs::write(chrome_dir.join("Cookies"), b"dummy").unwrap();
    let chrome_root = storage::chrome_profiles_dir(&data_dir);
    fs::set_permissions(&chrome_root, fs::Permissions::from_mode(0o500)).unwrap();

    let failed = storage::delete_profile(&data_dir, &profile.id);
    fs::set_permissions(&chrome_root, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(failed.is_err());
    assert!(storage::profile_path(&data_dir, &profile.id).unwrap().exists());
    assert!(chrome_dir.exists());
    assert!(storage::delete_profile(&data_dir, &profile.id).unwrap());
    assert!(!storage::profile_path(&data_dir, &profile.id).unwrap().exists());
    assert!(!storage::state_path(&data_dir, &profile.id).unwrap().exists());
    assert!(!chrome_dir.exists());
}

#[test]
fn marker_cleanup_requires_matching_generation() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let marker2 = RunMarker {
        id: "marker-id".into(),
        engine: "chrome".into(),
        pid: 222,
        port: 2,
        ws: None,
        cdp: Some("http://127.0.0.1:2".into()),
        started_at: Utc::now(),
        generation: 2,
    };
    storage::write_run_marker(&data_dir, &marker2).unwrap();
    storage::remove_run_marker_if_matches(&data_dir, "marker-id", 111, 1);
    let path = storage::run_marker_path(&data_dir, "marker-id").unwrap();
    let loaded: RunMarker = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(loaded.generation, 2);
    assert_eq!(loaded.pid, 222);
    storage::remove_run_marker_if_matches(&data_dir, "marker-id", 222, 2);
    assert!(!path.exists());
}

#[tokio::test]
async fn draw_preset_timeout_kills_and_reaps_child() {
    let tmp = TempDir::new().unwrap();
    let pid_file = tmp.path().join("draw.pid");
    let script = tmp.path().join("draw_hang.sh");
    let content = r#"#!/bin/sh
echo $$ > "__PID__"
exec sleep 30
"#
    .replace("__PID__", &pid_file.display().to_string());
    fs::write(&script, content).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let target = SidecarTarget::Binary(script);
    let err = draw_preset_with_timeout(&target, "macos", Duration::from_secs(1))
        .await
        .unwrap_err();
    assert_eq!(err.code, "SIDECAR_FAILED");
    assert!(err.message.contains("timed out"));
    let pid: i32 = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    let mut exited = false;
    for _ in 0..40 {
        let alive = unsafe { libc::kill(pid, 0) } == 0;
        if !alive {
            exited = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(exited, "draw-preset child {pid} survived timeout");
}

#[test]
fn cli_clear_start_urls_flag_parses_and_conflicts() {
    let cli = Cli::try_parse_from(["catman", "profile", "edit", "id1", "--clear-start-urls"])
        .expect("clear flag should parse");
    match cli.command {
        Commands::Profile {
            action: ProfileCommands::Edit(args),
        } => {
            assert!(args.clear_start_urls);
            assert!(args.start_urls.is_empty());
        }
        _ => panic!("unexpected CLI command"),
    }
    assert!(Cli::try_parse_from([
        "catman",
        "profile",
        "edit",
        "id1",
        "--clear-start-urls",
        "--start-url",
        "https://example.com",
    ])
    .is_err());
}

#[tokio::test]
async fn lifecycle_lock_blocks_delete_during_launch_and_proxy_patch_when_running() {
    let tmp = TempDir::new().unwrap();
    let (script, started, release) = write_slow_sidecar(&tmp);
    let (state, token) = make_state(&tmp, script);
    let app = build_router(state.clone());
    let profile = sample_profile("race-profile", "camoucat");
    storage::save_profile(&state.data_dir, &profile).unwrap();
    let launch_uri = format!("/v1/profiles/{}/launch", profile.id);
    let profile_uri = format!("/v1/profiles/{}", profile.id);

    let launch_task = tokio::spawn({
        let app = app.clone();
        let token = token.clone();
        let launch_uri = launch_uri.clone();
        async move {
            app.oneshot(auth_request(Method::POST, launch_uri, &token, Some("{}")))
                .await
                .unwrap()
        }
    });
    wait_for_file(&started).await;

    let delete_while_starting = tokio::time::timeout(
        Duration::from_millis(150),
        app.clone()
            .oneshot(auth_request(Method::DELETE, &profile_uri, &token, None)),
    )
    .await;
    assert!(delete_while_starting.is_err(), "delete must wait for lifecycle lock");
    assert!(storage::load_profile(&state.data_dir, &profile.id).is_ok());

    fs::write(&release, "go").unwrap();
    let launched = tokio::time::timeout(Duration::from_secs(5), launch_task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(launched.status(), StatusCode::OK);

    let patch_body = json!({"proxy_url": "socks5://127.0.0.1:9"}).to_string();
    let resp = app
        .clone()
        .oneshot(auth_request(
            Method::PATCH,
            &profile_uri,
            &token,
            Some(&patch_body),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let err: Value = body_json(resp).await;
    assert_eq!(err["error"]["code"], "PROFILE_RUNNING");

    let resp = app
        .clone()
        .oneshot(auth_request(Method::DELETE, &profile_uri, &token, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    let resp = app
        .clone()
        .oneshot(auth_request(
            Method::POST,
            format!("/v1/profiles/{}/stop", profile.id),
            &token,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let stop: StopResp = body_json(resp).await;
    assert!(stop.stopped);
    let log_path = storage::log_file_path(&state.data_dir, &profile.id).unwrap();
    let mode = fs::metadata(&log_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[tokio::test]
async fn proxy_check_timeout_kills_whole_process_group() {
    let tmp = TempDir::new().unwrap();
    let parent_file = tmp.path().join("proxy_parent.pid");
    let child_file = tmp.path().join("proxy_child.pid");
    let script = tmp.path().join("proxy_hang.sh");
    let content = r#"#!/bin/sh
echo $$ > "__PARENT__"
sleep 30 &
echo $! > "__CHILD__"
wait
"#
    .replace("__PARENT__", &parent_file.display().to_string())
    .replace("__CHILD__", &child_file.display().to_string());
    fs::write(&script, content).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let target = SidecarTarget::Binary(script);
    let resp = catman::sidecar::check_proxy(&target, "socks5://127.0.0.1:9", Duration::from_secs(1))
        .await
        .unwrap();
    assert!(!resp.ok);
    assert_eq!(resp.error.as_deref(), Some("proxy check timed out"));
    let parent_pid: i32 = fs::read_to_string(&parent_file).unwrap().trim().parse().unwrap();
    let child_pid: i32 = fs::read_to_string(&child_file).unwrap().trim().parse().unwrap();
    for pid in [parent_pid, child_pid] {
        let mut exited = false;
        for _ in 0..40 {
            if unsafe { libc::kill(pid, 0) } != 0 {
                exited = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(exited, "proxy-check process {pid} survived timeout");
    }
}

#[tokio::test]
async fn shutdown_waits_for_inflight_launch_then_stops_it() {
    let tmp = TempDir::new().unwrap();
    let (script, started, release) = write_slow_sidecar(&tmp);
    let (state, _token) = make_state(&tmp, script);
    let profile = sample_profile("shutdown-race", "camoucat");
    storage::save_profile(&state.data_dir, &profile).unwrap();

    let launch_task = tokio::spawn({
        let runtime = state.runtime.clone();
        let id = profile.id.clone();
        async move { runtime.launch(&id, LaunchReq::default()).await }
    });
    wait_for_file(&started).await;

    let shutdown_task = tokio::spawn({
        let runtime = state.runtime.clone();
        async move { runtime.shutdown_all().await }
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!shutdown_task.is_finished(), "shutdown must wait for in-flight launch");

    fs::write(&release, "go").unwrap();
    let launch_result = tokio::time::timeout(Duration::from_secs(5), launch_task)
        .await
        .unwrap()
        .unwrap();
    assert!(launch_result.is_ok(), "in-flight launch should finish before shutdown stops it");
    tokio::time::timeout(Duration::from_secs(10), shutdown_task)
        .await
        .expect("shutdown should complete")
        .unwrap();
    assert!(!state.runtime.is_running(&profile.id).await);
    assert!(!storage::run_marker_path(&state.data_dir, &profile.id)
        .unwrap()
        .exists());

    match state.runtime.acquire_profile(&profile.id).await {
        Ok(_) => panic!("operations must be rejected after shutdown"),
        Err(err) => {
            assert_eq!(err.code, "SHUTTING_DOWN");
            assert_eq!(err.status, StatusCode::SERVICE_UNAVAILABLE);
        }
    }
}
