//! Client integration: the tool surface listing and ready-to-paste client
//! configuration, so nobody has to hand-write JSON to connect an editor.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use vaultorium_types::{Settings, TOOL_COUNT, TOOLS};

use super::Ui;

const SERVER_NAME: &str = "vaultorium";

/// Print the MCP surface this build serves.
pub fn tools(json_output: bool) -> Result<()> {
    if json_output {
        let tools: Vec<Value> = TOOLS
            .iter()
            .map(|name| json!({"name": name, "group": group_of(name)}))
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({"count": TOOL_COUNT, "tools": tools}))?
        );
        return Ok(());
    }

    println!("Vaultorium MCP tool surface: {TOOL_COUNT} tools");
    for (group, label) in [("vault", "Vault"), ("memory", "Memory")] {
        let names: Vec<&str> = TOOLS
            .iter()
            .copied()
            .filter(|name| group_of(name) == group)
            .collect();
        if names.is_empty() {
            continue;
        }
        println!();
        println!("{label} ({})", names.len());
        for name in names {
            println!("  {name}");
        }
    }
    Ok(())
}

/// Print or install the client configuration for `client`.
pub fn connect(
    settings: &Settings,
    config: &Path,
    client: &str,
    write: bool,
    ui: &Ui,
) -> Result<()> {
    match client {
        "claude-desktop" => {
            let fragment = json!({"mcpServers": {SERVER_NAME: stdio_server(config)?}});
            if write {
                let path = claude_desktop_config()?;
                merge_into(&path, &fragment)?;
                ui.success(&format!(
                    "wrote {}\nrestart Claude Desktop to pick it up",
                    path.display()
                ));
            } else {
                println!("{}", serde_json::to_string_pretty(&fragment)?);
            }
        }
        "chatgpt" => {
            if write {
                bail!("--write is only available for claude-desktop");
            }
            print_remote(settings, &mut std::io::stdout())?;
        }
        "generic" => {
            if write {
                bail!("--write is only available for claude-desktop");
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&stdio_fragment(config)?)?
            );
            print_remote(settings, &mut std::io::stdout())?;
        }
        other => bail!("unknown client {other}; expected claude-desktop, chatgpt, or generic"),
    }
    Ok(())
}

fn group_of(name: &str) -> &'static str {
    if name.starts_with("memory_") {
        "memory"
    } else {
        "vault"
    }
}

fn stdio_fragment(config: &Path) -> Result<Value> {
    Ok(json!({"mcpServers": {SERVER_NAME: stdio_server(config)?}}))
}

fn stdio_server(config: &Path) -> Result<Value> {
    let exe = std::env::current_exe().context("locate the vaultorium executable")?;
    Ok(json!({
        "command": exe.display().to_string(),
        "args": ["--config", config.display().to_string(), "stdio"],
    }))
}

fn print_remote(settings: &Settings, out: &mut impl std::io::Write) -> Result<()> {
    match settings.server.public_url.as_deref() {
        Some(base) => {
            writeln!(out)?;
            writeln!(out, "ChatGPT or any remote MCP client")?;
            writeln!(out, "  URL: {base}/mcp")?;
            writeln!(out, "  Authentication: OAuth")?;
        }
        None => {
            writeln!(out)?;
            writeln!(out, "Remote clients need an HTTPS origin first.")?;
            writeln!(
                out,
                "Set server.public_url in the config to the tunnel origin (see docs/tunnels.md),"
            )?;
            writeln!(out, "then rerun this command.")?;
        }
    }
    Ok(())
}

/// Where Claude Desktop keeps its MCP configuration on this platform.
fn claude_desktop_config() -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = home_dir()?;
        Ok(home
            .join("Library")
            .join("Application Support")
            .join("Claude")
            .join("claude_desktop_config.json"))
    }
    #[cfg(target_os = "windows")]
    {
        match std::env::var_os("APPDATA") {
            Some(appdata) => Ok(PathBuf::from(appdata)
                .join("Claude")
                .join("claude_desktop_config.json")),
            None => bail!("APPDATA is not set; cannot locate Claude Desktop"),
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let base = match std::env::var_os("XDG_CONFIG_HOME") {
            Some(path) if !path.is_empty() => PathBuf::from(path),
            _ => home_dir()?.join(".config"),
        };
        Ok(base.join("Claude").join("claude_desktop_config.json"))
    }
}

