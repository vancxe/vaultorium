//! Transport-level tests for the HTTP surface: authentication, host guarding,
//! security headers, and the unauthenticated health endpoint.
//!
//! The router is a binary, so the test starts it exactly as an operator would
//! (`vaultorium serve`) on an ephemeral loopback port and speaks HTTP/1.1 over
//! a raw socket. No HTTP client dependency is needed for four requests.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Router {
    child: Child,
    addr: SocketAddr,
}

impl Drop for Router {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_vaultorium")
}

fn write_config(dir: &Path, public_url: &str) -> std::path::PathBuf {
    let vault = dir.join("vault");
    fs::create_dir_all(&vault).unwrap();
    let token = dir.join("token");
    fs::write(&token, TOKEN).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&token, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let config = dir.join("config.toml");
    let escaped = |path: &Path| path.display().to_string().replace('\\', "\\\\");
    fs::write(
        &config,
        format!(
            "[server]\nbind = \"127.0.0.1:0\"\npublic_url = \"{public_url}\"\ntoken_file = \"{}\"\nallowed_hosts = [\"localhost\", \"127.0.0.1\", \"notes.example\"]\n\n[[vaults]]\nalias = \"notes\"\npath = \"{}\"\n",
            escaped(&token),
            escaped(&vault)
        ),
    )
    .unwrap();
    config
}

fn serve(dir: &Path, public_url: &str) -> Router {
    let config = write_config(dir, public_url);
    let mut child = Command::new(binary())
        .arg("--config")
        .arg(&config)
        .arg("serve")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the router");
    let stderr = child.stderr.take().expect("stderr");
    let mut lines = BufReader::new(stderr).lines();
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let Some(Ok(line)) = lines.next() else {
            break;
        };
        if let Some(rest) = line.split("listening on http://").nth(1)
            && let Some(addr) = rest.split_whitespace().next()
            && let Ok(addr) = addr.parse::<SocketAddr>()
        {
            // Keep draining stderr so the pipe cannot fill.
            std::thread::spawn(move || for _ in lines {});
            return Router { child, addr };
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("the router never reported a listening address");
}

/// Send one raw request and return (status line, lowercased headers, body).
fn request(addr: SocketAddr, raw: &str) -> (String, Vec<(String, String)>, String) {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream.write_all(raw.as_bytes()).expect("write request");
    stream.flush().unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).expect("read response");
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text.as_str(), ""));
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or_default().to_string();
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    (status, headers, body.to_string())
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn health_request(host: &str) -> String {
    format!("GET /health HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
}

fn initialize_body() -> String {
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"http-test","version":"1"}}}"#
        .to_string()
}

fn mcp_request(host: &str, authorization: Option<&str>) -> String {
    let body = initialize_body();
    let auth = authorization
        .map(|value| format!("Authorization: {value}\r\n"))
        .unwrap_or_default();
    format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\n{auth}Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[test]
fn health_is_public_and_carries_security_headers() {
    let dir = TempDir::new().unwrap();
    let router = serve(dir.path(), "https://notes.example");
    let (status, headers, body) = request(router.addr, &health_request("localhost"));

    assert!(status.contains("200"), "{status}");
    assert_eq!(header(&headers, "x-content-type-options"), Some("nosniff"));
    assert_eq!(header(&headers, "x-frame-options"), Some("DENY"));
    assert_eq!(header(&headers, "referrer-policy"), Some("no-referrer"));
    assert!(
        header(&headers, "content-security-policy")
            .is_some_and(|value| value.contains("default-src 'none'")),
        "{headers:?}"
    );
    // A public HTTPS origin gets HSTS.
    assert!(
        header(&headers, "strict-transport-security").is_some(),
        "{headers:?}"
    );
    assert!(
        !body.contains("notes"),
        "health must not name the vault: {body}"
    );
    assert!(!body.contains(TOKEN), "{body}");
}

#[test]
fn hsts_is_emitted_for_an_uppercase_https_scheme() {
    let dir = TempDir::new().unwrap();
    let router = serve(dir.path(), "HTTPS://notes.example");
    let (status, headers, _) = request(router.addr, &health_request("localhost"));
    assert!(status.contains("200"), "{status}");
    assert!(
        header(&headers, "strict-transport-security").is_some(),
        "the validator accepts the scheme case-insensitively, so HSTS must follow: {headers:?}"
    );
}

#[test]
fn mcp_requires_a_bearer_token_and_host_guard_rejects_unknown_hosts() {
    let dir = TempDir::new().unwrap();
    let router = serve(dir.path(), "https://notes.example");

    let (status, headers, _) = request(router.addr, &mcp_request("localhost", None));
    assert!(status.contains("401"), "{status}");
    assert!(
        header(&headers, "www-authenticate").is_some(),
        "{headers:?}"
    );

    let (status, _, _) = request(
        router.addr,
        &mcp_request("localhost", Some("Bearer not-the-token")),
    );
    assert!(status.contains("401"), "{status}");

    let (status, headers, _) = request(router.addr, &mcp_request("evil.example", None));
    assert!(status.contains("403"), "{status}");
    assert_eq!(
        header(&headers, "x-content-type-options"),
        Some("nosniff"),
        "guard rejections carry the security headers: {headers:?}"
    );

    let (status, _, _) = request(
        router.addr,
        &mcp_request("localhost", Some(&format!("Bearer {TOKEN}"))),
    );
    assert!(status.contains("200"), "{status}");
}

#[test]
fn health_accepts_every_allowed_host_but_not_others() {
    let dir = TempDir::new().unwrap();
    let router = serve(dir.path(), "https://notes.example");
    for host in ["localhost", "127.0.0.1", "notes.example"] {
        let (status, _, _) = request(router.addr, &health_request(host));
        assert!(status.contains("200"), "{host}: {status}");
    }
    let (status, _, _) = request(router.addr, &health_request("attacker.example"));
    assert!(status.contains("403"), "{status}");
}
