use std::time::Duration;

use crate::cli::banner;
use crate::cli::progress::{Progress, Spinner};
use crate::cli::terminal;
use crate::cli::theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Pass,
    Warn,
    Skip,
    Fail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    Idle,
    Warn,
    Down,
}

impl State {
    fn glyph(self, unicode: bool) -> &'static str {
        if unicode {
            match self {
                State::Ready => "●",
                State::Idle => "○",
                State::Warn => "▲",
                State::Down => "×",
            }
        } else {
            match self {
                State::Ready => "+",
                State::Idle => "o",
                State::Warn => "!",
                State::Down => "x",
            }
        }
    }

    fn word(self) -> &'static str {
        match self {
            State::Ready => "READY",
            State::Idle => "ON DEMAND",
            State::Warn => "WARN",
            State::Down => "DOWN",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Ui {
    color: bool,
    plain: bool,
    quiet: bool,
    unicode: bool,
    animated: bool,
    err_ansi: bool,
}

impl Ui {
    pub fn silent() -> Self {
        Self {
            color: false,
            plain: true,
            quiet: false,
            unicode: false,
            animated: false,
            err_ansi: false,
        }
    }

    pub fn new(no_color: bool, force_plain: bool, quiet: bool) -> Self {
        let out_tty = terminal::is_tty(terminal::Stream::Stdout);
        let err_tty = terminal::is_tty(terminal::Stream::Stderr);
        let plain = force_plain || !out_tty;
        Self {
            color: !no_color && !plain && terminal::ansi_supported(terminal::Stream::Stdout),
            plain,
            quiet,
            unicode: terminal::unicode_supported(),
            animated: !force_plain && !quiet && err_tty,
            err_ansi: terminal::ansi_supported(terminal::Stream::Stderr),
        }
    }

    pub fn plain(&self) -> bool {
        self.plain
    }

    pub fn quiet(&self) -> bool {
        self.quiet
    }

    pub fn color(&self) -> bool {
        self.color
    }

    pub fn unicode(&self) -> bool {
        self.unicode
    }

    pub fn animated(&self) -> bool {
        self.animated
    }

    pub fn err_ansi(&self) -> bool {
        self.err_ansi
    }

    pub fn width(&self) -> usize {
        if self.plain { 80 } else { terminal::width() }
    }

    pub fn banner(&self) {
        if self.quiet {
            return;
        }
        println!(
            "\n{}\n",
            banner::render(self.color, self.plain, self.unicode, self.width())
        );
    }

    pub fn heading(&self, text: &str) {
        if self.quiet {
            return;
        }
        println!("{}", theme::paint(self.color, theme::PRIMARY, text));
    }

    pub fn section(&self, text: &str) {
        if self.quiet {
            return;
        }
        self.heading(text);
        if !self.plain {
            self.rule();
        }
    }

    pub fn rule(&self) {
        if self.quiet {
            return;
        }
        let width = self.width().clamp(24, 64);
        let line = if self.unicode && !self.plain {
            "─".repeat(width)
        } else {
            "-".repeat(width)
        };
        println!("{}", theme::paint(self.color, theme::MUTED, &line));
    }

    pub fn row(&self, label: &str, value: &str) {
        if self.quiet {
            return;
        }
        println!(
            "  {:<18} {}",
            theme::paint(self.color, theme::MUTED, label),
            value
        );
    }

    pub fn status(&self, label: &str, state: State, detail: &str) {
        if self.quiet {
            return;
        }
        if self.plain {
            if detail.is_empty() {
                println!("{label}: {}", state.word());
            } else {
                println!("{label}: {} - {detail}", state.word());
            }
            return;
        }
        let marker = theme::paint(self.color, state_color(state), state.glyph(self.unicode));
        let word = theme::paint(self.color, state_color(state), state.word());
        if detail.is_empty() {
            println!("  {marker} {:<16} {word}", label);
        } else {
            println!("  {marker} {:<16} {word}  {detail}", label);
        }
    }

    pub fn check(&self, level: Level, label: &str, detail: &str) {
        if self.quiet {
            return;
        }
        let (tag, glyph, color) = match level {
            Level::Pass => ("PASS", "●", theme::PRIMARY),
            Level::Warn => ("WARN", "▲", theme::WARNING),
            Level::Skip => ("SKIP", "○", theme::MUTED),
            Level::Fail => ("FAIL", "×", theme::ERROR),
        };
        if self.plain {
            if detail.is_empty() {
                println!("[{tag}] {label}");
            } else {
                println!("[{tag}] {label} - {detail}");
            }
            return;
        }
        let glyph = match (level, self.unicode) {
            (Level::Pass, false) => "+",
            (Level::Warn, false) => "!",
            (Level::Skip, false) => "o",
            (Level::Fail, false) => "x",
            _ => glyph,
        };
        let marker = theme::paint(self.color, color, glyph);
        if detail.is_empty() {
            println!("  {marker} {label}");
        } else {
            println!(
                "  {marker} {label}  {}",
                theme::paint(self.color, theme::MUTED, detail)
            );
        }
    }

    pub fn result(&self, result: &str) {
        let color = if result == "PASS" {
            theme::PRIMARY
        } else if result == "FAIL" {
            theme::ERROR
        } else {
            theme::WARNING
        };
        if self.plain {
            println!("\nResult: {result}");
            return;
        }
        let marker = if self.unicode { "◈" } else { "*" };
        println!(
            "\n{} {}",
            theme::paint(self.color, color, marker),
            theme::paint(self.color, color, result)
        );
    }

    pub fn step(&self, label: &str, elapsed: Duration) {
        if self.quiet {
            return;
        }
        let elapsed = format_elapsed(elapsed);
        if self.plain {
            println!("[ok] {label} ({elapsed})");
            return;
        }
        let marker = theme::paint(
            self.color,
            theme::PRIMARY,
            if self.unicode { "✓" } else { "+" },
        );
        println!(
            "  {marker} {label:<28} {}",
            theme::paint(self.color, theme::MUTED, &elapsed)
        );
    }

    pub fn metric(&self, value: &str, caption: &str) {
        if self.quiet {
            return;
        }
        if self.plain {
            println!("{caption}: {value}");
            return;
        }
        println!("{}", theme::paint(self.color, theme::PRIMARY, value));
        println!("{}", theme::paint(self.color, theme::MUTED, caption));
    }

    pub fn line(&self, text: &str) {
        if self.quiet {
            return;
        }
        if self.plain {
            println!("{text}");
        } else {
            println!("  {text}");
        }
    }

    pub fn success(&self, text: &str) {
        if self.quiet {
            return;
        }
        if self.plain {
            println!("[ok] {text}");
        } else {
            let marker = theme::paint(
                self.color,
                theme::PRIMARY,
                if self.unicode { "✓" } else { "+" },
            );
            println!("{marker} {text}");
        }
    }

    pub fn error(&self, text: &str) {
        if self.plain {
            eprintln!("[error] {text}");
        } else {
            let marker = theme::paint(
                self.color,
                theme::ERROR,
                if self.unicode { "×" } else { "x" },
            );
            eprintln!("{marker} {text}");
        }
    }

    pub fn spinner(&self, message: &str) -> Spinner {
        Spinner::new(*self, message)
    }

    pub fn progress(&self, total: u64, message: &str) -> Progress {
        Progress::new(*self, total, message)
    }

    pub fn prompt(&self, label: &str) -> std::io::Result<String> {
        use std::io::Write;
        print!("{} ", theme::paint(self.color, theme::PRIMARY, label));
        std::io::stdout().flush()?;
        let mut value = String::new();
        std::io::stdin().read_line(&mut value)?;
        Ok(value.trim().to_string())
    }
}

fn state_color(state: State) -> &'static str {
    match state {
        State::Ready => theme::PRIMARY,
        State::Idle => theme::SECONDARY,
        State::Warn => theme::WARNING,
        State::Down => theme::ERROR,
    }
}

