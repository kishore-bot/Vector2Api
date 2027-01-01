//! What the engine asks the system itself, outside the usual library.
//!
//! A file below a folder, for systems without `openat2` of Linux. Each folder is
//! opened inside the one before it, and a link is refused at every step, so no name
//! leads out of the folder, also when a link is put there while a request runs.

mod process;
pub use process::{cpu_ns, memory_bytes};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{file, read_at, reopen};

/// Whether Windows takes the name as it is written. It would drop a dot or space at
/// the end, open a device for `NUL`, and find `.env` by its short name `ENV~1`.
#[must_use]
pub fn plain(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or(part).trim_end().to_uppercase();
    let port = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || port.is_some_and(|rest| rest.chars().count() == 1 && !rest.starts_with(|one: char| one.is_ascii_alphabetic()));
    !part.is_empty()
        && !part.starts_with('.')
        && !device
        && !part.ends_with(['.', ' '])
        && !part.chars().any(|one| one < ' ' || matches!(one, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*' | '~'))
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn names_that_windows_reads_in_another_way_are_refused() {
        for bad in [
            ".env", "ENV~1", "a.txt.", "a.txt ", "NUL", "nul.txt", "con", "COM1", "lpt9.log", "COM\u{b9}", "a:b", "a:$DATA",
            "a\\b", "a?", "a*", "a\u{1}", "", "..", "CONIN$", "nul .txt",
        ] {
            assert!(!plain(bad), "{bad:?}");
        }
        for good in ["index.html", "a b.txt", "console.js", "com.js", "COMMON", "nullable.js", "\u{e9}t\u{e9}.png", "a-1.min.js"] {
            assert!(plain(good), "{good:?}");
        }
    }
}
