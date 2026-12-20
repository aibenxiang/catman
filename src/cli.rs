use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};

use crate::config;
use crate::models::{
    FingerprintSummary, HealthResp, LaunchResp, Profile, ProfileListResp, ProfileResponse,
    ProxyCheckResp, StopResp,
};

#[derive(Parser)]
#[command(name = "catman", version, about = "Camoucat profile manager & daemon")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Run the catman daemon in the foreground
    Serve {
        #[arg(long, default_value_t = config::DEFAULT_PORT)]
        port: u16,
    },
    /// Show daemon status and running profile count
    Status,
    /// Manage browser profiles
    Profile {
        #[command(subcommand)]
        action: ProfileCommands,
    },
    /// Launch a profile browser server
    Launch {
        id: String,
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        headless: bool,
    },
    /// Stop a running profile browser server
    Stop { id: String },
    /// Proxy utilities
    Proxy {
        #[command(subcommand)]
        action: ProxyCommands,
    },
}

#[derive(Subcommand)]
pub enum ProfileCommands {
    /// List all profiles
    List {
        #[arg(long)]
        json: bool,
    },
    /// Create a new profile and draw its fingerprint preset
    New(NewProfileArgs),
    /// Show profile details
    Show {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Edit an existing profile
    Edit(EditProfileArgs),
    /// Remove a profile
    Rm {
        id: String,
        #[arg(long)]
        force: bool,
    },
    /// Redraw a profile's fingerprint preset
    Redraw { id: String },
    /// Manage saved browser storage state (cookies & localStorage)
    State {
        #[command(subcommand)]
        action: ProfileStateCommands,
    },
}

#[derive(Subcommand)]
pub enum ProfileStateCommands {
    /// Print saved storage state JSON
    Show { id: String },
    /// Clear saved storage state
    Clear { id: String },
}

#[derive(Args)]
pub struct NewProfileArgs {
    #[arg(long)]
    pub name: String,
    #[arg(long, default_value = "camoucat")]
    pub engine: String,
    #[arg(long)]
    pub chrome_seed: Option<u32>,
    #[arg(long, default_value = "macos")]
    pub os: String,
    #[arg(long)]
    pub proxy: Option<String>,
    #[arg(long)]
    pub headless: bool,
    /// Spoof proxy timezone/language (default off; false keeps YouTube playback working on Chrome 148)
    #[arg(long)]
    pub spoof_timezone_lang: bool,
    #[arg(long)]
    pub notes: Option<String>,
}

#[derive(Args)]
pub struct EditProfileArgs {
    pub id: String,
    #[arg(long)]
    pub name: Option<String>,
    #[arg(long)]
    pub engine: Option<String>,
    #[arg(long)]
    pub chrome_seed: Option<u32>,
    #[arg(long)]
    pub os: Option<String>,
    #[arg(long)]
    pub proxy: Option<String>,
    #[arg(long)]
    pub clear_proxy: bool,
    #[arg(long)]
    pub headless: Option<bool>,
    #[arg(long)]
    pub spoof_timezone_lang: Option<bool>,
    #[arg(long)]
    pub notes: Option<String>,
    #[arg(long = "start-url")]
    pub start_urls: Vec<String>,
    #[arg(long, conflicts_with = "start_urls")]
    pub clear_start_urls: bool,
}

#[derive(Subcommand)]
pub enum ProxyCommands {
    /// Check proxy connectivity and exit IP metadata
    Check { url: String },
}

struct Client {
    base_url: String,
    token: String,
    http: reqwest::Client,
}

impl Client {
    fn from_env(require_token: bool) -> Result<Self, String> {
        let base_url = config::catman_url();
        let token = if require_token {
            let path = config::token_file();
            config::read_token(&path).map_err(|e| {
                format!(
                    "failed to read token from {}: {e} (is `catman serve` running?)",
                    path.display()
                )
            })?
        } else {
            String::new()
        };
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|e| format!("failed to build HTTP client: {e}"))?;
        Ok(Self {
            base_url,
            token,
            http,
        })
    }

    async fn send_json<T: serde::de::DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        auth: bool,
    ) -> Result<T, String> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.http.request(method, &url);
        if auth {
            req = req.bearer_auth(&self.token);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("request to {url} failed: {e}"))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| format!("failed reading response from {url}: {e}"))?;
        if !status.is_success() {
            return Err(format_http_error(status, &text));
        }
        serde_json::from_str::<T>(&text)
            .map_err(|e| format!("failed parsing JSON from {url}: {e}; body={text}"))
    }

    async fn send_text(
        &self,
        method: reqwest::Method,
        path: &str,
        auth: bool,
    ) -> Result<String, String> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.http.request(method, &url);
        if auth {
            req = req.bearer_auth(&self.token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("request to {url} failed: {e}"))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| format!("failed reading response from {url}: {e}"))?;
        if !status.is_success() {
            return Err(format_http_error(status, &text));
        }
        Ok(text)
    }

    async fn send_empty(
        &self,
        method: reqwest::Method,
        path: &str,
        auth: bool,
    ) -> Result<(), String> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.http.request(method, &url);
        if auth {
            req = req.bearer_auth(&self.token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("request to {url} failed: {e}"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format_http_error(status, &text));
        }
        Ok(())
    }
}

