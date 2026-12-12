//! Safe first-run setup and installation diagnostics.
//!
//! `init` never prints the generated token and never overwrites an existing
//! config or token without an explicit `--force`. `doctor` treats optional
//! semantic assets and tunnels as warnings/skips, not as installation failures.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use clap::Args;
use vaultorium_types::Settings;

use crate::cli::{Level, Ui};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

#[derive(Debug, Args)]
pub(crate) struct InitArgs {
    /// Absolute or relative path to the Obsidian vault to expose.
    /// Prompts when omitted and stdout is a terminal.
    #[arg(long)]
    pub(crate) vault: Option<PathBuf>,
    /// Vault alias used by MCP tool calls.
    #[arg(long, default_value = "notes")]
    pub(crate) alias: String,
    /// Local listen address written to server.bind.
    #[arg(long, default_value = "127.0.0.1:8787")]
    pub(crate) bind: String,
    /// Public HTTPS origin for a tunnel, e.g. https://memory.example.com.
    #[arg(long)]
    pub(crate) public_url: Option<String>,
    /// Directory for generated models and indexes. Defaults to the host state dir.
    #[arg(long)]
    pub(crate) state_dir: Option<PathBuf>,
    /// Override the token file location. Defaults to `<config dir>/token`.
    #[arg(long)]
    pub(crate) token_file: Option<PathBuf>,
    /// The vaultorium-core executable. Defaults to a sibling or PATH lookup.
    #[arg(long)]
    pub(crate) core_bin: Option<PathBuf>,
    /// Enable semantic search in the generated config. Off by default.
    #[arg(long)]
    pub(crate) semantic: bool,
    /// Mark the vault read-only.
    #[arg(long)]
    pub(crate) read_only: bool,
    /// Overwrite an existing config and token. This is the explicit consent step.
    #[arg(long)]
    pub(crate) force: bool,
}

pub(crate) fn init(config_path: &Path, args: InitArgs, ui: &Ui) -> Result<()> {
    let config_path = absolute_path(config_path)?;
    if config_path.exists() && !args.force {
        bail!(
            "{} already exists; refusing to overwrite (use --force to replace it)",
            config_path.display()
        );
    }

    ui.banner();
    ui.heading("SETUP");
    let vault_input = match args.vault {
        Some(path) => path,
        None => {
            if ui.plain() {
                bail!("--vault is required when input is not a terminal");
            }
            let answer = ui.prompt("Vault path:")?;
            if answer.is_empty() {
                bail!("vault path is required");
            }
            PathBuf::from(answer)
        }
    };
    let vault_started = Instant::now();
    let vault = canonical_vault(&vault_input, args.read_only)?;
    ui.step("Vault connection", vault_started.elapsed());
    let token_path = match args.token_file {
        Some(path) => absolute_path(&path)?,
        None => config_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("token"),
    };
    if token_path == config_path {
        bail!("token file and config file must be different paths");
    }
    if token_path.exists() && !args.force {
        bail!(
            "{} already exists; refusing to overwrite the token (use --force to replace it)",
            token_path.display()
        );
    }

    let alias = args.alias.trim();
    if alias.is_empty() {
        bail!("vault alias must not be empty");
    }
    args.bind
        .parse::<SocketAddr>()
        .with_context(|| format!("invalid --bind address: {}", args.bind))?;
    if let Some(url) = &args.public_url {
        validate_public_url(url)?;
    }

    let core_bin = match args.core_bin {
        Some(path) => {
            let path = fs::canonicalize(&path)
                .with_context(|| format!("resolve --core-bin {}", path.display()))?;
            if !path.is_file() {
                bail!("--core-bin is not a file: {}", path.display());
            }
            Some(path)
        }
        None => None,
    };

    let state_dir = match args.state_dir {
        Some(path) => absolute_path(&path)?,
        None => default_state_dir(&config_path),
    };
    create_private_dir(&state_dir)?;
    let index_dir = state_dir.join("index");
    let models_dir = state_dir.join("models");
    create_private_dir(&index_dir)?;
    create_private_dir(&models_dir)?;
    let model_dir = models_dir.join("potion-base-8M");

    let token = random_token()?;
    let rendered = render_config(RenderConfig {
        vault: &vault,
        alias,
        bind: &args.bind,
        public_url: args.public_url.as_deref(),
        token_file: &token_path,
        core_bin: core_bin.as_deref(),
        semantic: args.semantic,
        model_dir: &model_dir,
        index_dir: &index_dir,
        read_only: args.read_only,
    })?;

    // Validate before touching either destination. A bad alias, URL, or path
    // must leave the filesystem untouched.
    let parsed = Settings::parse(&rendered).context("generated config is not valid TOML")?;
    parsed
        .validate()
        .map_err(|error| anyhow::anyhow!("generated config is invalid: {error}"))?;

    let spinner = ui.spinner("Writing private configuration");
    let written = write_private(&token_path, format!("{token}\n").as_bytes(), args.force)
        .and_then(|()| write_private(&config_path, rendered.as_bytes(), args.force));
    match written {
        Ok(()) => spinner.finish("Configuration written"),
        Err(error) => {
            spinner.fail("Configuration write failed");
            return Err(error);
        }
    }

    ui.line("");
    ui.section("READY");
    ui.row("Config", &config_path.display().to_string());
    ui.row(
        "Token",
        &format!("{} (0600, 256-bit)", token_path.display()),
    );
    ui.row("Vault", &format!("{} (alias: {alias})", vault.display()));
    ui.row(
        "Semantic",
        if args.semantic { "enabled" } else { "disabled" },
    );
    ui.row("State", &state_dir.display().to_string());
    ui.line("");
    ui.success("Vault initialized without printing the token.");
    ui.line("");
    ui.line("Next:");
    ui.line(&format!(
        "vaultorium --config {} doctor",
        config_path.display()
    ));
    ui.line(&format!(
        "vaultorium --config {} serve",
        config_path.display()
    ));
    Ok(())
}

