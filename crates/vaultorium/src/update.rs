//! Best-effort check for a newer published release.
//!
//! The check never blocks a command and never fails it: it runs `curl` in a
//! short background thread, keeps the answer in a cache for a day, and prints
//! one line when a newer tag exists. `VAULTORIUM_NO_UPDATE_CHECK=1` disables
//! it, as do the usual CI environment variables.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::cli::Ui;
use crate::cli::theme;

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const CACHE_TTL: u64 = 24 * 60 * 60;
const FETCH_DEADLINE_SECS: &str = "2";
const CACHE_FILE: &str = "update-check.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Release {
    pub(crate) version: String,
    pub(crate) url: String,
}

/// One background lookup, started before a command runs.
pub(crate) struct Checker {
    enabled: bool,
    immediate: Option<Release>,
    pending: Option<Receiver<Option<Release>>>,
}

impl Checker {
    /// Starts a lookup when checks are allowed. Cached answers are used at
    /// once; a stale cache still triggers a refresh for the next run.
    pub(crate) fn begin(ui: &Ui) -> Self {
        if ui.quiet() || disabled() {
            return Self {
                enabled: false,
                immediate: None,
                pending: None,
            };
        }
        let cache = cache_path();
        let cached = read_cache(&cache);
        let fresh = cached
            .as_ref()
            .is_some_and(|(checked_at, _)| age_secs(*checked_at) <= CACHE_TTL);
        let mut checker = Self {
            enabled: true,
            immediate: if fresh {
                cached.map(|(_, release)| release)
            } else {
                None
            },
            pending: None,
        };
        if !fresh {
            let (tx, rx) = mpsc::channel();
            thread::spawn(move || {
                let release = fetch();
                if let Some(found) = &release {
                    write_cache(&cache, found);
                }
                let _ = tx.send(release);
            });
            checker.pending = Some(rx);
        }
        checker
    }

    /// Prints the notice when a newer release is known. Never blocks longer
    /// than one spinner frame, so a slow network cannot delay the command.
    pub(crate) fn report(mut self, ui: &Ui) {
        if !self.enabled {
            return;
        }
        let mut release = self.immediate.take();
        if let Some(rx) = self.pending.as_ref() {
            match rx.recv_timeout(Duration::from_millis(120)) {
                Ok(found) => release = found,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {}
            }
        }
        if let Some(release) = release
            && is_newer(CURRENT, &release.version)
        {
            eprintln!();
            print_notice(ui, CURRENT, &release);
        }
    }
}

