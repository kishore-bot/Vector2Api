//! A file named in an answer of `vector2` is data. It is used only when it is
//! inside the project, also after links are followed.

use std::path::{Component, Path, PathBuf};

pub fn inside(root: &Path, relative: &str) -> Option<PathBuf> {
    let path = Path::new(relative);
    let plain = path
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    if !plain || relative.is_empty() {
        return None;
    }
    let joined = root.join(path);
    let real = std::fs::canonicalize(&joined).ok()?;
    let top = std::fs::canonicalize(root).ok()?;
    real.starts_with(top).then_some(joined)
}

#[cfg(test)]
mod tests {
    use super::inside;

    #[test]
    fn nothing_outside_the_project() {
        let root = std::env::temp_dir();
        let root = root.join(format!("v2-studio-inside-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a")).expect("folder");
        std::fs::write(root.join("a/b.py"), "").expect("file");
        assert!(inside(&root, "a/b.py").is_some());
        for bad in ["", "../x", "a/../../x", "/etc/passwd", "a/missing.py"] {
            assert_eq!(inside(&root, bad), None, "{bad}");
        }
    }
}
