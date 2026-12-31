//! Puts the pages of `docs/` into the program, so that the tool `guide` speaks of
//! exactly the version it came with.

use std::fmt::Write as _;
use std::path::PathBuf;

fn main() {
    let docs = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("set by cargo")).join("../../../docs");
    println!("cargo:rerun-if-changed={}", docs.display());
    let mut pages: Vec<PathBuf> = std::fs::read_dir(&docs)
        .expect("docs")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|end| end == "md"))
        .collect();
    pages.sort();
    let mut out = String::from("/// Name and text of every page.\npub(crate) static PAGES: &[(&str, &str)] = &[\n");
    for page in pages {
        let name = page.file_stem().expect("a name").to_string_lossy().into_owned();
        // The list of the pages, and how the engine is built, are for people.
        if matches!(name.as_str(), "README" | "architecture") {
            continue;
        }
        println!("cargo:rerun-if-changed={}", page.display());
        let path = page.canonicalize().expect("a page");
        writeln!(out, "    ({name:?}, include_str!({:?})),", path.display().to_string()).expect("a text");
    }
    out.push_str("];\n");
    let target = PathBuf::from(std::env::var("OUT_DIR").expect("set by cargo")).join("pages.rs");
    std::fs::write(target, out).expect("written");
}
