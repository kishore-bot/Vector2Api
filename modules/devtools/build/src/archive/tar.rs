//! A `.tar.gz`, written by hand: a head of 512 bytes for each entry (POSIX ustar), and
//! for a name that does not fit a `pax` entry before it.

use std::collections::BTreeSet;
use std::io::Write;

use flate2::{Compression, GzBuilder};

use super::{Content, Entry, copy};

const BLOCK: usize = 512;
const NAME: usize = 100;

pub fn write<W: Write>(content: &Content, top: &str, time: u64, level: u32, out: W) -> Result<W, String> {
    let failed = |error: std::io::Error| format!("cannot write the package: {error}");
    // No name and no time in the head of gzip.
    let mut out = GzBuilder::new().write(out, Compression::new(level));
    let mut folders = BTreeSet::new();
    let put = |out: &mut dyn Write, path: &str, kind: u8, size: u64, target: &str, program: bool| {
        head(path, kind, size, target, program, time).and_then(|bytes| out.write_all(&bytes).map_err(failed))
    };
    for (rel, entry) in content {
        let path = format!("{top}/{rel}");
        // Each folder before what is in it, so that it gets its rights.
        for (at, _) in path.match_indices('/') {
            if folders.insert(path[..at].to_owned()) {
                put(&mut out, &format!("{}/", &path[..at]), b'5', 0, "", true)?;
            }
        }
        match entry {
            Entry::File { from, size, sha256, program } => {
                put(&mut out, &path, b'0', *size, "", *program)?;
                copy(from, sha256, &mut out)?;
                out.write_all(&padding(*size)).map_err(failed)?;
            }
            Entry::Link(target) => put(&mut out, &path, b'2', 0, target, true)?,
            Entry::Folder => put(&mut out, &format!("{path}/"), b'5', 0, "", true)?,
        }
    }
    out.write_all(&[0; 2 * BLOCK]).map_err(failed)?;
    out.finish().map_err(failed)
}

fn padding(size: u64) -> Vec<u8> {
    vec![0; (BLOCK - size as usize % BLOCK) % BLOCK]
}

/// The head of one entry, with a `pax` entry before it when a name is long or not ASCII.
fn head(path: &str, kind: u8, size: u64, target: &str, program: bool, time: u64) -> Result<Vec<u8>, String> {
    let fits = |text: &str| text.len() <= NAME && text.is_ascii();
    let mut out = Vec::new();
    if !fits(path) || !fits(target) {
        let mut more = String::new();
        for (key, value) in [("path", path), ("linkpath", target)].into_iter().filter(|(_, value)| !fits(value)) {
            more.push_str(&record(key, value));
        }
        out.extend(block("PaxHeader", b'x', more.len() as u64, "", false, time)?);
        out.extend(more.as_bytes());
        out.extend(padding(more.len() as u64));
    }
    let short = |text: &str| -> String { text.chars().filter(char::is_ascii).take(NAME).collect() };
    out.extend(block(&short(path), kind, size, &short(target), program, time)?);
    Ok(out)
}

/// `LENGTH key=value\n`, where the length counts itself.
fn record(key: &str, value: &str) -> String {
    let rest = key.len() + value.len() + 3;
    let mut length = rest + 1;
    while length != rest + length.to_string().len() {
        length = rest + length.to_string().len();
    }
    format!("{length} {key}={value}\n")
}

fn block(path: &str, kind: u8, size: u64, target: &str, program: bool, time: u64) -> Result<[u8; BLOCK], String> {
    let mut block = [0; BLOCK];
    let mut put = |at: usize, text: &[u8]| block[at..at + text.len()].copy_from_slice(text);
    let mode = if program { "0000755" } else { "0000644" };
    let size = format!("{size:011o}");
    if size.len() > 11 {
        return Err(format!("{path} is too long for the package"));
    }
    put(0, path.as_bytes());
    put(100, mode.as_bytes());
    // Owner and group: root, by number and by name.
    put(108, b"0000000");
    put(116, b"0000000");
    put(124, size.as_bytes());
    put(136, format!("{time:011o}").as_bytes());
    put(148, b"        ");
    put(156, &[kind]);
    put(157, target.as_bytes());
    put(257, b"ustar\x0000");
    put(265, b"root");
    put(297, b"root");
    let sum: u32 = block.iter().map(|byte| u32::from(*byte)).sum();
    block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    Ok(block)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_length_of_a_record_counts_itself() {
        for size in [1, 80, 88, 89, 90, 91, 92, 93, 985, 990, 995] {
            let text = super::record("path", &"x".repeat(size));
            assert_eq!(text.split(' ').next().unwrap().parse::<usize>().unwrap(), text.len());
        }
    }
}
