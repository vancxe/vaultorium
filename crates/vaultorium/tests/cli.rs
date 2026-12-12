use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine as _;
use tempfile::{TempDir, tempdir};
use vaultorium_types::Settings;

mod common;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_vaultorium")
}

fn paths() -> (TempDir, PathBuf, PathBuf, PathBuf) {
    let tmp = tempdir().expect("tempdir");
    let config = tmp.path().join("config.toml");
    let vault = tmp.path().join("vault");
    let state = tmp.path().join("state");
    fs::create_dir(&vault).expect("vault");
    (tmp, config, vault, state)
}

fn init_command(config: &Path, vault: &Path, state: &Path) -> Command {
    let mut command = Command::new(binary());
    command
        .arg("--config")
        .arg(config)
        .arg("init")
        .arg("--vault")
        .arg(vault)
        .arg("--state-dir")
        .arg(state)
        .arg("--core-bin")
        .arg("/bin/true");
    command
}

fn output_text(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn assert_ok(output: &std::process::Output, operation: &str) {
    assert!(
        output.status.success(),
        "{operation} failed:\n{}",
        output_text(output)
    );
}

fn read_settings(config: &Path) -> Settings {
    let text = fs::read_to_string(config).expect("read config");
    let settings = Settings::parse(&text).expect("parse config");
    settings.validate().expect("validate config");
    settings
}

#[test]
fn status_json_reports_no_live_process_for_a_disposable_config() {
    let (_tmp, config, vault, state) = paths();
    let mut init = init_command(&config, &vault, &state);
    init.arg("--bind").arg("127.0.0.1:0");
    assert_ok(&init.output().expect("run init"), "init");
    let output = Command::new(binary())
        .arg("--config")
        .arg(&config)
        .arg("--plain")
        .arg("status")
        .arg("--json")
        .output()
        .expect("run status");
    assert_ok(&output, "status");
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).expect("status JSON");
    assert_eq!(status["running"], false);
    assert!(status["pid"].is_null());
    assert!(status["config"].as_str().unwrap().ends_with("config.toml"));
}