pub(crate) fn format_elapsed(elapsed: Duration) -> String {
    if elapsed < Duration::from_secs(1) {
        format!("{}ms", elapsed.as_millis())
    } else if elapsed < Duration::from_secs(60) {
        format!("{:.1}s", elapsed.as_secs_f64())
    } else {
        format!("{}m {:02}s", elapsed.as_secs() / 60, elapsed.as_secs() % 60)
    }
}

pub(crate) fn gauge(value: u64, max: u64, width: usize, unicode: bool) -> (String, u64) {
    let percent = value
        .saturating_mul(100)
        .min(max.saturating_mul(100))
        .checked_div(max)
        .unwrap_or(0);
    let filled = ((value.min(max) as usize * width).checked_div(max as usize))
        .unwrap_or(0)
        .min(width);
    let (full, empty) = if unicode { ("█", "░") } else { ("#", "-") };
    (
        format!("{}{}", full.repeat(filled), empty.repeat(width - filled)),
        percent,
    )
}

#[cfg(test)]
mod tests {
    use super::{format_elapsed, gauge};
    use std::time::Duration;

    #[test]
    fn gauge_is_bounded_and_reports_percent() {
        assert_eq!(gauge(5120, 10240, 10, false), ("#####-----".into(), 50));
        assert_eq!(gauge(20480, 10240, 10, false), ("##########".into(), 100));
        assert_eq!(gauge(0, 0, 10, false), ("----------".into(), 0));
    }

    #[test]
    fn elapsed_uses_readable_units() {
        assert_eq!(format_elapsed(Duration::from_millis(12)), "12ms");
        assert_eq!(format_elapsed(Duration::from_millis(2400)), "2.4s");
        assert_eq!(format_elapsed(Duration::from_secs(65)), "1m 05s");
    }
}
