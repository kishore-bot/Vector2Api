//! The RECORD file: one line per file with its hash and size, sorted by path.
//! RECORD lists itself with empty hash and size, as the wheel format says.

use crate::layout::{File, Files};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// `sha256=` plus the URL-safe base64 of the digest, without padding.
pub fn digest(bytes: &[u8]) -> String {
    format!("sha256={}", URL_SAFE_NO_PAD.encode(Sha256::digest(bytes)))
}

/// The whole RECORD text. `files` must not contain `record_path` yet.
pub fn render(files: &Files, record_path: &str) -> String {
    let mut lines: BTreeMap<&str, String> = BTreeMap::new();
    for (path, file) in files {
        lines.insert(path.as_str(), line(path, file));
    }
    lines.insert(record_path, format!("{record_path},,\n"));
    lines.values().map(String::as_str).collect()
}

fn line(path: &str, file: &File) -> String {
    format!("{path},{},{}\n", digest(&file.bytes), file.bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_has_the_known_digest() {
        assert_eq!(digest(b""), "sha256=47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU");
    }

    #[test]
    fn record_is_sorted_and_lists_itself_without_hash() {
        let mut files = Files::new();
        let file = |text: &str| File { bytes: text.as_bytes().to_vec(), executable: false };
        files.insert("vector2/csv/b.py".into(), file("b"));
        files.insert("vector2/csv/a.py".into(), file("a"));
        let text = render(&files, "x.dist-info/RECORD");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("vector2/csv/a.py,sha256="));
        assert!(lines[0].ends_with(",1"));
        assert!(lines[1].starts_with("vector2/csv/b.py,sha256="));
        assert_eq!(lines[2], "x.dist-info/RECORD,,");
    }
}