struct RenderConfig<'a> {
    vault: &'a Path,
    alias: &'a str,
    bind: &'a str,
    public_url: Option<&'a str>,
    token_file: &'a Path,
    core_bin: Option<&'a Path>,
    semantic: bool,
    model_dir: &'a Path,
    index_dir: &'a Path,
    read_only: bool,
}

fn render_config(input: RenderConfig<'_>) -> Result<String> {
    use toml::{Table, Value};

    let mut server = Table::new();
    server.insert("bind".into(), Value::String(input.bind.to_string()));
    server.insert(
        "allowed_hosts".into(),
        Value::Array(
            allowed_hosts(input.bind, input.public_url)
                .into_iter()
                .map(Value::String)
                .collect(),
        ),
    );
    server.insert(
        "token_file".into(),
        Value::String(input.token_file.display().to_string()),
    );
    server.insert(
        "default_vault".into(),
        Value::String(input.alias.to_string()),
    );
    server.insert(
        "trust_proxy_headers".into(),
        Value::Boolean(input.public_url.is_some()),
    );
    server.insert("request_timeout_secs".into(), Value::Integer(60));
    server.insert("semantic_timeout_secs".into(), Value::Integer(180));
    server.insert("reindex_timeout_secs".into(), Value::Integer(900));
    server.insert(
        "max_output_bytes".into(),
        Value::Integer(vaultorium_types::DEFAULT_MAX_OUTPUT_BYTES as i64),
    );
    if let Some(url) = input.public_url {
        server.insert("public_url".into(), Value::String(url.to_string()));
    }
    if let Some(core_bin) = input.core_bin {
        server.insert(
            "core_bin".into(),
            Value::String(core_bin.display().to_string()),
        );
    }

    let mut semantic = Table::new();
    semantic.insert("enabled".into(), Value::Boolean(input.semantic));
    semantic.insert(
        "model_dir".into(),
        Value::String(input.model_dir.display().to_string()),
    );
    semantic.insert(
        "index_dir".into(),
        Value::String(input.index_dir.display().to_string()),
    );
    semantic.insert("top_k".into(), Value::Integer(10));
    semantic.insert("max_chars".into(), Value::Integer(1_200));
    semantic.insert("auto_reindex_max_notes".into(), Value::Integer(500));
    semantic.insert("cache_idle_seconds".into(), Value::Integer(120));

    let mut vault = Table::new();
    vault.insert("alias".into(), Value::String(input.alias.to_string()));
    vault.insert(
        "path".into(),
        Value::String(input.vault.display().to_string()),
    );
    vault.insert(
        "obsidian_name".into(),
        Value::String(input.alias.to_string()),
    );
    vault.insert("read_only".into(), Value::Boolean(input.read_only));
    vault.insert(
        "extensions".into(),
        Value::Array(vec![
            Value::String(".md".into()),
            Value::String(".markdown".into()),
        ]),
    );
    vault.insert(
        "exclude".into(),
        Value::Array(vec![
            Value::String(".obsidian".into()),
            Value::String(".trash".into()),
            Value::String(".git".into()),
        ]),
    );

    let mut root = Table::new();
    root.insert("server".into(), Value::Table(server));
    root.insert("semantic".into(), Value::Table(semantic));
    root.insert("vaults".into(), Value::Array(vec![Value::Table(vault)]));

    let body = toml::to_string_pretty(&root).context("serialize generated config")?;
    Ok(format!(
        "# Vaultorium configuration generated by `vaultorium init`.\n\
         # Review paths and permissions before exposing this service.\n\n{body}"
    ))
}

