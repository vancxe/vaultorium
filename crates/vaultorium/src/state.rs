use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

use rmcp::ErrorData as McpError;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Semaphore;
use tokio::time::timeout;
use vaultorium_types::{
    CORE_PROTOCOL_VERSION, CoreError, CoreRequest, CoreResponse, Settings, ops,
};

use crate::oauth::OAuthStore;

/// State shared by the HTTP and stdio transports.
pub struct AppState {
    pub settings: Arc<Settings>,
    pub config_path: PathBuf,
    pub core_bin: PathBuf,
    pub token: Option<Arc<str>>,
    pub started: Instant,
    /// Authenticated MCP requests handled by this router process.
    pub(crate) requests: AtomicU64,
    /// A warm semantic worker. It is a separate process; the router itself
    /// never loads the embedding model. The reaper kills it after the
    /// configured idle period.
    pub(crate) semantic: tokio::sync::Mutex<Option<SemanticWorker>>,
    /// In-memory OAuth clients, authorization codes, and tokens.
    pub(crate) oauth: tokio::sync::Mutex<OAuthStore>,
    /// Bound concurrent short-lived worker processes.
    pub(crate) workers: Arc<Semaphore>,
}

pub(crate) struct SemanticWorker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    last_used: Instant,
}

impl AppState {
    /// Spawn one short-lived core worker and return its JSON `data` payload.
    ///
    /// The router deliberately holds no vault index, embedding model, or file
    /// cache. That is what keeps the idle RSS tiny; the worker is allowed to be
    /// heavy for the duration of a single call.
    pub async fn dispatch(&self, op: &str, args: Value) -> Result<String, McpError> {
        if op == ops::SEMANTIC_SEARCH {
            return self.dispatch_semantic(args).await;
        }

        // Bound concurrent worker processes. Authenticated clients can still
        // queue work; this prevents a burst from turning into unbounded RAM
        // and CPU use on a small host.
        let _slot = self.workers.try_acquire().map_err(|_| {
            McpError::internal_error("vaultorium is busy; retry the tool call", None)
        })?;

        let request = CoreRequest {
            version: CORE_PROTOCOL_VERSION,
            op: op.to_string(),
            args,
        };
        let payload = serde_json::to_vec(&request).map_err(|error| {
            McpError::internal_error(
                "Could not serialize the worker request",
                Some(json!({ "error": error.to_string() })),
            )
        })?;

        let timeout_secs = match op {
            ops::REINDEX => self.settings.server.reindex_timeout_secs,
            _ => self.settings.server.request_timeout_secs,
        };

        let mut child = Command::new(&self.core_bin)
            .arg("--config")
            .arg(&self.config_path)
            .arg("core")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_remove(&self.settings.server.token_env)
            .env_remove("VAULTORIUM_OAUTH_PASSWORD")
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                eprintln!("vaultorium-core spawn failed: {error}");
                McpError::internal_error("Could not start the vault worker", None)
            })?;

        // Bound the whole exchange, including the request write, and read the
        // worker's pipes with a hard cap so one oversized answer cannot occupy
        // memory several times over before it is rejected.
        let output_limit = self.settings.server.max_output_bytes;
        let read_limit = output_limit.saturating_add(1) as u64;
        let stderr_limit = 64 * 1024u64;
        let stdin = child.stdin.take();
        let output = match timeout(Duration::from_secs(timeout_secs), async move {
            if let Some(mut stdin) = stdin {
                stdin.write_all(&payload).await?;
            }
            let stdout_pipe = child.stdout.take();
            let stderr_pipe = child.stderr.take();
            let read_stdout = async move {
                let mut buffer = Vec::new();
                if let Some(pipe) = stdout_pipe {
                    pipe.take(read_limit).read_to_end(&mut buffer).await?;
                }
                Ok::<_, std::io::Error>(buffer)
            };
            let read_stderr = async move {
                let mut buffer = Vec::new();
                if let Some(pipe) = stderr_pipe {
                    pipe.take(stderr_limit).read_to_end(&mut buffer).await?;
                }
                Ok::<_, std::io::Error>(buffer)
            };
            let (stdout, stderr) = tokio::join!(read_stdout, read_stderr);
            let (stdout, stderr) = (stdout?, stderr?);
            let oversized = stdout.len() > output_limit;
            if oversized {
                child.kill().await?;
            }
            let status = child.wait().await?;
            Ok::<_, std::io::Error>((status, stdout, stderr, oversized))
        })
        .await
        {
            Ok(Ok(output)) => output,
            Ok(Err(error)) => {
                return Err(McpError::internal_error(
                    "vaultorium-core failed",
                    Some(json!({ "error": error.to_string() })),
                ));
            }
            Err(_) => {
                return Err(McpError::internal_error(
                    format!("vaultorium-core timed out after {timeout_secs}s"),
                    Some(json!({ "op": op, "timeout_secs": timeout_secs })),
                ));
            }
        };

        trim_allocator();

        let (status, stdout_bytes, stderr_bytes, oversized) = output;
        let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
        drop(stdout_bytes);
        let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();
        drop(stderr_bytes);

        if oversized {
            return Err(McpError::internal_error(
                "vaultorium-core response exceeded the configured output limit",
                Some(json!({
                    "limit": output_limit,
                })),
            ));
        }

        if !status.success() {
            eprintln!(
                "vaultorium-core exited with {:?}: {}",
                status.code(),
                tail(&stderr, 4096)
            );
            return Err(McpError::internal_error(
                "The vault worker failed; check the server log",
                Some(json!({ "status": status.code() })),
            ));
        }

        let response: CoreResponse = serde_json::from_str(stdout.trim()).map_err(|error| {
            eprintln!("vaultorium-core returned invalid JSON: {error}");
            McpError::internal_error("The vault worker returned an invalid response", None)
        })?;

        if !response.ok {
            let error = response.error.unwrap_or(CoreError {
                code: "core_error".into(),
                message: "vaultorium-core returned an unknown error".into(),
                data: None,
            });
            drop(stdout);
            trim_allocator();
            return Err(self.core_error_to_mcp(error));
        }

        let data = response.data.unwrap_or(Value::Null);
        let text = serde_json::to_string(&data).map_err(|error| {
            McpError::internal_error(
                "Could not serialize the worker response",
                Some(json!({ "error": error.to_string() })),
            )
        })?;
        drop(stdout);
        trim_allocator();
        Ok(text)
    }

    async fn dispatch_semantic(&self, args: Value) -> Result<String, McpError> {
        let timeout_secs = self.settings.server.semantic_timeout_secs;
        let mut guard = self.semantic.lock().await;

        let exited = guard.as_mut().is_some_and(|worker| {
            worker
                .child
                .try_wait()
                .map(|status| status.is_some())
                .unwrap_or(true)
        });
        if exited {
            *guard = None;
        }
        if guard.is_none() {
            *guard = Some(self.spawn_semantic_worker().await?);
        }

        let worker = guard.as_mut().ok_or_else(|| {
            McpError::internal_error("semantic cache worker is unavailable", None)
        })?;
        worker.last_used = Instant::now();

        let request = CoreRequest {
            version: CORE_PROTOCOL_VERSION,
            op: ops::SEMANTIC_SEARCH.into(),
            args,
        };
        let payload = serde_json::to_vec(&request).map_err(|error| {
            McpError::internal_error(
                "Could not serialize the semantic request",
                Some(json!({ "error": error.to_string() })),
            )
        })?;

        let result = async {
            worker.stdin.write_all(&payload).await.map_err(|error| {
                McpError::internal_error(
                    "Could not write to the semantic cache worker",
                    Some(json!({ "error": error.to_string() })),
                )
            })?;
            worker.stdin.write_all(b"\n").await.map_err(|error| {
                McpError::internal_error(
                    "Could not terminate the semantic cache request",
                    Some(json!({ "error": error.to_string() })),
                )
            })?;
            worker.stdin.flush().await.map_err(|error| {
                McpError::internal_error(
                    "Could not flush the semantic cache request",
                    Some(json!({ "error": error.to_string() })),
                )
            })?;

            let mut line = String::new();
            let read = timeout(
                Duration::from_secs(timeout_secs),
                worker.stdout.read_line(&mut line),
            )
            .await
            .map_err(|_| {
                McpError::internal_error(
                    format!("semantic cache worker timed out after {timeout_secs}s"),
                    None,
                )
            })?
            .map_err(|error| {
                McpError::internal_error(
                    "Could not read from the semantic cache worker",
                    Some(json!({ "error": error.to_string() })),
                )
            })?;
            if read == 0 {
                return Err(McpError::internal_error(
                    "semantic cache worker closed unexpectedly",
                    None,
                ));
            }
            if line.len() > self.settings.server.max_output_bytes {
                return Err(McpError::internal_error(
                    "semantic cache response exceeded the configured output limit",
                    Some(json!({
                        "bytes": line.len(),
                        "limit": self.settings.server.max_output_bytes,
                    })),
                ));
            }
            self.parse_core_response(&line)
        }
        .await;

        if result.is_err() {
            *guard = None;
        }
        trim_allocator();
        result
    }

    async fn spawn_semantic_worker(&self) -> Result<SemanticWorker, McpError> {
        let mut child = Command::new(&self.core_bin)
            .arg("--config")
            .arg(&self.config_path)
            .arg("semantic-cache")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .env_remove(&self.settings.server.token_env)
            .env_remove("VAULTORIUM_OAUTH_PASSWORD")
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                McpError::internal_error(
                    "Could not start the semantic cache worker",
                    Some(json!({ "error": error.to_string() })),
                )
            })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| McpError::internal_error("semantic cache worker has no stdin", None))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| McpError::internal_error("semantic cache worker has no stdout", None))?;
        Ok(SemanticWorker {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            last_used: Instant::now(),
        })
    }

    /// Kill the semantic worker after the configured idle period. The router
    /// then returns to its tiny baseline; the next semantic call pays a cold
    /// model load.
    pub(crate) async fn reap_semantic(&self) {
        let idle = self.settings.semantic.cache_idle_seconds;
        if idle == 0 {
            return;
        }
        let mut guard = self.semantic.lock().await;
        let should_reap = guard
            .as_ref()
            .is_some_and(|worker| worker.last_used.elapsed() >= Duration::from_secs(idle));
        if should_reap && let Some(mut worker) = guard.take() {
            let _ = worker.child.kill().await;
            let _ = worker.child.wait().await;
        }
    }
}

