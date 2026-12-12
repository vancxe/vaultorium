mod cli;
mod oauth;
mod onboarding;
mod server;
mod state;
mod update;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, State},
    http::{
        HeaderMap, HeaderValue, Request, StatusCode,
        header::{AUTHORIZATION, WWW_AUTHENTICATE},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use clap::{Parser, Subcommand};
use futures::Stream;
use rmcp::{
    ServiceExt,
    model::{ClientJsonRpcMessage, ServerJsonRpcMessage},
    transport::{
        stdio,
        streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService,
            session::{
                EventStore, RestoreOutcome, ServerSseMessage, SessionId, SessionManager,
                local::{LocalSessionManager, LocalSessionManagerError},
            },
        },
    },
};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use vaultorium_types::Settings;

use crate::cli::Ui;
use crate::server::VaultoriumServer;
use crate::state::AppState;

#[derive(Debug, Parser)]
#[command(
    name = "vaultorium",
    version,
    about = "Durable AI memory in Obsidian vaults, over MCP",
    after_help = "Examples:\n  vaultorium init --vault ~/Obsidian/notes\n  vaultorium connect claude-desktop --write\n  vaultorium tools\n  vaultorium serve --bind 127.0.0.1:8787"
)]
struct Cli {
    /// Configuration file. Defaults to the platform user config directory.
    #[arg(long, global = true, env = "VAULTORIUM_CONFIG")]
    config: Option<PathBuf>,
    /// Disable ANSI color while keeping the structured layout.
    #[arg(long, global = true)]
    no_color: bool,
    /// Force plain, script-safe output.
    #[arg(long, global = true)]
    plain: bool,
    /// Suppress non-essential output.
    #[arg(long, global = true)]
    quiet: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create a config, 256-bit token, and vault binding without overwriting.
    Init(onboarding::InitArgs),
    /// Diagnose config, token, vaults, core binary, bind, and optional services.
    Doctor,
    /// Print or install the client configuration for an MCP client.
    Connect {
        /// Client to configure. claude-desktop writes a local config; chatgpt
        /// and generic print the remote endpoint.
        #[arg(value_parser = ["claude-desktop", "chatgpt", "generic"])]
        client: String,
        /// Write the client configuration file instead of printing it.
        #[arg(long)]
        write: bool,
    },
    /// List the MCP tool surface this build serves.
    Tools {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show live service status and memory footprint.
    Status(cli::StatusArgs),
    /// Sample live RSS and report a controlled memory benchmark.
    Benchmark(cli::BenchmarkArgs),
    /// Search, retain, correct, and inspect evidence-grounded memory.
    Memory {
        /// Vault alias. Defaults to the only configured vault.
        #[arg(long)]
        vault: Option<String>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, num_args = 1..)]
        args: Vec<String>,
    },
    /// Serve MCP Streamable HTTP on a local address, normally behind a tunnel.
    Serve {
        /// Override server.bind from the config file.
        #[arg(long)]
        bind: Option<String>,
    },
    /// Serve MCP over stdio, for Claude Desktop.
    Stdio,
    /// Validate configuration and print a summary without serving.
    Check,
    /// Report whether a newer release is published.
    Update {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let Cli {
        config,
        no_color,
        plain,
        quiet,
        command,
    } = Cli::parse();
    let config = config.unwrap_or_else(cli::default_config_path);
    // Serving must not touch terminal detection or any UI state. Only the
    // interactive commands pay for the visual layer.
    let visual = !matches!(
        &command,
        Command::Serve { .. }
            | Command::Stdio
            | Command::Check
            | Command::Tools { .. }
            | Command::Connect { .. }
    );
    let ui = if visual {
        Ui::new(no_color, plain, quiet)
    } else {
        Ui::silent()
    };
    // `update` owns its own lookup; every other interactive command gets a
    // cached notice without a network wait.
    let checker = if visual && !matches!(&command, Command::Update { .. }) {
        Some(update::Checker::begin(&ui))
    } else {
        None
    };
    if let Err(error) = run(command, config, ui).await {
        ui.error(&format!("{error:#}"));
        std::process::exit(1);
    }
    if let Some(checker) = checker {
        checker.report(&ui);
    }
}

