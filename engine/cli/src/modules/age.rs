//! Which version is newer, and the versions of the wheels in a folder.

use std::fs;
use std::path::Path;

/// The version of the wheel `dist` in `folder`, from its file name.
pub(crate) fn wheel_version(folder: &Path, dist: &str) -> Option<String> {
    let prefix = format!("{}-", dist.replace('-', "_"));
    let found: Vec<String> = fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let rest = name.strip_suffix(".whl")?.strip_prefix(&prefix)?;
            let version = rest.split('-').next()?;
            let plain = |c: char| c.is_ascii_alphanumeric() || ".+!_".contains(c);
            (version.starts_with(|c: char| c.is_ascii_digit()) && version.chars().all(plain))
                .then(|| version.to_owned())
        })
        .collect();
    found.into_iter().max_by_key(|version| by_age(version))
}

/// The parts of a version in their order: numbers as numbers, and a test version
/// (`2.0.0b9`) before the one without a letter (`2.0.0`).
pub(crate) fn by_age(version: &str) -> Vec<(u8, u64, String)> {
    let mut parts = Vec::new();
    let mut rest = version;
    while let Some(first) = rest.chars().next() {
        let digits = first.is_ascii_digit();
        let end = rest.find(|c: char| c.is_ascii_digit() != digits || c == '.').unwrap_or(rest.len()).max(1);
        let (part, more) = rest.split_at(end);
        match part {
            "." => {}
            _ if digits => parts.push((3, part.parse().unwrap_or(u64::MAX), String::new())),
            // `+local` and `.post` come after the plain version, letters before it.
            _ => parts.push((if part.starts_with(['+', 'p']) { 2 } else { 0 }, 0, part.to_owned())),
        }
        rest = more;
    }
    parts.push((1, 0, String::new()));
    parts
}

#[cfg(test)]
mod tests {
    use super::by_age;

    #[test]
    fn a_newer_version_comes_after_an_older_one() {
        let order = ["1.9.0", "2.0.0a3", "2.0.0b9", "2.0.0b10", "2.0.0rc1", "2.0.0", "2.0.0.post1", "2.0.1b1", "2.0.1", "2.0.10"];
        assert!(order.windows(2).all(|pair| by_age(pair[0]) < by_age(pair[1])), "{order:?}");
    }
}
