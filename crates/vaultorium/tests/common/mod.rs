//! Shared stdio MCP client for the transport-level tests.
//!
//! Each integration test binary compiles this module separately, so items that
//! only one test uses are still marked as dead code in the others.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{Value, json};

pub struct Mcp {
    child: Child,
    stdin: std::process::ChildStdin,
    lines: Receiver<String>,
}

impl Mcp {
    pub fn start(config: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_vaultorium"))
            .arg("--config")
            .arg(config)
            .arg("stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn vaultorium stdio");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) if !line.trim().is_empty() => {
                        if sender.send(line).is_err() {
                            break;
                        }
                    }
                    _ => break,
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
        }
    }

    /// Initialize the session and send the initialized notification.
    pub fn initialize(&mut self) -> Value {
        let init = self.request(
            1,
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "vaultorium-test", "version": "1" }
            }),
        );
        assert!(init.get("result").is_some(), "initialize: {init}");
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        init
    }

    pub fn send(&mut self, value: Value) {
        writeln!(self.stdin, "{value}").expect("write request");
        self.stdin.flush().expect("flush request");
    }

    pub fn response(&mut self, id: u64) -> Value {
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(30))
                .unwrap_or_else(|_| panic!("no MCP response for id {id}"));
            let value: Value = serde_json::from_str(&line).expect("JSON response");
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                return value;
            }
        }
    }

    pub fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));
        self.response(id)
    }

    /// Call a tool and return its parsed JSON payload, failing on any error.
    pub fn tool(&mut self, id: u64, name: &str, arguments: Value) -> Value {
        let response = self.raw_tool(id, name, arguments);
        assert!(
            response.get("error").is_none(),
            "tool {name} failed: {response}"
        );
        let result = &response["result"];
        assert_ne!(
            result.get("isError").and_then(Value::as_bool),
            Some(true),
            "tool {name} returned isError: {result}"
        );
        let text = result["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("tool {name} returned no text: {result}"));
        serde_json::from_str(text)
            .unwrap_or_else(|error| panic!("tool {name} returned non-JSON text: {error}: {text}"))
    }

    /// Call a tool and return the raw JSON-RPC response without asserting success.
    pub fn raw_tool(&mut self, id: u64, name: &str, arguments: Value) -> Value {
        self.request(
            id,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    pub fn tool_names(&mut self, id: u64) -> Vec<String> {
        let listed = self.request(id, "tools/list", json!({}));
        listed["result"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("tools/list returned no tools: {listed}"))
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_string))
            .collect()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn core_binary() -> PathBuf {
    let name = if cfg!(windows) {
        "vaultorium-core.exe"
    } else {
        "vaultorium-core"
    };
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let exe = std::env::current_exe().expect("test exe");
    let mut directory = exe.parent();
    while let Some(dir) = directory {
        if dir.file_name().and_then(|name| name.to_str()) == Some("target") {
            let candidate = dir.join(profile).join(name);
            if candidate.is_file() {
                return candidate;
            }
            let candidate = dir.join(name);
            if candidate.is_file() {
                return candidate;
            }
        }
        directory = dir.parent();
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest.parent().and_then(|path| path.parent()).unwrap();
    let candidate = workspace.join("target").join(profile).join(name);
    if candidate.is_file() {
        return candidate;
    }
    panic!(
        "vaultorium-core binary not found at {}; run cargo build -p vaultorium-core",
        candidate.display()
    );
}

/// Write a config that points at `vault` with no authentication and the local core binary.
pub fn write_config(root: &Path, vault: &Path) -> PathBuf {
    let config = root.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[server]\nallow_no_auth = true\ncore_bin = \"{}\"\nallowed_hosts = [\"127.0.0.1\", \"localhost\"]\n\n[memory]\nstore_dir = \".vaultorium/memories\"\n\n[[vaults]]\nalias = \"test\"\npath = \"{}\"\n",
            core_binary().display().to_string().replace('\\', "\\\\"),
            vault.display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();
    config
}
