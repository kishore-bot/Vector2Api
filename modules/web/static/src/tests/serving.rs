use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use crate::answer::{self, Asked, Body};
use crate::cache::Cache;
use crate::open;
use crate::settings::{Config, Mount};

/// A folder `public` with a secret beside it, removed at the end.
struct Site(PathBuf);

impl Site {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("v2-static-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("public")).expect("folder");
        fs::write(root.join("secret"), "no").expect("file");
        fs::write(root.join("public/.env"), "no").expect("file");
        fs::write(root.join("public/a.txt"), "hello").expect("file");
        Self(root)
    }

    fn config(&self, small: u64) -> Config {
        let mount = Mount { entry: String::new(), path: "/a".into(), dir: self.0.join("public") };
        Config { mounts: vec![mount], memory: 1 << 20, small }
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
#[test]
fn nothing_outside_the_folder_or_hidden_is_opened() {
    let site = Site::new("out");
    let public = site.0.join("public");
    symlink("../secret", public.join("out")).expect("link");
    symlink(site.0.join("secret"), public.join("absolute")).expect("link");
    symlink(".env", public.join("hidden")).expect("link");
    symlink("a.txt", public.join("in")).expect("link");
    for name in ["../secret", "out", "absolute", "hidden", ".", "missing"] {
        assert!(open::file(&public, name).is_none(), "{name}");
    }
    assert!(open::file(&public, "in").is_some());
}

fn get(site: &Site, small: u64, cache: &Cache, asked: &Asked, name: &str) -> answer::Answer {
    let config = site.config(small);
    answer::of(&config, cache, &config.mounts[0], name, asked).expect("a file")
}

fn header<'a>(answer: &'a answer::Answer, name: &str) -> Option<&'a str> {
    answer.headers.iter().find(|(key, _)| *key == name).map(|(_, value)| &**value)
}

#[test]
fn marks_ranges_packed_files_and_changes() {
    let site = Site::new("serve");
    let cache = Cache::new(1 << 20);
    let first = get(&site, 100, &cache, &Asked::default(), "a.txt");
    assert!(matches!(&first.body, Body::Bytes(bytes) if bytes == b"hello"));
    let etag = header(&first, "etag").expect("etag").to_owned();
    let same = Asked { if_none_match: Some(format!("W/{etag}")), ..Asked::default() };
    assert_eq!(get(&site, 100, &cache, &same, "a.txt").status, 304);
    let part = Asked { range: Some("bytes=1-2".into()), ..Asked::default() };
    let part = get(&site, 100, &cache, &part, "a.txt");
    assert!(part.status == 206 && matches!(&part.body, Body::Bytes(bytes) if bytes == b"el"));
    assert_eq!(header(&part, "content-range"), Some("bytes 1-2/5"));
    // A big file is a flow, and HEAD opens none.
    assert!(matches!(get(&site, 1, &cache, &Asked::default(), "a.txt").body, Body::Flow(_, 0, 5)));
    let head = Asked { head: true, ..Asked::default() };
    let head = get(&site, 100, &cache, &head, "a.txt");
    assert!(matches!(head.body, Body::None));
    assert_eq!(header(&head, "content-length"), Some("5"));

    fs::write(site.0.join("public/a.txt.gz"), "packed").expect("file");
    let gzip = Asked { accept_encoding: Some("gzip".into()), ..Asked::default() };
    let packed = get(&site, 100, &cache, &gzip, "a.txt");
    assert_eq!(header(&packed, "content-encoding"), Some("gzip"));
    assert_eq!(header(&packed, "content-type"), Some("text/plain; charset=utf-8"));
    assert_ne!(header(&packed, "etag"), Some(&*etag));

    fs::write(site.0.join("public/a.txt"), "changed!").expect("file");
    let again = get(&site, 100, &cache, &Asked::default(), "a.txt");
    assert!(matches!(&again.body, Body::Bytes(bytes) if bytes == b"changed!"));
}