#[cfg(any(target_os = "macos", all(unix, not(target_os = "macos"))))]
fn home_dir() -> Result<PathBuf> {
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => Ok(PathBuf::from(home)),
        _ => bail!("HOME is not set; cannot locate Claude Desktop"),
    }
}

/// Merge our server entry into an existing Claude Desktop config, keeping every
/// other server and top-level key. Invalid JSON is never overwritten.
fn merge_into(path: &Path, fragment: &Value) -> Result<()> {
    let mut root = match fs::read_to_string(path) {
        Ok(text) if !text.trim().is_empty() => {
            let value: Value =
                serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
            match value {
                Value::Object(map) => map,
                _ => bail!(
                    "refusing to edit {}: the top level is not a JSON object",
                    path.display()
                ),
            }
        }
        Ok(_) => Map::new(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Map::new(),
        Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
    };

    let servers = root
        .entry("mcpServers")
        .or_insert_with(|| Value::Object(Map::new()));
    let servers = servers.as_object_mut().ok_or_else(|| {
        anyhow::anyhow!(
            "refusing to edit {}: mcpServers is not a JSON object",
            path.display()
        )
    })?;
    let entry = fragment["mcpServers"]
        .as_object()
        .context("internal error: malformed client fragment")?;
    for (name, server) in entry {
        servers.insert(name.clone(), server.clone());
    }

    let mut text = serde_json::to_string_pretty(&Value::Object(root))?;
    text.push('\n');
    write_atomic(path, &text)
}

#[cfg(unix)]
fn write_atomic(path: &Path, text: &str) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt;

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    let temp = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("claude_desktop_config.json"),
        std::process::id()
    ));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    options.mode(0o600);
    let mut file = options
        .open(&temp)
        .with_context(|| format!("create {}", temp.display()))?;
    if let Err(error) = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
    {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("write {}", temp.display()));
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("replace {}", path.display()));
    }
    Ok(())
}

#[cfg(not(unix))]
fn write_atomic(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    fs::write(path, text).with_context(|| format!("write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[cfg(unix)]
    #[test]
    fn write_atomic_keeps_the_config_private() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        let path = dir.path().join("claude_desktop_config.json");
        fs::write(&path, "{\"mcpServers\":{}}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        write_atomic(&path, "{\"mcpServers\":{\"a\":{}}}").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the config holds other servers' secrets");
    }

    #[test]
    fn merge_preserves_other_servers_and_top_level_keys() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("claude_desktop_config.json");
        fs::write(
            &path,
            r#"{
  "theme": "dark",
  "mcpServers": {
    "other": { "command": "/bin/other" }
  }
}"#,
        )
        .expect("seed config");
        let fragment = json!({"mcpServers": {"vaultorium": {"command": "/bin/vaultorium", "args": ["stdio"]}}});
        merge_into(&path, &fragment).expect("merge");
        let merged: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(merged["theme"], "dark");
        assert_eq!(merged["mcpServers"]["other"]["command"], "/bin/other");
        assert_eq!(
            merged["mcpServers"]["vaultorium"]["command"],
            "/bin/vaultorium"
        );
    }

    #[test]
    fn merge_creates_the_file_and_refuses_broken_json() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("nested").join("claude_desktop_config.json");
        let fragment = json!({"mcpServers": {"vaultorium": {"command": "v"}}});
        merge_into(&path, &fragment).expect("create");
        let created: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(created["mcpServers"]["vaultorium"]["command"], "v");

        let broken = dir.path().join("broken.json");
        fs::write(&broken, "{ not json").unwrap();
        let error = merge_into(&broken, &fragment).expect_err("must refuse");
        assert!(error.to_string().contains("parse"), "{error}");
        assert_eq!(fs::read_to_string(&broken).unwrap(), "{ not json");
    }

    #[test]
    fn tool_groups_cover_the_whole_surface() {
        let memory = TOOLS
            .iter()
            .filter(|name| group_of(name) == "memory")
            .count();
        let vault = TOOLS
            .iter()
            .filter(|name| group_of(name) == "vault")
            .count();
        assert_eq!(memory + vault, TOOL_COUNT);
        assert!(memory > 0 && vault > 0);
    }
}
