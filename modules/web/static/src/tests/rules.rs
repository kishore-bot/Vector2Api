use std::path::Path;

use v2_sdk::Val;

use crate::encoding;
use crate::name;
use crate::range::{self, Range};
use crate::settings::Config;
use crate::types;

fn config(pairs: &[(&str, Val)]) -> Result<Config, v2_sdk::Error> {
    let pairs = pairs.iter().map(|(key, value)| ((*key).to_owned(), value.clone())).collect();
    Config::from_pairs(pairs, "/app")
}

#[test]
fn folders_come_from_the_section_and_its_tables() {
    let found = config(&[
        ("dir", Val::from("public")),
        ("path", Val::from("/assets")),
        ("docs", Val::from("{ dir = \"site\", path = \"/assets/docs\" }")),
    ])
    .expect("settings");
    let entries: Vec<_> = found.mounts.iter().map(|mount| (&*mount.entry, &*mount.path)).collect();
    assert!(entries.contains(&("docs", "/assets/docs")) && entries.contains(&("", "/assets")));
    assert!(found.mounts.iter().any(|mount| mount.dir == Path::new("/app/public")));
    for wrong in [
        vec![],
        vec![("path", Val::from("/a"))],
        vec![("dir", Val::from("p"))],
        vec![("dir", Val::from("p")), ("path", Val::from("/"))],
        vec![("dir", Val::from("p")), ("path", Val::from("/a/"))],
        vec![("dir", Val::from("p")), ("colour", Val::Int(1))],
        vec![("docs", Val::from("{ dir = \"d\" }"))],
    ] {
        assert!(config(&wrong).is_err(), "{wrong:?}");
    }
}

#[test]
fn a_hidden_or_odd_name_is_not_served() {
    assert!(name::servable("x/y z.js"));
    for bad in ["", ".env", "x/.git/config", "c:x", "a//b"] {
        assert!(!name::servable(bad), "{bad}");
    }
}

#[test]
fn one_range_is_served_and_others_are_ignored() {
    assert_eq!(range::of(Some("bytes=0-3"), 10), Range::Part(0, 4));
    assert_eq!(range::of(Some("bytes=8-99"), 10), Range::Part(8, 2));
    assert_eq!(range::of(Some("bytes=-3"), 10), Range::Part(7, 3));
    assert_eq!(range::of(Some("bytes=10-"), 10), Range::Outside);
    assert_eq!(range::of(Some("bytes=-1"), 0), Range::Outside);
    for ignored in [None, Some("bytes=0-1,3-4"), Some("items=0-1"), Some("bytes=5-2"), Some("bytes=a-")] {
        assert_eq!(range::of(ignored, 10), Range::Whole, "{ignored:?}");
    }
}

#[test]
fn packed_files_types_and_hashes() {
    let taken: Vec<_> = encoding::taken(Some("gzip, br;q=0, zstd;q=0.5")).map(|(coding, _)| coding).collect();
    assert_eq!(taken, ["zstd", "gzip"]);
    assert_eq!(encoding::taken(None).count(), 0);
    assert_eq!(types::of("a/b.WOFF2"), "font/woff2");
    assert_eq!(types::of("app.js.gz"), "application/octet-stream");
    assert!(types::hashed("x/app.3f9a2b1c.js") && types::hashed("app-0123456789ab.css"));
    for plain in ["app.js", "app.deadbeef.js", "app.3f9a.js", "3f9a2b1c.js"] {
        assert!(!types::hashed(plain), "{plain}");
    }
}