pub(crate) fn doctor(config_path: &Path, ui: &Ui) -> Result<bool> {
    ui.banner();
    ui.section("DIAGNOSTICS");

    let text = match fs::read_to_string(config_path) {
        Ok(text) => text,
        Err(error) => {
            ui.check(
                Level::Fail,
                "Configuration",
                &format!("read {}: {error}", config_path.display()),
            );
            ui.result("FAIL");
            return Ok(false);
        }
    };
    let settings = match Settings::parse(&text) {
        Ok(settings) => match settings.validate() {
            Ok(()) => settings,
            Err(error) => {
                ui.check(Level::Fail, "Configuration", &error);
                ui.result("FAIL");
                return Ok(false);
            }
        },
        Err(error) => {
            ui.check(Level::Fail, "Configuration", &error.to_string());
            ui.result("FAIL");
            return Ok(false);
        }
    };

    let spinner = ui.spinner("Checking installation");
    let mut checks = Vec::new();
    match file_mode(config_path) {
        Some(mode) if mode & 0o077 != 0 => checks.push(Check::new(
            Level::Warn,
            "Configuration",
            "file is readable by group/others; use 0600",
        )),
        _ => checks.push(Check::new(Level::Pass, "Configuration", "")),
    }

    checks.push(check_token(&settings));
    for vault in &settings.vaults {
        checks.push(check_vault(&vault.alias, &vault.path, vault.read_only));
    }
    checks.push(check_core(&settings));
    checks.push(check_bind(&settings.server.bind));
    checks.push(check_semantic(&settings));
    checks.push(match &settings.server.public_url {
        Some(url) => Check::new(Level::Pass, "Public tunnel", url),
        None => Check::new(Level::Skip, "Public tunnel", "not configured"),
    });
    spinner.finish("Installation checked");

    let mut failures = 0usize;
    let mut warnings = 0usize;
    for check in &checks {
        match check.level {
            Level::Fail => failures += 1,
            Level::Warn => warnings += 1,
            Level::Pass | Level::Skip => {}
        }
        ui.check(check.level, check.label, &check.detail);
    }

    let result = if failures > 0 {
        "FAIL"
    } else if warnings > 0 {
        "PASS WITH WARNINGS"
    } else {
        "PASS"
    };
    ui.result(result);
    Ok(failures == 0)
}

struct Check {
    level: Level,
    label: &'static str,
    detail: String,
}

impl Check {
    fn new(level: Level, label: &'static str, detail: impl Into<String>) -> Self {
        Self {
            level,
            label,
            detail: detail.into(),
        }
    }
}

fn check_token(settings: &Settings) -> Check {
    if let Some(path) = &settings.server.token_file {
        let value = match fs::read_to_string(path) {
            Ok(value) => value,
            Err(error) => {
                return if settings.server.allow_no_auth {
                    Check::new(Level::Skip, "Token permissions", "not configured")
                } else {
                    Check::new(
                        Level::Fail,
                        "Token permissions",
                        format!("cannot read {}: {error}", path.display()),
                    )
                };
            }
        };
        if value.trim().is_empty() {
            return Check::new(Level::Fail, "Token permissions", "token file is empty");
        }
        if let Some(mode) = file_mode(path)
            && mode & 0o077 != 0
        {
            return Check::new(
                Level::Fail,
                "Token permissions",
                "file is readable by group/others; use 0600",
            );
        }
        if value.trim().len() < 32 {
            return Check::new(
                Level::Warn,
                "Token permissions",
                "token is shorter than 32 characters",
            );
        }
        return Check::new(Level::Pass, "Token permissions", "");
    }

    if std::env::var_os(&settings.server.token_env).is_some() {
        return Check::new(
            Level::Pass,
            "Token permissions",
            "token supplied by environment",
        );
    }
    if settings.server.allow_no_auth {
        Check::new(Level::Skip, "Token permissions", "authentication disabled")
    } else {
        Check::new(
            Level::Fail,
            "Token permissions",
            "no token_file and no token environment variable",
        )
    }
}

