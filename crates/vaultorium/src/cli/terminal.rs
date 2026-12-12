//! Terminal capabilities for stdout and stderr, without a renderer dependency.

use std::io::IsTerminal;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

pub fn is_tty(stream: Stream) -> bool {
    match stream {
        Stream::Stdout => std::io::stdout().is_terminal(),
        Stream::Stderr => std::io::stderr().is_terminal(),
    }
}

pub fn ansi_supported(stream: Stream) -> bool {
    #[cfg(windows)]
    {
        windows::virtual_terminal(stream)
    }
    #[cfg(not(windows))]
    {
        let _ = stream;
        true
    }
}

pub fn unicode_supported() -> bool {
    #[cfg(windows)]
    {
        windows::unicode_console()
    }
    #[cfg(not(windows))]
    {
        ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .filter_map(|key| std::env::var(key).ok())
            .map(|value| value.to_ascii_lowercase())
            .any(|value| value.contains("utf-8") || value.contains("utf8"))
    }
}

/// Best-effort width for responsive layout. `COLUMNS` is what most shells
/// export after a resize; fall back to the conventional 80 columns.
pub fn width() -> usize {
    parse_width(std::env::var("COLUMNS").ok().as_deref())
}

fn parse_width(value: Option<&str>) -> usize {
    value
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|width| *width >= 20)
        .unwrap_or(80)
        .min(120)
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;

    use super::Stream;

    const STD_OUTPUT_HANDLE: u32 = u32::MAX - 10;
    const STD_ERROR_HANDLE: u32 = u32::MAX - 11;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleOutputCP() -> u32;
        fn GetStdHandle(kind: u32) -> *mut c_void;
        fn GetConsoleMode(handle: *mut c_void, mode: *mut u32) -> i32;
    }

    pub(super) fn unicode_console() -> bool {
        unsafe { GetConsoleOutputCP() == 65001 }
    }

    pub(super) fn virtual_terminal(stream: Stream) -> bool {
        let handle = match stream {
            Stream::Stdout => STD_OUTPUT_HANDLE,
            Stream::Stderr => STD_ERROR_HANDLE,
        };
        unsafe {
            let handle = GetStdHandle(handle);
            if handle.is_null() {
                return false;
            }
            let mut mode = 0u32;
            GetConsoleMode(handle, &mut mode) != 0 && mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_width;

    #[test]
    fn width_uses_columns_and_falls_back() {
        assert_eq!(parse_width(Some("120")), 120);
        assert_eq!(parse_width(Some("24")), 24);
        assert_eq!(parse_width(Some("10")), 80);
        assert_eq!(parse_width(Some("nope")), 80);
        assert_eq!(parse_width(None), 80);
    }
}