async fn run(command: Command, config: PathBuf, ui: Ui) -> Result<()> {
    match command {
        Command::Init(args) => onboarding::init(&config, args, &ui),
        Command::Doctor => {
            if !onboarding::doctor(&config, &ui)? {
                std::process::exit(1);
            }
            Ok(())
        }
        Command::Tools { json } => cli::tools(json),
        Command::Update { json } => update::command(json, &ui),
        Command::Connect { client, write } => {
            let settings = load_settings(&config)?;
            cli::connect(&settings, &config, &client, write, &ui)
        }
        Command::Status(args) => {
            let settings = load_settings(&config)?;
            cli::status(&settings, &config, &args, &ui)
        }
        Command::Benchmark(args) => {
            let settings = load_settings(&config)?;
            cli::benchmark(&settings, &config, &args, &ui)
        }
        Command::Memory { vault, args } => {
            let settings = load_settings(&config)?;
            run_memory(&settings, &config, vault.as_deref(), &args)?;
            Ok(())
        }
        command => {
            let settings = load_settings(&config)?;
            let core_bin = resolve_core_bin(&settings)?;
            match command {
                Command::Serve { bind } => {
                    let token = load_token(&settings)?;
                    if token.is_none() && !settings.server.allow_no_auth {
                        bail!(
                            "No bearer token configured. Set {} or server.token_file, \
                             or set server.allow_no_auth=true for a loopback-only test.",
                            settings.server.token_env
                        );
                    }
                    let bind = bind.unwrap_or_else(|| settings.server.bind.clone());
                    run_http(settings, config, core_bin, token, bind).await
                }
                Command::Stdio => run_stdio(settings, config, core_bin).await,
                Command::Check => {
                    let summary = json!({
                        "ok": true,
                        "version": env!("CARGO_PKG_VERSION"),
                        "bind": settings.server.bind,
                        "public_url": settings.server.public_url,
                        "core_bin": core_bin.display().to_string(),
                        "vaults": settings.vaults.iter().map(|vault| json!({
                            "alias": vault.alias,
                            "path": vault.path.display().to_string(),
                            "read_only": vault.read_only,
                        })).collect::<Vec<_>>(),
                    });
                    println!("{}", serde_json::to_string_pretty(&summary)?);
                    Ok(())
                }
                Command::Init(_)
                | Command::Doctor
                | Command::Status(_)
                | Command::Benchmark(_)
                | Command::Memory { .. }
                | Command::Tools { .. }
                | Command::Connect { .. }
                | Command::Update { .. } => {
                    unreachable!()
                }
            }
        }
    }
}

async fn run_http(
    settings: Settings,
    config_path: PathBuf,
    core_bin: PathBuf,
    token: Option<Arc<str>>,
    bind: String,
) -> Result<()> {
    let addr: SocketAddr = bind
        .parse()
        .with_context(|| format!("invalid bind address: {bind}"))?;
    // OAuth discovery and the 401 challenge must advertise the socket this
    // process really bound, not the config string (`--bind`, port 0).
    let mut settings = settings;
    settings.server.bind = addr.to_string();
    if token.is_none() && settings.server.allow_no_auth && !addr.ip().is_loopback() {
        bail!(
            "refusing unauthenticated MCP on non-loopback bind {addr}; set a token or use a loopback address"
        );
    }

    let mut allowed_hosts = settings.server.allowed_hosts.clone();
    add_public_host(&mut allowed_hosts, settings.server.public_url.as_deref());

    let public_url = settings.server.public_url.clone();
    let state = Arc::new(AppState {
        settings: Arc::new(settings),
        config_path,
        core_bin,
        token,
        started: Instant::now(),
        requests: std::sync::atomic::AtomicU64::new(0),
        semantic: tokio::sync::Mutex::new(None),
        oauth: tokio::sync::Mutex::new(oauth::OAuthStore::default()),
        workers: Arc::new(tokio::sync::Semaphore::new(4)),
    });
    spawn_semantic_reaper(state.clone());

    // Keep the long-lived router honest: glibc retains freed arenas, and MCP
    // tool-list/session responses are large enough to matter on a 5 MiB box.
    tokio::spawn(async {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
        loop {
            interval.tick().await;
            state::trim_allocator();
        }
    });

    let mut sessions = LocalSessionManager::default();
    sessions.session_config.keep_alive = Some(std::time::Duration::from_secs(120));
    sessions.session_config.init_timeout = Some(std::time::Duration::from_secs(30));
    let sessions = BoundedSessionManager {
        inner: Arc::new(sessions),
        max_sessions: MAX_MCP_SESSIONS,
    };
    let origins = allowed_origins(&state.settings);
    let service: StreamableHttpService<VaultoriumServer, BoundedSessionManager> =
        StreamableHttpService::new(
            {
                let state = state.clone();
                move || Ok::<_, std::io::Error>(VaultoriumServer::new(state.clone()))
            },
            Arc::new(sessions),
            StreamableHttpServerConfig::default()
                .with_allowed_hosts(allowed_hosts)
                .with_allowed_origins(origins)
                .with_max_request_body_bytes(12 * 1024 * 1024),
        );

    let mcp = Router::new()
        .route_service("/mcp", service)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_bearer,
        ));

    let app = Router::new()
        .route("/", get(root))
        .route("/health", get(health))
        .route(
            "/.well-known/oauth-protected-resource",
            get(oauth::protected_resource_metadata),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(oauth::protected_resource_metadata),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth::authorization_server_metadata),
        )
        .route(
            "/.well-known/oauth-authorization-server/mcp",
            get(oauth::authorization_server_metadata),
        )
        .route(
            "/oauth/authorize",
            get(oauth::authorize_get).post(oauth::authorize_post),
        )
        .route("/oauth/token", post(oauth::token))
        .route("/oauth/register", post(oauth::register))
        .merge(mcp)
        .layer(DefaultBodyLimit::max(12 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(state.clone(), host_guard))
        // Outermost, so the headers apply to rejections host_guard produces.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_headers,
        ))
        .with_state(state);

    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("bind {addr}"))?;
    let local = listener.local_addr()?;
    eprintln!("vaultorium listening on http://{local} (public: {public_url:?})");

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .context("HTTP server failed")?;
    Ok(())
}