fn check_vault(alias: &str, path: &Path, read_only: bool) -> Check {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => {
            return Check::new(
                Level::Fail,
                "Vault access",
                format!("{alias}: cannot access {}: {error}", path.display()),
            );
        }
    };
    if !metadata.is_dir() {
        return Check::new(
            Level::Fail,
            "Vault access",
            format!("{alias}: {} is not a directory", path.display()),
        );
    }
    if let Err(error) = fs::read_dir(path) {
        return Check::new(
            Level::Fail,
            "Vault access",
            format!("{alias}: cannot read {}: {error}", path.display()),
        );
    }
    if !read_only && !owner_writable(&metadata) {
        return Check::new(
            Level::Fail,
            "Vault access",
            format!("{alias}: {} is not writable by its owner", path.display()),
        );
    }
    let suffix = if read_only { "read-only" } else { "read-write" };
    Check::new(
        Level::Pass,
        "Vault access",
        format!("{alias}: {} ({suffix})", path.display()),
    )
}

fn check_core(settings: &Settings) -> Check {
    match find_core_bin(settings) {
        Ok(path) => Check::new(Level::Pass, "Core binary", path.display().to_string()),
        Err(error) => Check::new(Level::Fail, "Core binary", error),
    }
}

fn check_bind(bind: &str) -> Check {
    match bind.parse::<SocketAddr>() {
        Ok(_) => Check::new(Level::Pass, "HTTP bind", bind),
        Err(error) => Check::new(Level::Fail, "HTTP bind", format!("{bind}: {error}")),
    }
}

fn check_semantic(settings: &Settings) -> Check {
    if !settings.semantic.enabled {
        return Check::new(Level::Skip, "Semantic model", "disabled");
    }
    let model = settings.semantic.model_dir.join("model.safetensors");
    if !model.exists() {
        return Check::new(
            Level::Warn,
            "Semantic model",
            format!("not installed at {}", model.display()),
        );
    }
    if !settings.semantic.index_dir.is_dir() {
        return Check::new(
            Level::Warn,
            "Semantic model",
            format!(
                "index directory missing: {}",
                settings.semantic.index_dir.display()
            ),
        );
    }
    Check::new(Level::Pass, "Semantic model", model.display().to_string())
}

fn canonical_vault(path: &Path, read_only: bool) -> Result<PathBuf> {
    #[cfg(not(unix))]
    let _ = read_only;
    let canonical = fs::canonicalize(path)
        .with_context(|| format!("vault path does not exist: {}", path.display()))?;
    let metadata = fs::metadata(&canonical)
        .with_context(|| format!("inspect vault {}", canonical.display()))?;
    if !metadata.is_dir() {
        bail!("vault path is not a directory: {}", canonical.display());
    }
    #[cfg(unix)]
    {
        let mode = metadata.permissions().mode();
        if mode & 0o400 == 0 {
            bail!(
                "vault is not readable by its owner: {}",
                canonical.display()
            );
        }
        if !read_only && mode & 0o200 == 0 {
            bail!(
                "vault is not writable by its owner: {}",
                canonical.display()
            );
        }
    }
    Ok(canonical)
}

fn owner_writable(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        metadata.permissions().mode() & 0o200 != 0
    }
    #[cfg(not(unix))]
    {
        !metadata.permissions().readonly()
    }
}

fn absolute_path(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn default_state_dir(config_path: &Path) -> PathBuf {
    if config_path.starts_with("/etc/vaultorium") {
        return PathBuf::from("/var/lib/vaultorium");
    }
    crate::cli::default_data_dir()
}

fn create_private_dir(path: &Path) -> Result<()> {
    if path.exists() {
        let metadata =
            fs::metadata(path).with_context(|| format!("inspect directory {}", path.display()))?;
        if !metadata.is_dir() {
            bail!("not a directory: {}", path.display());
        }
        return Ok(());
    }
    fs::create_dir_all(path).with_context(|| format!("create directory {}", path.display()))?;
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("set permissions on {}", path.display()))?;
    Ok(())
}