impl AppState {
    fn parse_core_response(&self, stdout: &str) -> Result<String, McpError> {
        let response: CoreResponse = serde_json::from_str(stdout.trim()).map_err(|error| {
            // Never return worker stdout to the client: it can contain note
            // content, host paths, or partial secrets. The server log keeps a
            // bounded tail for diagnosis.
            eprintln!(
                "semantic worker returned invalid JSON: {error}: {}",
                tail(stdout, 4096)
            );
            McpError::internal_error("The worker returned an invalid response", None)
        })?;
        if !response.ok {
            let error = response.error.unwrap_or(CoreError {
                code: "core_error".into(),
                message: "The worker returned an unknown error".into(),
                data: None,
            });
            return Err(self.core_error_to_mcp(error));
        }
        let data = response.data.unwrap_or(Value::Null);
        serde_json::to_string(&data).map_err(|error| {
            McpError::internal_error(
                "Could not serialize the worker response",
                Some(json!({ "error": error.to_string() })),
            )
        })
    }

    fn core_error_to_mcp(&self, error: CoreError) -> McpError {
        let CoreError {
            code,
            message,
            data,
        } = error;
        let message = self.redact(message);
        let data = data.map(|mut value| {
            self.redact_value(&mut value);
            value
        });
        match code.as_str() {
            "invalid_params" | "not_found" | "read_only" | "conflict" | "unsupported" => {
                McpError::invalid_params(message, data)
            }
            _ => McpError::internal_error(message, data),
        }
    }