#[cfg(unix)]
#[test]
fn init_creates_private_config_and_256_bit_token() {
    let (_tmp, config, vault, state) = paths();
    let output = init_command(&config, &vault, &state)
        .output()
        .expect("run init");
    assert_ok(&output, "init");

    let settings = read_settings(&config);
    let token_path = settings.server.token_file.expect("token_file");
    let token = fs::read_to_string(&token_path).expect("read token");
    let token = token.trim();
    assert_eq!(
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(token)
            .expect("decode token")
            .len(),
        32,
        "token must be 256-bit"
    );
    assert_eq!(
        fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&token_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(settings.vaults[0].alias, "notes");
    assert_eq!(
        settings.vaults[0].path,
        fs::canonicalize(&vault).expect("canonical vault")
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains(token));
}

#[test]
fn init_refuses_to_overwrite_existing_config_and_token() {
    let (_tmp, config, vault, state) = paths();
    assert_ok(
        &init_command(&config, &vault, &state)
            .output()
            .expect("first init"),
        "first init",
    );
    let config_before = fs::read(&config).expect("config");
    let token_path = config.parent().unwrap().join("token");
    let token_before = fs::read(&token_path).expect("token");

    let second = init_command(&config, &vault, &state)
        .output()
        .expect("second init");
    assert!(!second.status.success(), "second init must fail");
    assert!(output_text(&second).contains("already exists"));
    assert_eq!(fs::read(&config).unwrap(), config_before);
    assert_eq!(fs::read(&token_path).unwrap(), token_before);
}

#[test]
fn init_force_replaces_an_existing_installation() {
    let (_tmp, config, vault, state) = paths();
    assert_ok(
        &init_command(&config, &vault, &state)
            .output()
            .expect("first init"),
        "first init",
    );
    let output = init_command(&config, &vault, &state)
        .arg("--force")
        .output()
        .expect("forced init");
    assert_ok(&output, "forced init");
    read_settings(&config);
}

#[test]
fn init_rejects_missing_vault_without_creating_config() {
    let (_tmp, config, _vault, state) = paths();
    let missing = config.parent().unwrap().join("does-not-exist");
    let output = init_command(&config, &missing, &state)
        .output()
        .expect("run init");
    assert!(!output.status.success());
    assert!(!config.exists(), "config must not be created");
}

#[cfg(unix)]
#[test]
fn init_rejects_non_writable_vault() {
    let (_tmp, config, vault, state) = paths();
    fs::set_permissions(&vault, fs::Permissions::from_mode(0o555)).expect("chmod vault");
    let output = init_command(&config, &vault, &state)
        .output()
        .expect("run init");
    fs::set_permissions(&vault, fs::Permissions::from_mode(0o755)).expect("restore vault");
    assert!(!output.status.success());
    assert!(output_text(&output).contains("not writable"));
    assert!(!config.exists());
}

#[test]
fn init_handles_spaces_and_unicode_in_vault_paths() {
    let tmp = tempdir().expect("tempdir");
    let config = tmp.path().join("config.toml");
    let vault = tmp.path().join("vault with space ünïcode");
    let state = tmp.path().join("state");
    fs::create_dir(&vault).expect("vault");
    let output = init_command(&config, &vault, &state)
        .output()
        .expect("run init");
    assert_ok(&output, "init with unicode path");
    let settings = read_settings(&config);
    assert_eq!(settings.vaults[0].path, fs::canonicalize(&vault).unwrap());
}

#[test]
fn init_refuses_an_existing_token_even_without_config() {
    let tmp = tempdir().expect("tempdir");
    let config = tmp.path().join("config.toml");
    let vault = tmp.path().join("vault");
    let state = tmp.path().join("state");
    fs::create_dir(&vault).expect("vault");
    let token_path = tmp.path().join("token");
    fs::write(&token_path, "existing-token\n").expect("token");
    let output = init_command(&config, &vault, &state)
        .output()
        .expect("run init");
    assert!(!output.status.success());
    assert_eq!(
        fs::read_to_string(&token_path).expect("token"),
        "existing-token\n"
    );
    assert!(!config.exists());
}

#[test]
fn doctor_passes_a_fresh_installation() {
    let (_tmp, config, vault, state) = paths();
    assert_ok(
        &init_command(&config, &vault, &state)
            .output()
            .expect("init"),
        "init",
    );
    let output = Command::new(binary())
        .arg("--config")
        .arg(&config)
        .arg("doctor")
        .output()
        .expect("doctor");
    assert_ok(&output, "doctor");
    let text = output_text(&output);
    assert!(text.contains("[PASS] Configuration"));
    assert!(text.contains("[PASS] Token permissions"));
    assert!(text.contains("[PASS] Vault access"));
    assert!(text.contains("[PASS] Core binary"));
    assert!(text.contains("[PASS] HTTP bind"));
    assert!(text.contains("[SKIP] Semantic model"));
    assert!(text.contains("Result: PASS"));
}

#[test]
fn doctor_warns_when_semantic_model_is_missing() {
    let (_tmp, config, vault, state) = paths();
    assert_ok(
        &init_command(&config, &vault, &state)
            .arg("--semantic")
            .output()
            .expect("init"),
        "init",
    );
    let output = Command::new(binary())
        .arg("--config")
        .arg(&config)
        .arg("doctor")
        .output()
        .expect("doctor");
    assert_ok(&output, "doctor");
    let text = output_text(&output);
    assert!(text.contains("[WARN] Semantic model"));
    assert!(text.contains("PASS WITH WARNINGS"));
}

#[cfg(unix)]
#[test]
fn doctor_fails_on_open_token_permissions() {
    let (_tmp, config, vault, state) = paths();
    assert_ok(
        &init_command(&config, &vault, &state)
            .output()
            .expect("init"),
        "init",
    );
    let token_path = config.parent().unwrap().join("token");
    fs::set_permissions(&token_path, fs::Permissions::from_mode(0o644)).expect("chmod token");
    let output = Command::new(binary())
        .arg("--config")
        .arg(&config)
        .arg("doctor")
        .output()
        .expect("doctor");
    assert!(!output.status.success());
    assert!(output_text(&output).contains("[FAIL] Token permissions"));
}

#[test]
fn doctor_fails_on_invalid_config() {
    let tmp = tempdir().expect("tempdir");
    let config = tmp.path().join("config.toml");
    fs::write(&config, "not = [valid").expect("write config");
    let output = Command::new(binary())
        .arg("--config")
        .arg(&config)
        .arg("doctor")
        .output()
        .expect("doctor");
    assert!(!output.status.success());
    assert!(output_text(&output).contains("[FAIL] Configuration"));
}

#[test]
fn init_rejects_invalid_bind_and_public_url() {
    let (_tmp, config, vault, state) = paths();
    let bad_bind = init_command(&config, &vault, &state)
        .arg("--bind")
        .arg("not-an-address")
        .output()
        .expect("init");
    assert!(!bad_bind.status.success());

    let bad_url = init_command(&config, &vault, &state)
        .arg("--public-url")
        .arg("memory.example.com")
        .output()
        .expect("init");
    assert!(!bad_url.status.success());
    assert!(!config.exists());
}

#[test]
fn tools_lists_the_surface_this_build_serves() {
    let output = Command::new(binary())
        .arg("tools")
        .output()
        .expect("run tools");
    assert_ok(&output, "tools");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains(&format!("{} tools", vaultorium_types::TOOL_COUNT)),
        "{text}"
    );
    assert!(text.contains("list_vaults"), "{text}");
    assert!(text.contains("memory_search"), "{text}");

    let output = Command::new(binary())
        .arg("tools")
        .arg("--json")
        .output()
        .expect("run tools --json");
    assert_ok(&output, "tools --json");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("tools JSON");
    assert_eq!(value["count"], vaultorium_types::TOOL_COUNT);
    assert_eq!(
        value["tools"].as_array().expect("tools array").len(),
        vaultorium_types::TOOL_COUNT
    );
}

