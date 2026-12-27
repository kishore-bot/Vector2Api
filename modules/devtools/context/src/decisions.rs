//! Why the project is as it is: `docs/decisions/0003-refunds-are-jobs.md`, with
//! a TOML head between two `+++` lines, as in 1.0.0.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use v2_devtools_core::{credentials, escape};

use crate::search;

const FOLDER: &str = "docs/decisions";
const MOST_FILES: usize = 1_000;
const MOST_BYTES: u64 = 16 * 1024;

/// The decision files with their number. A link is not read.
fn files(root: &Path) -> Vec<(u32, PathBuf)> {
    let folder = root.join(FOLDER);
    let link = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|info| info.is_symlink());
    if link(&root.join("docs")) || link(&folder) {
        return Vec::new();
    }
    let mut found: Vec<(u32, PathBuf)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let plain = entry.file_type().is_ok_and(|kind| kind.is_file());
            plain && entry.metadata().is_ok_and(|info| info.len() <= MOST_BYTES)
        })
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let number = name.strip_suffix(".md")?.split_once('-')?.0.parse().ok()?;
            Some((number, entry.path()))
        })
        .take(MOST_FILES)
        .collect();
    found.sort();
    found
}

fn parse(text: &str) -> Option<(toml::Table, &str)> {
    let rest = text.strip_prefix("+++")?;
    let (head, why) = rest.split_once("\n+++")?;
    Some((head.parse().ok()?, why.trim()))
}

pub fn list(root: &Path, words: &str) -> String {
    let asked = search::words(words);
    let all: Vec<(u32, toml::Table, String)> = files(root)
        .into_iter()
        .filter_map(|(number, path)| {
            let text = std::fs::read_to_string(path).ok()?.replace("\r\n", "\n");
            let (head, why) = parse(&text)?;
            Some((number, head, why.to_owned()))
        })
        .collect();
    let replaced: Vec<&str> =
        all.iter().filter_map(|(_, head, _)| head.get("replaces")?.as_str()).collect();
    let out: Vec<String> = all
        .iter()
        .filter_map(|(number, head, why)| {
            let number = format!("{number:04}");
            if replaced.contains(&number.as_str()) {
                return None;
            }
            let title = head.get("title")?.as_str()?;
            let found = search::words(&format!("{title} {why}"));
            let fits = asked.is_empty() || asked.iter().any(|word| found.contains(word));
            let why: String = why.chars().take(400).collect();
            fits.then(|| format!("{number} {}: {}", escape(title), escape(&why)))
        })
        .collect();
    match out.is_empty() {
        true => "no decision is written down".to_owned(),
        false => out.join("\n"),
    }
}

/// Year, month and day of a count of days since 1970.
pub fn date(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let (era, day) = (z / 146_097, z % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let of_year = day - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let number = of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    (era * 400 + year + u64::from(month <= 2), month, number)
}

fn slug(title: &str) -> String {
    let words: Vec<String> = title
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    let mut slug = words.join("-");
    slug.truncate(60);
    slug.trim_end_matches('-').to_owned()
}

/// Writes a new file and never over an old one.
pub fn write(root: &Path, title: &str, why: &str, replaces: &str) -> Result<String, String> {
    let slug = slug(title);
    if slug.is_empty() || title.chars().count() > 120 || title.chars().any(char::is_control) {
        return Err("give a title of one line, up to 120 characters".into());
    }
    if why.is_empty() || why.len() > 4_000 || why.contains('\0') {
        return Err("say why, in up to 4000 characters".into());
    }
    let all = format!("{title}\n{why}");
    if credentials::redact(&all) != all {
        return Err("remove what looks like a secret".into());
    }
    let files = files(root);
    if !replaces.is_empty() && !files.iter().any(|(n, _)| format!("{n:04}") == replaces) {
        return Err(format!("there is no decision {}", escape(replaces)));
    }
    for part in ["docs", FOLDER] {
        if std::fs::symlink_metadata(root.join(part)).is_ok_and(|info| info.is_symlink()) {
            return Err(format!("{part} is a link; nothing is written through it"));
        }
    }
    let number = files.last().map_or(1, |(number, _)| number + 1);
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    let (year, month, day) = date(seconds / 86_400);
    let mut head = toml::Table::new();
    head.insert("title".into(), title.into());
    head.insert("date".into(), format!("{year:04}-{month:02}-{day:02}").into());
    if !replaces.is_empty() {
        head.insert("replaces".into(), replaces.into());
    }
    let name = format!("{FOLDER}/{number:04}-{slug}.md");
    let text = format!("+++\n{head}+++\n\n{why}\n");
    let written = std::fs::create_dir_all(root.join(FOLDER)).and_then(|()| {
        let path = root.join(&name);
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        file.write_all(text.as_bytes())
    });
    written.map_err(|error| format!("cannot write {name}: {error}"))?;
    Ok(format!("wrote {name}. The person sees it in the diff"))
}