    /// Replace host-specific paths in error text. Tool errors must describe the
    /// vault-relative problem, not the location of the vault on this machine.
    fn redact(&self, text: String) -> String {
        let mut replacements: Vec<(String, &'static str)> = Vec::new();
        if let Ok(home) = std::env::var("HOME")
            && home.len() > 1
        {
            replacements.push((home, "<home>"));
        }
        for vault in &self.settings.vaults {
            let raw = vault.path.display().to_string();
            if raw.len() > 1 {
                replacements.push((raw, "<vault>"));
            }
            if let Ok(canonical) = std::fs::canonicalize(&vault.path) {
                let canonical = canonical.display().to_string();
                if canonical.len() > 1 {
                    replacements.push((canonical, "<vault>"));
                }
            }
        }
        for (path, label) in [
            (&self.config_path, "<config>"),
            (&self.core_bin, "<core>"),
            (&self.settings.semantic.model_dir, "<models>"),
            (&self.settings.semantic.index_dir, "<index>"),
        ] {
            let raw = path.display().to_string();
            if raw.len() > 1 {
                replacements.push((raw, label));
            }
        }
        // Longest first so a vault inside the home directory is not partially
        // rewritten into `<home>/...`.
        replacements.sort_by_key(|left| std::cmp::Reverse(left.0.len()));
        let mut out = text;
        for (needle, label) in replacements {
            if out.contains(&needle) {
                out = out.replace(&needle, label);
            }
        }
        out
    }

    fn redact_value(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.redact(std::mem::take(text)),
            Value::Array(items) => {
                for item in items {
                    self.redact_value(item);
                }
            }
            Value::Object(map) => {
                for item in map.values_mut() {
                    self.redact_value(item);
                }
            }
            _ => {}
        }
    }
}