/// `vaultorium update [--json]`: an explicit, blocking check.
pub(crate) fn command(json: bool, ui: &Ui) -> anyhow::Result<()> {
    let release = fetch();
    if json {
        let payload = serde_json::json!({
            "current": CURRENT,
            "latest": release.as_ref().map(|release| release.version.clone()),
            "update_available": release
                .as_ref()
                .is_some_and(|release| is_newer(CURRENT, &release.version)),
            "url": release.as_ref().map(|release| release.url.clone()),
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }
    ui.section("Update");
    ui.row("Installed", &format!("v{CURRENT}"));
    match release {
        Some(release) => {
            ui.row("Latest", &format!("v{}", release.version));
            if is_newer(CURRENT, &release.version) {
                ui.check(crate::cli::Level::Warn, "Update available", &release.url);
                println!();
                println!("  Upgrade with the installer:");
                println!("    {}", upgrade_hint());
            } else {
                ui.check(crate::cli::Level::Pass, "Up to date", "");
            }
        }
        None => {
            ui.check(
                crate::cli::Level::Skip,
                "Release check",
                "no answer from GitHub; try again later",
            );
        }
    }
    Ok(())
}

fn print_notice(ui: &Ui, current: &str, release: &Release) {
    let arrow = if ui.unicode() && !ui.plain() {
        "↑"
    } else {
        "^"
    };
    let head = format!("v{} is available (you have v{current})", release.version);
    eprintln!(
        "  {} {}",
        theme::paint(ui.color(), theme::PRIMARY, arrow),
        theme::paint(ui.color(), theme::TEXT, &head)
    );
    eprintln!(
        "    {}",
        theme::paint(ui.color(), theme::MUTED, &release.url)
    );
}

fn upgrade_hint() -> String {
    let slug = repo_slug();
    if cfg!(windows) {
        format!("irm https://github.com/{slug}/releases/latest/download/install.ps1 | iex")
    } else {
        format!("curl -fsSL https://github.com/{slug}/releases/latest/download/install.sh | bash")
    }
}

fn disabled() -> bool {
    let off = std::env::var("VAULTORIUM_NO_UPDATE_CHECK")
        .map(|value| {
            let value = value.trim().to_ascii_lowercase();
            matches!(value.as_str(), "1" | "true" | "yes" | "on")
        })
        .unwrap_or(false);
    if off {
        return true;
    }
    ["CI", "GITHUB_ACTIONS", "BUILDKITE", "GITLAB_CI", "TF_BUILD"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()))
}

fn repo_slug() -> String {
    if let Ok(repo) = std::env::var("VAULTORIUM_UPDATE_REPO")
        && !repo.trim().is_empty()
    {
        return repo.trim().to_string();
    }
    let repository = env!("CARGO_PKG_REPOSITORY");
    let mut parts = repository
        .trim_end_matches(".git")
        .trim_end_matches('/')
        .rsplit('/')
        .take(2);
    match (parts.next(), parts.next()) {
        (Some(name), Some(owner)) => format!("{owner}/{name}"),
        _ => String::new(),
    }
}

fn fetch() -> Option<Release> {
    let slug = repo_slug();
    if !slug.contains('/') {
        return None;
    }
    // The /releases/latest redirect names the tag in its Location header, so
    // this costs no API quota and returns no body to read.
    let url = format!("https://github.com/{slug}/releases/latest");
    let output = Command::new("curl")
        .args([
            "-fsSI",
            "--max-time",
            FETCH_DEADLINE_SECS,
            "-A",
            &format!("vaultorium/{CURRENT}"),
            &url,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let headers = String::from_utf8_lossy(&output.stdout);
    let tag = headers.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        if !key.trim().eq_ignore_ascii_case("location") {
            return None;
        }
        value
            .trim()
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .map(str::to_string)
    })?;
    let url = format!("https://github.com/{slug}/releases/tag/{tag}");
    Some(Release {
        version: normalize_version(&tag),
        url,
    })
}

fn cache_path() -> PathBuf {
    crate::cli::default_data_dir().join(CACHE_FILE)
}

fn read_cache(path: &Path) -> Option<(u64, Release)> {
    let text = fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let checked_at = value.get("checked_at")?.as_u64()?;
    let version = normalize_version(value.get("version")?.as_str()?);
    let url = value.get("url")?.as_str()?.to_string();
    Some((checked_at, Release { version, url }))
}

fn write_cache(path: &Path, release: &Release) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let payload = serde_json::json!({
        "checked_at": now_secs(),
        "version": release.version,
        "url": release.url,
    });
    let _ = fs::write(path, payload.to_string());
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

fn age_secs(checked_at: u64) -> u64 {
    now_secs().saturating_sub(checked_at)
}

/// Compares `vX.Y.Z` tags numerically. Unparsable input never counts as newer.
pub(crate) fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(current), Some(latest)) => latest > current,
        _ => false,
    }
}

fn normalize_version(text: &str) -> String {
    text.trim().trim_start_matches(['v', 'V']).to_string()
}

fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    let mut parts = text.split(['.', '-', '+']);
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_release_tags_numerically() {
        assert!(is_newer("0.3.0", "v0.3.1"));
        assert!(is_newer("v0.3.0", "0.4.0"));
        assert!(is_newer("0.9.9", "1.0.0"));
        assert!(!is_newer("0.3.0", "0.3.0"));
        assert!(!is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("0.3.0", "nightly"));
        assert_eq!(parse_version("v0.3.1-beta.2"), Some((0, 3, 1)));
    }

    #[test]
    fn cache_round_trip_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join(CACHE_FILE);
        let release = Release {
            version: "0.3.1".into(),
            url: "https://example.test/releases/v0.3.1".into(),
        };
        write_cache(&path, &release);
        let (checked_at, found) = read_cache(&path).expect("cache is readable");
        assert_eq!(found, release);
        assert!(age_secs(checked_at) <= 5);
    }

    #[test]
    fn cached_tag_is_normalized() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CACHE_FILE);
        fs::write(&path, r#"{"checked_at":1,"version":"v0.3.1","url":"u"}"#).unwrap();
        let (_, release) = read_cache(&path).unwrap();
        assert_eq!(release.version, "0.3.1");
    }

    #[test]
    fn stale_or_broken_cache_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CACHE_FILE);
        fs::write(&path, "{not json").unwrap();
        assert!(read_cache(&path).is_none());
        fs::write(&path, r#"{"checked_at":1,"version":"v9.9.9","url":"u"}"#).unwrap();
        let (checked_at, _) = read_cache(&path).unwrap();
        assert!(age_secs(checked_at) > CACHE_TTL);
    }
}