fn format_http_error(status: reqwest::StatusCode, body: &str) -> String {
    if body.trim().is_empty() {
        return format!("HTTP {status}");
    }
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        if let Some(err) = v.get("error") {
            let code = err.get("code").and_then(|c| c.as_str()).unwrap_or("ERROR");
            let msg = err
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or(body);
            return format!("HTTP {status} [{code}]: {msg}");
        }
    }
    format!("HTTP {status}: {body}")
}

pub async fn run_cli(cli: Cli) -> ExitCode {
    match dispatch(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn dispatch(cli: Cli) -> Result<(), String> {
    match cli.command {
        Commands::Serve { .. } => unreachable!("serve handled directly in main"),
        Commands::Status => {
            let client = Client::from_env(false)?;
            let health: HealthResp = client
                .send_json(reqwest::Method::GET, "/v1/health", None, false)
                .await?;
            println!(
                "catman v{} | running profiles: {}",
                health.version, health.profiles_running
            );
            Ok(())
        }
        Commands::Profile { action } => dispatch_profile(action).await,
        Commands::Launch { id, url, headless } => {
            let client = Client::from_env(true)?;
            let mut payload = serde_json::Map::new();
            if let Some(u) = url {
                payload.insert("url".into(), Value::String(u));
            }
            if headless {
                payload.insert("headless".into(), Value::Bool(true));
            }
            let resp: LaunchResp = client
                .send_json(
                    reqwest::Method::POST,
                    &format!("/v1/profiles/{id}/launch"),
                    Some(Value::Object(payload)),
                    true,
                )
                .await?;
            println!(
                "{}",
                serde_json::to_string(&resp).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        Commands::Stop { id } => {
            let client = Client::from_env(true)?;
            let resp: StopResp = client
                .send_json(
                    reqwest::Method::POST,
                    &format!("/v1/profiles/{id}/stop"),
                    None,
                    true,
                )
                .await?;
            println!(
                "{}",
                serde_json::to_string(&resp).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        Commands::Proxy { action } => match action {
            ProxyCommands::Check { url } => {
                let client = Client::from_env(true)?;
                let resp: ProxyCheckResp = client
                    .send_json(
                        reqwest::Method::POST,
                        "/v1/proxies/check",
                        Some(json!({ "proxy_url": url })),
                        true,
                    )
                    .await?;
                println!(
                    "{}",
                    serde_json::to_string(&resp).map_err(|e| e.to_string())?
                );
                if !resp.ok {
                    let reason = resp
                        .error
                        .as_deref()
                        .unwrap_or("proxy check returned ok=false");
                    return Err(format!("proxy check failed: {reason}"));
                }
                Ok(())
            }
        },
    }
}

async fn dispatch_profile(action: ProfileCommands) -> Result<(), String> {
    let client = Client::from_env(true)?;
    match action {
        ProfileCommands::List { json } => {
            let resp: ProfileListResp = client
                .send_json(reqwest::Method::GET, "/v1/profiles", None, true)
                .await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&resp).map_err(|e| e.to_string())?
                );
                return Ok(());
            }
            if resp.profiles.is_empty() {
                println!("No profiles.");
            } else {
                for p in &resp.profiles {
                    let state = if p.running {
                        let endpoint = if let Some(ref cdp) = p.cdp {
                            format!("cdp={cdp}")
                        } else {
                            format!("ws={}", p.ws.as_deref().unwrap_or(""))
                        };
                        format!(
                            "running(pid={}, {})",
                            p.pid.unwrap_or(0),
                            endpoint
                        )
                    } else {
                        "stopped".to_string()
                    };
                    let proxy = p.proxy_url.as_deref().unwrap_or("-");
                    println!(
                        "{}  {}  engine={}  os={}  headless={}  proxy={}  {}",
                        p.id, p.name, p.engine, p.os, p.headless, proxy, state
                    );
                }
            }
            for w in &resp.warnings {
                eprintln!("warning: {w}");
            }
            Ok(())
        }
        ProfileCommands::New(args) => {
            let mut body = serde_json::Map::new();
            body.insert("name".into(), Value::String(args.name));
            body.insert("engine".into(), Value::String(args.engine));
            if let Some(seed) = args.chrome_seed {
                body.insert("chrome_seed".into(), Value::Number(seed.into()));
            }
            body.insert("os".into(), Value::String(args.os));
            if let Some(proxy) = args.proxy {
                body.insert("proxy_url".into(), Value::String(proxy));
            }
            if args.headless {
                body.insert("headless".into(), Value::Bool(true));
            }
            body.insert(
                "spoof_timezone_lang".into(),
                Value::Bool(args.spoof_timezone_lang),
            );
            if let Some(notes) = args.notes {
                body.insert("notes".into(), Value::String(notes));
            }
            let profile: Profile = client
                .send_json(
                    reqwest::Method::POST,
                    "/v1/profiles",
                    Some(Value::Object(body)),
                    true,
                )
                .await?;
            println!("{} ({})", profile.id, profile.name);
            Ok(())
        }
        ProfileCommands::Show { id, json } => {
            let detail: ProfileResponse = client
                .send_json(
                    reqwest::Method::GET,
                    &format!("/v1/profiles/{id}"),
                    None,
                    true,
                )
                .await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&detail).map_err(|e| e.to_string())?
                );
            } else {
                let profile = &detail.profile;
                println!("id: {}", profile.id);
                println!("name: {}", profile.name);
                println!("engine: {}", profile.engine);
                if let Some(seed) = profile.chrome_seed {
                    println!("chrome_seed: {seed}");
                }
                println!("os: {}", profile.os);
                println!(
                    "proxy: {}",
                    profile.proxy_url.as_deref().unwrap_or("-")
                );
                println!("headless: {}", profile.headless);
                println!("spoof_timezone_lang: {}", profile.spoof_timezone_lang);
                println!("notes: {}", profile.notes);
                println!("start_urls: {:?}", profile.start_urls);
                println!("has_storage_state: {}", detail.has_storage_state);
                println!(
                    "storage_state_updated_at: {}",
                    detail
                        .storage_state_updated_at
                        .map(|t| t.to_rfc3339())
                        .unwrap_or_else(|| "-".to_string())
                );
                if profile.engine == "chrome" {
                    println!("note: identity comes from fingerprint-chromium launch flags");
                } else {
                    let fp = FingerprintSummary::from_profile(profile);
                    println!("user_agent: {}", fp.user_agent);
                    println!("platform: {}", fp.platform);
                    println!("screen: {}x{}", fp.screen.width, fp.screen.height);
                    println!("webgl_renderer: {}", fp.webgl_renderer);
                }
                println!("created_at: {}", profile.created_at.to_rfc3339());
                println!("updated_at: {}", profile.updated_at.to_rfc3339());
            }
            Ok(())
        }
        ProfileCommands::Edit(args) => {
            let mut body = serde_json::Map::new();
            if let Some(name) = args.name {
                body.insert("name".into(), Value::String(name));
            }
            if let Some(engine) = args.engine {
                body.insert("engine".into(), Value::String(engine));
            }
            if let Some(seed) = args.chrome_seed {
                body.insert("chrome_seed".into(), Value::Number(seed.into()));
            }
            if let Some(os) = args.os {
                body.insert("os".into(), Value::String(os));
            }
            if args.clear_proxy {
                body.insert("clear_proxy".into(), Value::Bool(true));
            } else if let Some(proxy) = args.proxy {
                body.insert("proxy_url".into(), Value::String(proxy));
            }
            if let Some(headless) = args.headless {
                body.insert("headless".into(), Value::Bool(headless));
            }
            if let Some(spoof) = args.spoof_timezone_lang {
                body.insert("spoof_timezone_lang".into(), Value::Bool(spoof));
            }
            if let Some(notes) = args.notes {
                body.insert("notes".into(), Value::String(notes));
            }
            if args.clear_start_urls {
                body.insert("start_urls".into(), Value::Array(Vec::new()));
            } else if !args.start_urls.is_empty() {
                body.insert(
                    "start_urls".into(),
                    Value::Array(args.start_urls.into_iter().map(Value::String).collect()),
                );
            }
            let profile: Profile = client
                .send_json(
                    reqwest::Method::PATCH,
                    &format!("/v1/profiles/{}", args.id),
                    Some(Value::Object(body)),
                    true,
                )
                .await?;
            println!("updated {} ({})", profile.id, profile.name);
            Ok(())
        }
        ProfileCommands::Rm { id, force } => {
            if force {
                let _: StopResp = client
                    .send_json(
                        reqwest::Method::POST,
                        &format!("/v1/profiles/{id}/stop"),
                        None,
                        true,
                    )
                    .await?;
            }
            client
                .send_empty(reqwest::Method::DELETE, &format!("/v1/profiles/{id}"), true)
                .await?;
            println!("removed {id}");
            Ok(())
        }
        ProfileCommands::Redraw { id } => {
            let summary: Value = client
                .send_json(
                    reqwest::Method::POST,
                    &format!("/v1/profiles/{id}/preset/redraw"),
                    None,
                    true,
                )
                .await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        ProfileCommands::State { action } => match action {
            ProfileStateCommands::Show { id } => {
                let text = client
                    .send_text(
                        reqwest::Method::GET,
                        &format!("/v1/profiles/{id}/storage-state"),
                        true,
                    )
                    .await?;
                println!("{}", text.trim_end());
                Ok(())
            }
            ProfileStateCommands::Clear { id } => {
                client
                    .send_empty(
                        reqwest::Method::DELETE,
                        &format!("/v1/profiles/{id}/storage-state"),
                        true,
                    )
                    .await?;
                println!("cleared storage state for {id}");
                Ok(())
            }
        },
    }
}