async fn run_stdio(settings: Settings, config_path: PathBuf, core_bin: PathBuf) -> Result<()> {
    let state = Arc::new(AppState {
        settings: Arc::new(settings),
        config_path,
        core_bin,
        token: None,
        started: Instant::now(),
        requests: std::sync::atomic::AtomicU64::new(0),
        semantic: tokio::sync::Mutex::new(None),
        oauth: tokio::sync::Mutex::new(oauth::OAuthStore::default()),
        workers: Arc::new(tokio::sync::Semaphore::new(4)),
    });
    spawn_semantic_reaper(state.clone());
    let service = VaultoriumServer::new(state);
    let running = service
        .serve(stdio())
        .await
        .context("initialize stdio MCP service")?;
    running.waiting().await.context("stdio MCP service")?;
    Ok(())
}

fn spawn_semantic_reaper(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
        loop {
            interval.tick().await;
            state.reap_semantic().await;
        }
    });
}

async fn root() -> &'static str {
    "Vaultorium MCP\n"
}

async fn health(State(state): State<Arc<AppState>>) -> Json<Value> {
    // Do not block liveness on a long semantic call. A held lock means the
    // cache worker is busy, so report it as present rather than unloaded.
    let semantic = state
        .semantic
        .try_lock()
        .map(|guard| guard.is_some())
        .unwrap_or(true);
    Json(json!({
        "status": "ok",
        "service": "vaultorium",
        "version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
        "uptime_seconds": state.started.elapsed().as_secs(),
        "requests": state.requests.load(std::sync::atomic::Ordering::Relaxed),
        "semantic": semantic,
        "auth_required": state.token.is_some(),
        // This endpoint is public. Do not disclose vault names or aliases.
        "vault_count": state.settings.vaults.len(),
        "read_only_vaults": state.settings.vaults.iter().filter(|vault| vault.read_only).count(),
    }))
}

async fn require_bearer(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    if state.token.is_none() && state.settings.server.allow_no_auth {
        return next.run(req).await;
    }

    let provided = bearer_token(&req).map(str::to_string);
    let static_ok =
        provided
            .as_deref()
            .zip(state.token.as_deref())
            .is_some_and(|(provided, expected)| {
                constant_time_eq(provided.as_bytes(), expected.as_bytes())
            });
    let oauth_ok = if static_ok {
        false
    } else if let Some(provided) = provided.as_deref() {
        state.oauth.lock().await.access_token_valid(provided)
    } else {
        false
    };

    if !(static_ok || oauth_ok) {
        let base = oauth::public_base(&state);
        let challenge =
            format!("Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource\"");
        let mut headers = HeaderMap::new();
        headers.insert(
            WWW_AUTHENTICATE,
            HeaderValue::from_str(&challenge)
                .unwrap_or_else(|_| HeaderValue::from_static("Bearer")),
        );
        return (
            StatusCode::UNAUTHORIZED,
            headers,
            Json(json!({
                "error": "unauthorized",
                "message": "Missing or invalid bearer token",
            })),
        )
            .into_response();
    }

    state
        .requests
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    next.run(req).await
}