fn tail(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let mut out = String::from("...");
    out.extend(text.chars().skip(count - max_chars));
    out
}

#[cfg(target_os = "linux")]
pub(crate) fn trim_allocator() {
    // glibc keeps freed arenas. The router is long-lived and intentionally
    // small; trim after a large worker response instead of carrying the arena
    // into the idle RSS measurement.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn trim_allocator() {}

#[cfg(all(test, unix))]
mod worker_lifecycle_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use tempfile::TempDir;

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
        path
    }

    fn state_for(dir: &Path, core_bin: PathBuf, timeout_secs: u64) -> AppState {
        let vault = dir.join("vault");
        fs::create_dir_all(&vault).unwrap();
        let config_path = dir.join("config.toml");
        let toml = format!(
            "[server]\nbind = \"127.0.0.1:8787\"\nrequest_timeout_secs = {timeout_secs}\n\n[memory]\nenabled = true\n\n[[vaults]]\nalias = \"notes\"\npath = \"{}\"\n",
            vault.display()
        );
        fs::write(&config_path, &toml).unwrap();
        let settings = Arc::new(Settings::parse(&toml).unwrap());
        AppState {
            settings,
            config_path,
            core_bin,
            token: None,
            started: Instant::now(),
            requests: AtomicU64::new(0),
            semantic: tokio::sync::Mutex::new(None),
            oauth: tokio::sync::Mutex::new(OAuthStore::default()),
            workers: Arc::new(Semaphore::new(1)),
        }
    }

    #[tokio::test]
    async fn missing_worker_binary_is_reported() {
        let dir = TempDir::new().unwrap();
        let state = state_for(dir.path(), dir.path().join("missing-core"), 5);
        let error = state
            .dispatch("memory_status", json!({}))
            .await
            .unwrap_err();
        assert!(error.message.contains("Could not start"), "{error:?}");
    }

    #[tokio::test]
    async fn worker_timeout_is_reported() {
        let dir = TempDir::new().unwrap();
        let core = script(dir.path(), "slow-core", "sleep 5");
        let state = state_for(dir.path(), core, 1);
        let started = Instant::now();
        let error = state
            .dispatch("memory_status", json!({}))
            .await
            .unwrap_err();
        assert!(error.message.contains("timed out"), "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[tokio::test]
    async fn worker_crash_is_reported_and_the_next_call_recovers() {
        let dir = TempDir::new().unwrap();
        let failing = script(dir.path(), "fail-core", "exit 7");
        let mut state = state_for(dir.path(), failing, 5);
        let error = state
            .dispatch("memory_status", json!({}))
            .await
            .unwrap_err();
        assert!(error.message.contains("failed"), "{error:?}");

        state.core_bin = script(
            dir.path(),
            "ok-core",
            "printf '%s' '{\"ok\":true,\"data\":{\"value\":1}}'",
        );
        let data = state.dispatch("memory_status", json!({})).await.unwrap();
        assert!(data.contains("\"value\":1"), "{data}");
    }

    #[tokio::test]
    async fn worker_stdout_and_stderr_are_not_returned() {
        let dir = TempDir::new().unwrap();
        let bad_json = script(
            dir.path(),
            "bad-json-core",
            "printf '%s' '/tmp/host-only-secret'; exit 0",
        );
        let state = state_for(dir.path(), bad_json, 5);
        let error = state
            .dispatch("memory_status", json!({}))
            .await
            .unwrap_err();
        assert!(!error.message.contains("host-only-secret"), "{error:?}");
        assert!(!format!("{error:?}").contains("/tmp/host-only-secret"));

        let noisy = script(
            dir.path(),
            "noisy-core",
            "printf '%s' '/tmp/stderr-only-secret' >&2; exit 7",
        );
        let state = state_for(dir.path(), noisy, 5);
        let error = state
            .dispatch("memory_status", json!({}))
            .await
            .unwrap_err();
        assert!(!error.message.contains("stderr-only-secret"), "{error:?}");
        assert!(!format!("{error:?}").contains("stderr-only-secret"));
    }

    #[tokio::test]
    async fn worker_error_messages_redact_the_vault_path() {
        let dir = TempDir::new().unwrap();
        let vault = dir.path().join("vault");
        let message = format!("cannot read {}/private.md", vault.display());
        let body = format!(
            "printf '%s' '{{\"ok\":false,\"error\":{{\"code\":\"invalid_params\",\"message\":\"{}\"}}}}'",
            message.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let core = script(dir.path(), "redact-core", &body);
        let state = state_for(dir.path(), core, 5);
        let error = state
            .dispatch("memory_status", json!({}))
            .await
            .unwrap_err();
        assert!(error.message.contains("<vault>"), "{error:?}");
        assert!(
            !error.message.contains(&vault.display().to_string()),
            "{error:?}"
        );
    }
    #[tokio::test]
    async fn worker_errors_redact_the_semantic_model_and_index_directories() {
        let dir = TempDir::new().unwrap();
        let model = dir.path().join("models/potion");
        let index = dir.path().join("index");
        let message = format!(
            "Model file missing: {}/model.safetensors; index not found at {}/a.idx",
            model.display(),
            index.display()
        );
        let body = format!(
            "printf '%s' '{{\"ok\":false,\"error\":{{\"code\":\"internal\",\"message\":\"{}\"}}}}'",
            message.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let core = script(dir.path(), "redact-semantic-core", &body);
        let mut state = state_for(dir.path(), core, 5);
        let mut settings = (*state.settings).clone();
        settings.semantic.model_dir = model.clone();
        settings.semantic.index_dir = index.clone();
        state.settings = Arc::new(settings);
        let error = state
            .dispatch("memory_status", json!({}))
            .await
            .unwrap_err();
        assert!(error.message.contains("<models>"), "{error:?}");
        assert!(error.message.contains("<index>"), "{error:?}");
        assert!(
            !error.message.contains(&model.display().to_string()),
            "{error:?}"
        );
        assert!(
            !error.message.contains(&index.display().to_string()),
            "{error:?}"
        );
    }
}