fn write_private(path: &Path, data: &[u8], force: bool) -> Result<()> {
    if path.exists() && !force {
        bail!("{} already exists; refusing to overwrite", path.display());
    }
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }

    if force {
        let tmp = path.with_file_name(format!(
            ".{}.tmp.{}",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("vaultorium"),
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options
            .open(&tmp)
            .with_context(|| format!("create temporary file {}", tmp.display()))?;
        file.write_all(data)
            .with_context(|| format!("write temporary file {}", tmp.display()))?;
        file.sync_all()
            .with_context(|| format!("flush temporary file {}", tmp.display()))?;
        drop(file);
        #[cfg(unix)]
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("set permissions on {}", tmp.display()))?;
        fs::rename(&tmp, path).with_context(|| format!("replace {}", path.display()))?;
    } else {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options
            .open(path)
            .with_context(|| format!("create {}", path.display()))?;
        file.write_all(data)
            .with_context(|| format!("write {}", path.display()))?;
        file.sync_all()
            .with_context(|| format!("flush {}", path.display()))?;
        #[cfg(unix)]
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("set permissions on {}", path.display()))?;
    }
    Ok(())
}

fn file_mode(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        fs::metadata(path)
            .ok()
            .map(|metadata| metadata.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn allowed_hosts(bind: &str, public_url: Option<&str>) -> Vec<String> {
    let mut hosts = vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
    ];
    if let Ok(address) = bind.parse::<SocketAddr>() {
        let port = address.port();
        for candidate in [
            address.ip().to_string(),
            format!("{}:{port}", address.ip()),
            format!("localhost:{port}"),
        ] {
            if !hosts.contains(&candidate) {
                hosts.push(candidate);
            }
        }
    }
    if let Some(url) = public_url
        && let Some((scheme, rest)) = url.split_once("://")
    {
        let authority = rest.split('/').next().unwrap_or(rest);
        let host = authority.split(':').next().unwrap_or(authority);
        if !host.is_empty() {
            if !hosts.iter().any(|existing| existing == host) {
                hosts.push(host.to_string());
            }
            let port = authority
                .rsplit_once(':')
                .and_then(|(_, port)| port.parse::<u16>().ok())
                .unwrap_or(if scheme.eq_ignore_ascii_case("https") {
                    443
                } else {
                    80
                });
            let host_port = format!("{host}:{port}");
            if !hosts.contains(&host_port) {
                hosts.push(host_port);
            }
        }
    }
    hosts
}

fn validate_public_url(value: &str) -> Result<()> {
    vaultorium_types::validate_public_url(value)
        .map_err(|error| anyhow::anyhow!("--public-url: {error}"))
}

fn random_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("entropy failure: {error}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn find_core_bin(settings: &Settings) -> Result<PathBuf, String> {
    if let Some(path) = &settings.server.core_bin {
        if path.is_file() {
            return Ok(path.clone());
        }
        return Err(format!("server.core_bin is missing: {}", path.display()));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let sibling = parent.join(format!("vaultorium-core{}", std::env::consts::EXE_SUFFIX));
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path) {
            let candidate =
                directory.join(format!("vaultorium-core{}", std::env::consts::EXE_SUFFIX));
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err("vaultorium-core not found next to vaultorium or on PATH; set server.core_bin".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_url_validation_rejects_hostless_values() {
        assert!(validate_public_url("https://memory.example.com").is_ok());
        assert!(validate_public_url("http://127.0.0.1:8787").is_ok());
        assert!(validate_public_url("memory.example.com").is_err());
        assert!(validate_public_url("https://").is_err());
        assert!(validate_public_url("https://memory.example.com/").is_err());
    }

    #[test]
    fn random_tokens_are_256_bit_and_distinct() {
        let first = random_token().unwrap();
        let second = random_token().unwrap();
        assert_ne!(first, second);
        assert_eq!(URL_SAFE_NO_PAD.decode(first).unwrap().len(), 32);
    }

    #[test]
    fn default_state_dir_uses_xdg_for_user_configs() {
        let path = default_state_dir(Path::new("/home/user/.config/vaultorium/config.toml"));
        assert!(path.ends_with("vaultorium"));
        assert!(!path.starts_with("/var/lib"));
    }
}
