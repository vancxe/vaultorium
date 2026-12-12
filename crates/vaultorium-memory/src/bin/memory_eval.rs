use std::path::PathBuf;

use clap::Parser;
use vaultorium_memory::ves::{self, VesMode};

#[derive(Parser)]
#[command(
    name = "vaultorium-memory-eval",
    version,
    about = "Vaultorium Evaluation Suite"
)]
struct Cli {
    /// quick, full, stress, soak, or all.
    #[arg(default_value = "quick")]
    mode: String,
    /// Report directory.
    #[arg(long, default_value = "evaluation/reports")]
    output: PathBuf,
    /// Soak duration in seconds.
    #[arg(long, default_value_t = 600)]
    soak_seconds: u64,
}

fn main() {
    let cli = Cli::parse();
    let mode = match VesMode::parse(&cli.mode) {
        Ok(mode) => mode,
        Err(error) => {
            eprintln!("vaultorium-memory-eval: {error}");
            std::process::exit(2);
        }
    };
    match ves::run(mode, &cli.output, cli.soak_seconds) {
        Ok(report) => {
            println!(
                "VES {}: {} ({} gates, {} datasets)",
                report.mode,
                if report.passed { "PASS" } else { "FAIL" },
                report.gates.len(),
                report.datasets.len()
            );
            for gate in &report.gates {
                println!(
                    "  [{}] {} = {:.4} ({})",
                    if gate.passed { "PASS" } else { "FAIL" },
                    gate.name,
                    gate.value,
                    gate.threshold
                );
            }
            // A baseline regression makes the report FAIL even when every gate
            // passes, so the exit status follows the verdict, not just the gates.
            if !ves::gates_pass(&report) || !report.passed {
                std::process::exit(1);
            }
        }
        Err(error) => {
            eprintln!("vaultorium-memory-eval: {error}");
            std::process::exit(1);
        }
    }
}