fn bearer_token(req: &Request<Body>) -> Option<&str> {
    if let Some(value) = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        && let Some(token) = value
            .strip_prefix("Bearer ")
            .or_else(|| value.strip_prefix("bearer "))
    {
        return Some(token);
    }
    req.headers()
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.ct_eq(b).into()
}

fn add_public_host(hosts: &mut Vec<String>, public_url: Option<&str>) {
    let Some(public_url) = public_url else {
        return;
    };
    let Some((scheme, rest)) = public_url.split_once("://") else {
        return;
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    let Some((host, explicit_port)) = split_host_port(authority) else {
        return;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return;
    }
    let port = explicit_port.unwrap_or(if scheme.eq_ignore_ascii_case("https") {
        443
    } else {
        80
    });
    let mut candidates = vec![host.to_string(), format!("{host}:{port}")];
    if host.contains(':') {
        candidates.push(format!("[{host}]"));
        candidates.push(format!("[{host}]:{port}"));
    }
    for candidate in candidates {
        if !hosts.iter().any(|existing| existing == &candidate) {
            hosts.push(candidate);
        }
    }
}

fn load_settings(path: &Path) -> Result<Settings> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("read config {}", path.display()))?;
    let settings =
        Settings::parse(&text).with_context(|| format!("parse config {}", path.display()))?;
    settings.validate().map_err(anyhow::Error::msg)?;
    Ok(settings)
}

fn resolve_core_bin(settings: &Settings) -> Result<PathBuf> {
    onboarding::find_core_bin(settings).map_err(|error| anyhow::anyhow!(error))
}

fn run_memory(
    settings: &Settings,
    config_path: &Path,
    alias: Option<&str>,
    args: &[String],
) -> Result<()> {
    let vault = settings.vault(alias).map_err(anyhow::Error::msg)?;
    let core = resolve_core_bin(settings)?;
    let status = std::process::Command::new(&core)
        .arg("--config")
        .arg(config_path)
        .arg("memory")
        .arg("--vault")
        .arg(&vault.path)
        .arg("--store-dir")
        .arg(&settings.memory.store_dir)
        .args(args)
        .status()
        .with_context(|| format!("run {}", core.display()))?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

fn load_token(settings: &Settings) -> Result<Option<Arc<str>>> {
    if let Ok(value) = std::env::var(&settings.server.token_env) {
        let value = value.trim();
        if !value.is_empty() {
            validate_token_secret(value)?;
            return Ok(Some(Arc::from(value)));
        }
    }
    if let Some(path) = &settings.server.token_file {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let metadata = std::fs::symlink_metadata(path)
                .with_context(|| format!("inspect token file {}", path.display()))?;
            if metadata.file_type().is_symlink() {
                bail!("token file must not be a symlink: {}", path.display());
            }
            if metadata.permissions().mode() & 0o077 != 0 {
                bail!(
                    "token file must not be readable by group or others: {}",
                    path.display()
                );
            }
        }
        let value = std::fs::read_to_string(path)
            .with_context(|| format!("read token file {}", path.display()))?;
        let value = value.trim();
        if !value.is_empty() {
            validate_token_secret(value)?;
            return Ok(Some(Arc::from(value)));
        }
    }
    Ok(None)
}

fn validate_token_secret(token: &str) -> Result<()> {
    if token.len() < 32 {
        bail!(
            "bearer token must be at least 32 characters; run `vaultorium init` to generate a new one"
        );
    }
    if token.chars().any(char::is_whitespace) {
        bail!("bearer token must not contain whitespace");
    }
    Ok(())
}

const MAX_MCP_SESSIONS: usize = 128;

struct BoundedSessionManager {
    inner: Arc<LocalSessionManager>,
    max_sessions: usize,
}

#[derive(Debug)]
enum BoundedSessionError {
    Full,
    Inner(LocalSessionManagerError),
}