#[test]
fn connect_prints_a_stdio_entry_for_the_config() {
    let (_tmp, config, vault, state) = paths();
    assert_ok(
        &init_command(&config, &vault, &state)
            .output()
            .expect("run init"),
        "init",
    );
    let output = Command::new(binary())
        .arg("--config")
        .arg(&config)
        .arg("connect")
        .arg("claude-desktop")
        .output()
        .expect("run connect");
    assert_ok(&output, "connect");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("connect JSON");
    let server = &value["mcpServers"]["vaultorium"];
    assert_eq!(server["args"][0], "--config");
    assert_eq!(server["args"][1], config.display().to_string());
    assert_eq!(server["args"][2], "stdio");
    assert!(
        server["command"]
            .as_str()
            .expect("command")
            .contains("vaultorium"),
        "{server}"
    );
}

#[cfg(unix)]
#[test]
fn connect_write_merges_into_the_desktop_config() {
    let (tmp, config, vault, state) = paths();
    assert_ok(
        &init_command(&config, &vault, &state)
            .output()
            .expect("run init"),
        "init",
    );
    let xdg = tmp.path().join("xdg");
    let desktop = xdg.join("Claude").join("claude_desktop_config.json");
    fs::create_dir_all(desktop.parent().unwrap()).expect("desktop dir");
    fs::write(
        &desktop,
        r#"{"theme":"dark","mcpServers":{"other":{"command":"/bin/other"}}}"#,
    )
    .expect("seed desktop config");

    let output = Command::new(binary())
        .env("XDG_CONFIG_HOME", &xdg)
        .env("HOME", tmp.path())
        .arg("--config")
        .arg(&config)
        .arg("connect")
        .arg("claude-desktop")
        .arg("--write")
        .output()
        .expect("run connect --write");
    assert_ok(&output, "connect --write");

    let merged: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&desktop).expect("read")).expect("merged JSON");
    assert_eq!(merged["theme"], "dark");
    assert_eq!(merged["mcpServers"]["other"]["command"], "/bin/other");
    assert_eq!(merged["mcpServers"]["vaultorium"]["args"][2], "stdio");
}

#[test]
fn memory_runs_through_the_worker() {
    let (_tmp, config, vault, state) = paths();
    let core = common::core_binary();
    let output = Command::new(binary())
        .arg("--config")
        .arg(&config)
        .arg("init")
        .arg("--vault")
        .arg(&vault)
        .arg("--state-dir")
        .arg(&state)
        .arg("--core-bin")
        .arg(&core)
        .output()
        .expect("run init");
    assert_ok(&output, "init");

    let output = Command::new(binary())
        .arg("--config")
        .arg(&config)
        .arg("--plain")
        .arg("memory")
        .arg("status")
        .output()
        .expect("run memory status");
    assert_ok(&output, "memory status");
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("memory status JSON");
    assert!(value.is_object(), "{value}");
}
