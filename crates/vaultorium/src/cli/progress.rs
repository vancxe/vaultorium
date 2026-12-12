use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::cli::Ui;
use crate::cli::output::{format_elapsed, gauge};
use crate::cli::theme;

pub struct Spinner {
    state: Option<SpinnerState>,
    ui: Ui,
    started: Instant,
}

struct SpinnerState {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

impl Spinner {
    pub(super) fn new(ui: Ui, message: &str) -> Self {
        let started = Instant::now();
        if !ui.animated() || ui.quiet() {
            return Self {
                state: None,
                ui,
                started,
            };
        }
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let message = message.to_string();
        let unicode = ui.unicode();
        let clear = if ui.err_ansi() { "\x1b[2K" } else { "" };
        let worker_started = started;
        let handle = thread::spawn(move || {
            let frames: &[&str] = if unicode {
                &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
            } else {
                &["-", "\\", "|", "/"]
            };
            let mut index = 0;
            let mut line_len = 0;
            while !worker_stop.load(Ordering::Relaxed) {
                let line = format!(
                    "{} {}  {}",
                    frames[index % frames.len()],
                    message,
                    format_elapsed(worker_started.elapsed())
                );
                eprint!("\r{line}");
                if line_len > line.len() {
                    eprint!("{}", " ".repeat(line_len - line.len()));
                }
                let _ = std::io::Write::flush(&mut std::io::stderr());
                line_len = line.len();
                thread::sleep(Duration::from_millis(80));
                index += 1;
            }
            if clear.is_empty() {
                eprint!("\r{}\r", " ".repeat(line_len));
            } else {
                eprint!("\r{clear}");
            }
            let _ = std::io::Write::flush(&mut std::io::stderr());
        });
        Self {
            state: Some(SpinnerState { stop, handle }),
            ui,
            started,
        }
    }

    fn stop(&mut self) {
        if let Some(state) = self.state.take() {
            state.stop.store(true, Ordering::Relaxed);
            let _ = state.handle.join();
        }
    }

    pub fn finish(mut self, message: &str) {
        let elapsed = format_elapsed(self.started.elapsed());
        self.stop();
        if self.ui.quiet() {
            return;
        }
        if self.ui.plain() {
            println!("[ok] {message} ({elapsed})");
            return;
        }
        let marker = theme::paint(
            self.ui.color(),
            theme::PRIMARY,
            if self.ui.unicode() { "✓" } else { "+" },
        );
        println!(
            "  {marker} {message:<28} {}",
            theme::paint(self.ui.color(), theme::MUTED, &elapsed)
        );
    }

    pub fn fail(mut self, message: &str) {
        let elapsed = format_elapsed(self.started.elapsed());
        self.stop();
        if self.ui.quiet() {
            return;
        }
        if self.ui.plain() {
            eprintln!("[fail] {message} ({elapsed})");
            return;
        }
        let marker = theme::paint(
            self.ui.color(),
            theme::ERROR,
            if self.ui.unicode() { "×" } else { "x" },
        );
        eprintln!(
            "  {marker} {message:<28} {}",
            theme::paint(self.ui.color(), theme::MUTED, &elapsed)
        );
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A synchronous progress bar. It is only used by interactive commands and
/// prints one line per real unit of work; `serve` never creates it.
pub struct Progress {
    ui: Ui,
    message: String,
    total: u64,
    position: u64,
    started: Instant,
    last_len: usize,
}

impl Progress {
    pub(super) fn new(ui: Ui, total: u64, message: &str) -> Self {
        Self {
            ui,
            message: message.to_string(),
            total,
            position: 0,
            started: Instant::now(),
            last_len: 0,
        }
    }

    pub fn inc(&mut self) {
        self.position = self.position.saturating_add(1).min(self.total);
        if !self.ui.animated() || self.ui.quiet() {
            return;
        }
        let width = self
            .ui
            .width()
            .saturating_sub(self.message.len() + 24)
            .clamp(8, 36);
        let (bar, percent) = gauge(self.position, self.total, width, self.ui.unicode());
        let line = format!(
            "{}  {bar}  {percent:>3}%  {}/{}  {}",
            self.message,
            self.position,
            self.total,
            format_elapsed(self.started.elapsed())
        );
        eprint!("\r{line}");
        if self.last_len > line.len() {
            eprint!("{}", " ".repeat(self.last_len - line.len()));
        }
        let _ = std::io::Write::flush(&mut std::io::stderr());
        self.last_len = line.len();
    }

    pub fn finish(mut self) {
        if self.ui.animated() && !self.ui.quiet() && self.last_len > 0 {
            if self.ui.err_ansi() {
                eprint!("\r\x1b[2K");
            } else {
                eprint!("\r{}\r", " ".repeat(self.last_len));
            }
            let _ = std::io::Write::flush(&mut std::io::stderr());
        }
        self.position = self.total;
    }
}