impl std::fmt::Display for BoundedSessionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Full => formatter.write_str("session limit reached"),
            Self::Inner(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for BoundedSessionError {}

impl SessionManager for BoundedSessionManager {
    type Error = BoundedSessionError;
    type Transport = <LocalSessionManager as SessionManager>::Transport;

    async fn create_session(&self) -> Result<(SessionId, Self::Transport), Self::Error> {
        if self.inner.sessions.read().await.len() >= self.max_sessions {
            return Err(BoundedSessionError::Full);
        }
        self.inner
            .create_session()
            .await
            .map_err(BoundedSessionError::Inner)
    }

    async fn initialize_session(
        &self,
        id: &SessionId,
        message: ClientJsonRpcMessage,
    ) -> Result<ServerJsonRpcMessage, Self::Error> {
        self.inner
            .initialize_session(id, message)
            .await
            .map_err(BoundedSessionError::Inner)
    }

    async fn has_session(&self, id: &SessionId) -> Result<bool, Self::Error> {
        self.inner
            .has_session(id)
            .await
            .map_err(BoundedSessionError::Inner)
    }

    async fn close_session(&self, id: &SessionId) -> Result<(), Self::Error> {
        self.inner
            .close_session(id)
            .await
            .map_err(BoundedSessionError::Inner)
    }

    async fn create_stream(
        &self,
        id: &SessionId,
        message: ClientJsonRpcMessage,
    ) -> Result<impl Stream<Item = ServerSseMessage> + Send + Sync + 'static, Self::Error> {
        self.inner
            .create_stream(id, message)
            .await
            .map_err(BoundedSessionError::Inner)
    }

    async fn accept_message(
        &self,
        id: &SessionId,
        message: ClientJsonRpcMessage,
    ) -> Result<(), Self::Error> {
        self.inner
            .accept_message(id, message)
            .await
            .map_err(BoundedSessionError::Inner)
    }

    async fn create_standalone_stream(
        &self,
        id: &SessionId,
    ) -> Result<impl Stream<Item = ServerSseMessage> + Send + Sync + 'static, Self::Error> {
        self.inner
            .create_standalone_stream(id)
            .await
            .map_err(BoundedSessionError::Inner)
    }

    async fn resume(
        &self,
        id: &SessionId,
        last_event_id: String,
    ) -> Result<impl Stream<Item = ServerSseMessage> + Send + Sync + 'static, Self::Error> {
        self.inner
            .resume(id, last_event_id)
            .await
            .map_err(BoundedSessionError::Inner)
    }

    async fn restore_session(
        &self,
        id: SessionId,
    ) -> Result<RestoreOutcome<Self::Transport>, Self::Error> {
        self.inner
            .restore_session(id)
            .await
            .map_err(BoundedSessionError::Inner)
    }

    fn event_store(&self) -> Option<Arc<dyn EventStore>> {
        self.inner.event_store()
    }
}

fn allowed_origins(settings: &Settings) -> Vec<String> {
    let mut origins = vec![
        "http://localhost:*".into(),
        "http://127.0.0.1:*".into(),
        "http://[::1]:*".into(),
    ];
    if let Some(public_url) = &settings.server.public_url {
        let origin = public_url.trim_end_matches('/').to_string();
        if !origins.contains(&origin) {
            origins.push(origin);
        }
    }
    origins
}

async fn host_guard(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let host = req
        .headers()
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !host_allowed(state.settings.as_ref(), host) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error": "host_not_allowed", "message": "Invalid Host header"})),
        )
            .into_response();
    }
    next.run(req).await
}

fn host_allowed(settings: &Settings, requested: &str) -> bool {
    if requested.is_empty()
        || requested.bytes().any(|byte| byte.is_ascii_control())
        || requested.contains('/')
        || requested.contains('@')
    {
        return false;
    }
    let mut allowed = settings.server.allowed_hosts.clone();
    add_public_host(&mut allowed, settings.server.public_url.as_deref());
    let Some((requested_host, requested_port)) = split_host_port(requested) else {
        return false;
    };
    allowed.iter().any(|candidate| {
        let Some((allowed_host, allowed_port)) = split_host_port(candidate) else {
            return false;
        };
        let allowed_host = allowed_host.trim_start_matches('[').trim_end_matches(']');
        let requested_host = requested_host.trim_start_matches('[').trim_end_matches(']');
        allowed_host.eq_ignore_ascii_case(requested_host)
            && (allowed_port.is_none() || allowed_port == requested_port)
    })
}

