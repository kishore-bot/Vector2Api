//! `file://` addresses and paths. Windows paths are told by their drive letter,
//! so the same code runs on every system.

use std::path::{Path, PathBuf};

pub fn to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let (host, path) = rest.split_at(rest.find('/')?);
    let path = decode(path)?;
    if !host.is_empty() {
        return Some(PathBuf::from(format!("//{host}{path}")));
    }
    Some(PathBuf::from(if has_drive(&path[1..]) {
        &path[1..]
    } else {
        &path
    }))
}

pub fn from_path(path: &Path) -> String {
    let mut text = path.to_string_lossy().replace('\\', "/");
    let mut uri = String::from("file://");
    if let Some(unc) = text.strip_prefix("//") {
        text = unc.to_string();
    } else if !text.starts_with('/') {
        uri.push('/');
    }
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

/// Whether two paths are the same file name. Windows ignores the case.
pub fn same(one: &Path, two: &Path) -> bool {
    let shape = |path: &Path| {
        let text = path.to_string_lossy().replace('\\', "/");
        if has_drive(&text) {
            text.to_lowercase()
        } else {
            text
        }
    };
    shape(one) == shape(two)
}

fn has_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() > 1 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        if first == b'%' {
            let hex = std::str::from_utf8(tail.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(first);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{from_path, same, to_path};

    #[test]
    fn paths_go_there_and_back() {
        for text in ["/home/a b/ü.py", "c:/Work/app.py"] {
            let back = to_path(&from_path(Path::new(text))).expect("path");
            assert!(same(&back, Path::new(text)), "{back:?}");
        }
        assert!(same(Path::new("C:\\a\\B.py"), Path::new("c:/a/b.py")));
        assert!(!same(Path::new("/a/B.py"), Path::new("/a/b.py")));
        assert_eq!(to_path("untitled:1"), None);
        assert_eq!(to_path("file:///a%zz"), None);
    }
}
