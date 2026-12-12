use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use clap::Args;
use serde_json::{Value, json};
use vaultorium_types::Settings;

use crate::cli::State;
use crate::cli::Ui;
use crate::cli::output::gauge;
use crate::cli::telemetry;

#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Inspect a specific process instead of discovering the service.
    #[arg(long)]
    pub pid: Option<u32>,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct BenchmarkArgs {
    /// Process to sample. Defaults to the running vaultorium service.
    #[arg(long)]
    pub pid: Option<u32>,
    /// Sampling duration in seconds.
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u64).range(1..))]
    pub seconds: u64,
    /// Sampling interval in seconds.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u64).range(1..))]
    pub interval: u64,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

pub fn status(settings: &Settings, config: &Path, args: &StatusArgs, ui: &Ui) -> Result<()> {
    let health = telemetry::read_health(&settings.server.bind);
    let pid = args
        .pid
        .or_else(|| health_pid(health.as_ref()))
        .or_else(|| telemetry::find_service_pid(config));
    let memory = pid.and_then(telemetry::read_memory);
    let running = health.is_some() || pid.is_some();
    let semantic = health
        .as_ref()
        .and_then(|value| value.get("semantic"))
        .and_then(Value::as_bool);
    let uptime = health
        .as_ref()
        .and_then(|value| value.get("uptime_seconds"))
        .and_then(Value::as_u64);
    let requests = health
        .as_ref()
        .and_then(|value| value.get("requests"))
        .and_then(Value::as_u64);
    let vaults = health
        .as_ref()
        .and_then(|value| value.get("vaults"))
        .and_then(Value::as_array)
        .map(|vaults| {
            vaults
                .iter()
                .filter_map(|vault| vault.get("alias").and_then(Value::as_str))
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| {
            settings
                .vaults
                .iter()
                .map(|vault| vault.alias.as_str())
                .collect()
        });

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "running": running,
                "pid": pid,
                "config": config.display().to_string(),
                "bind": settings.server.bind,
                "vaults": vaults,
                "semantic": semantic,
                "uptime_seconds": uptime,
                "requests": requests,
                "rss_kib": memory.map(|memory| memory.rss_kib),
                "peak_kib": memory.and_then(|memory| memory.peak_kib),
            }))?
        );
        return Ok(());
    }

    ui.banner();
    let separator = if ui.unicode() { "·" } else { "|" };
    let (headline, note) = if !running {
        ("OFFLINE", "router and MCP endpoint are not reachable")
    } else if health.is_some() {
        ("OPERATIONAL", "MCP endpoint is accepting requests")
    } else {
        (
            "DEGRADED",
            "process is alive but the MCP endpoint is not ready",
        )
    };
    ui.heading(headline);
    ui.line(note);
    ui.line("");

    match memory {
        Some(memory) => {
            ui.metric(
                &format_mib(memory.rss_kib),
                &format!("ROUTER RESIDENT MEMORY {separator} LIVE"),
            );
            memory_scale(ui, memory.rss_kib);
        }
        None => ui.metric(
            "UNAVAILABLE",
            &format!("ROUTER RESIDENT MEMORY {separator} NO LIVE PROCESS"),
        ),
    }

    ui.line("");
    ui.section("COMPONENTS");
    ui.status(
        "MCP Router",
        if running { State::Ready } else { State::Down },
        pid.map(|pid| format!("pid {pid}")).as_deref().unwrap_or(""),
    );
    ui.status(
        "Vault",
        if vaults.is_empty() {
            State::Warn
        } else {
            State::Ready
        },
        &vaults.join(", "),
    );
    ui.status(
        "Semantic Engine",
        match semantic {
            Some(true) => State::Idle,
            Some(false) => State::Idle,
            None => State::Warn,
        },
        match semantic {
            Some(true) => "warm worker",
            Some(false) => "unloaded",
            None => "unknown",
        },
    );
    ui.status(
        "Memory Reaper",
        if running { State::Ready } else { State::Down },
        if running { "allocator trim / 30s" } else { "" },
    );
    ui.line("");
    ui.section("LIVE");
    ui.row(
        "Requests",
        &requests
            .map(|value| value.to_string())
            .unwrap_or_else(|| "unknown".into()),
    );
    ui.row(
        "Uptime",
        &uptime
            .map(format_uptime)
            .unwrap_or_else(|| "unknown".into()),
    );
    ui.row(
        "Peak RSS",
        &memory
            .and_then(|memory| memory.peak_kib)
            .map(format_mib)
            .unwrap_or_else(|| "unknown".into()),
    );
    ui.line("");
    ui.line(&format!(
        "{}  {separator}  {}",
        settings.server.bind,
        config.display()
    ));
    Ok(())
}