fn split_host_port(value: &str) -> Option<(String, Option<u16>)> {
    if let Some(rest) = value.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        let port = if rest.is_empty() {
            None
        } else {
            Some(rest.strip_prefix(':')?.parse::<u16>().ok()?)
        };
        return Some((format!("[{host}]"), port));
    }
    if let Some((host, port)) = value.rsplit_once(':')
        && !host.contains(':')
    {
        return port
            .parse::<u16>()
            .ok()
            .map(|port| (host.to_string(), Some(port)));
    }
    Some((value.to_string(), None))
}

async fn security_headers(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let https_public = state
        .settings
        .server
        .public_url
        .as_deref()
        .is_some_and(|url| {
            url.split_once("://")
                .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("https"))
        });
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert("cache-control", HeaderValue::from_static("no-store"));
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    headers.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        "permissions-policy",
        HeaderValue::from_static("camera=(), microphone=(), geolocation=()"),
    );
    if https_public {
        headers.insert(
            "strict-transport-security",
            HeaderValue::from_static("max-age=63072000; includeSubDomains"),
        );
    }
    response
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = async {
                match terminate.as_mut() {
                    Some(signal) => { signal.recv().await; },
                    None => std::future::pending::<()>().await,
                }
            } => {},
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod security_tests {
    use super::{allowed_origins, health, load_token, validate_token_secret};
    use crate::state::AppState;
    use axum::Json;
    use axum::extract::State;
    use serde_json::Value;
    #[cfg(unix)]
    use std::fs;
    #[cfg(unix)]
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::time::Instant;
    #[cfg(unix)]
    use tempfile::tempdir;
    use vaultorium_types::Settings;

    #[test]
    fn weak_or_whitespace_tokens_are_rejected() {
        assert!(validate_token_secret("short").is_err());
        assert!(validate_token_secret("a".repeat(32).as_str()).is_ok());
        assert!(validate_token_secret(&format!("{} ", "a".repeat(32))).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn token_file_must_be_private() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("token");
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
        drop(file);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let mut settings = Settings::default();
        settings.server.token_env = "VAULTORIUM_TEST_UNSET_TOKEN".into();
        settings.server.token_file = Some(path.clone());
        assert!(load_token(&settings).is_err());

        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(load_token(&settings).unwrap().is_some());
    }

    #[test]
    fn origins_include_public_origin_and_loopback() {
        let mut settings = Settings::default();
        settings.server.public_url = Some("https://memory.example.com".into());
        let origins = allowed_origins(&settings);
        assert!(
            origins
                .iter()
                .any(|origin| origin == "https://memory.example.com")
        );
        assert!(origins.iter().any(|origin| origin == "http://127.0.0.1:*"));
    }

    #[test]
    fn host_validation_rejects_unknown_hosts() {
        let mut settings = Settings::default();
        settings.server.public_url = Some("https://memory.example.com".into());
        assert!(super::host_allowed(&settings, "127.0.0.1:8787"));
        assert!(super::host_allowed(&settings, "localhost:8787"));
        assert!(super::host_allowed(&settings, "memory.example.com"));
        assert!(!super::host_allowed(&settings, "evil.example"));
        assert!(!super::host_allowed(
            &settings,
            "127.0.0.1:8787@evil.example"
        ));
    }

    #[tokio::test]
    async fn health_does_not_disclose_vault_names() {
        let vault = tempfile::TempDir::new().unwrap();
        let toml = format!(
            "[server]\nbind = \"127.0.0.1:8787\"\n\n[[vaults]]\nalias = \"private-notes\"\npath = \"{}\"\n",
            vault.path().display().to_string().replace('\\', "\\\\")
        );
        let settings = Arc::new(Settings::parse(&toml).unwrap());
        let state = Arc::new(AppState {
            settings,
            config_path: vault.path().join("config.toml"),
            core_bin: vault.path().join("vaultorium-core"),
            token: None,
            started: Instant::now(),
            requests: std::sync::atomic::AtomicU64::new(0),
            semantic: tokio::sync::Mutex::new(None),
            oauth: tokio::sync::Mutex::new(crate::oauth::OAuthStore::default()),
            workers: Arc::new(tokio::sync::Semaphore::new(1)),
        });
        let Json(body): Json<Value> = health(State(state)).await;
        assert_eq!(body["vault_count"], 1, "{body}");
        assert_eq!(body["read_only_vaults"], 0, "{body}");
        assert!(body.get("vaults").is_none(), "{body}");
        assert!(!body.to_string().contains("private-notes"), "{body}");
    }
}
