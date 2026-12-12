//! Deep forest + mint + warm ivory terminal palette.

pub const PRIMARY: &str = "\x1b[38;2;141;227;192m";
pub const SECONDARY: &str = "\x1b[38;2;98;185;154m";
pub const MUTED: &str = "\x1b[38;2;129;147;140m";
pub const WARNING: &str = "\x1b[38;2;233;200;120m";
pub const ERROR: &str = "\x1b[38;2;240;128;128m";
pub const TEXT: &str = "\x1b[38;2;233;241;236m";
pub const RESET: &str = "\x1b[0m";

pub fn paint(enabled: bool, code: &str, text: &str) -> String {
    if enabled && !text.is_empty() {
        format!("{code}{text}{RESET}")
    } else {
        text.to_string()
    }
}