pub fn benchmark(settings: &Settings, config: &Path, args: &BenchmarkArgs, ui: &Ui) -> Result<()> {
    let health = telemetry::read_health(&settings.server.bind);
    let pid = args
        .pid
        .or_else(|| health_pid(health.as_ref()))
        .or_else(|| telemetry::find_service_pid(config))
        .ok_or_else(|| {
            anyhow!("no running vaultorium process found; start the service or pass --pid")
        })?;

    if !args.json {
        ui.banner();
        ui.section("MEMORY BENCHMARK");
        ui.row("Process", &format!("pid {pid}"));
        ui.row("Duration", &format!("{}s", args.seconds));
        ui.row("Interval", &format!("{}s", args.interval));
    }

    let total = args.seconds.div_ceil(args.interval);
    let mut progress = if args.json {
        None
    } else {
        Some(ui.progress(total, "Sampling live RSS"))
    };
    let started = Instant::now();
    let mut samples = Vec::new();
    let mut peak = None;
    while started.elapsed() < Duration::from_secs(args.seconds) {
        if let Some(memory) = telemetry::read_memory(pid) {
            samples.push(memory.rss_kib);
            peak = peak.max(memory.peak_kib);
        }
        if let Some(progress) = progress.as_mut() {
            progress.inc();
        }
        std::thread::sleep(Duration::from_secs(args.interval));
    }
    if let Some(progress) = progress.take() {
        progress.finish();
    }
    if samples.is_empty() {
        bail!("could not read RSS for pid {pid}");
    }
    samples.sort_unstable();
    let min = samples[0];
    let max = samples[samples.len() - 1];
    let median = samples[samples.len() / 2];
    let mean = samples.iter().sum::<u64>() / samples.len() as u64;

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "pid": pid,
                "duration_seconds": args.seconds,
                "samples": samples.len(),
                "min_kib": min,
                "median_kib": median,
                "mean_kib": mean,
                "max_kib": max,
                "peak_kib": peak,
            }))?
        );
        return Ok(());
    }

    let separator = if ui.unicode() { "·" } else { "|" };
    ui.metric(
        &format_mib(median),
        &format!("MEDIAN RESIDENT MEMORY {separator} LIVE SAMPLES"),
    );
    memory_scale(ui, median);
    ui.line("");
    ui.section("SAMPLES");
    ui.row("Minimum", &format_mib(min));
    ui.row("Median", &format_mib(median));
    ui.row("Mean", &format_mib(mean));
    ui.row("Maximum", &format_mib(max));
    if let Some(peak) = peak {
        ui.row("Peak", &format_mib(peak));
    }
    ui.row("Samples", &samples.len().to_string());
    ui.line("");
    ui.success("Benchmark complete.");
    Ok(())
}

fn health_pid(health: Option<&Value>) -> Option<u32> {
    health?
        .get("pid")?
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
}

fn format_mib(kib: u64) -> String {
    format!("{:.2} MiB", kib as f64 / 1024.0)
}

fn format_uptime(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let seconds = seconds % 60;
    format!("{hours:02}h {minutes:02}m {seconds:02}s")
}

const MEMORY_BUDGET_KIB: u64 = 10 * 1024;

fn memory_scale(ui: &Ui, kib: u64) {
    let percent = (kib.saturating_mul(100) / MEMORY_BUDGET_KIB).min(100);
    if ui.plain() {
        println!("Memory budget: {percent}% of 10.00 MiB");
        return;
    }
    let width = ui.width().saturating_sub(6).clamp(12, 52);
    let (bar, percent) = gauge(kib, MEMORY_BUDGET_KIB, width, ui.unicode());
    ui.line(&format!("{bar}  {percent}%"));
    let separator = if ui.unicode() { "·" } else { "|" };
    ui.line(&format!(
        "0 MiB  {separator}  {percent}% of 10 MiB memory budget"
    ));
}
