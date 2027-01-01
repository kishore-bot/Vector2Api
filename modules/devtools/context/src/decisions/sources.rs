//! Hashes of declarations read from Python source without importing the app.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use sha2::{Digest, Sha256};
use v2_devtools_core::{change::hex, python};

#[derive(Default)]
pub(super) struct Sources {
    qualified: BTreeMap<String, Option<String>>,
    short: BTreeMap<String, Option<String>>,
}

impl Sources {
    pub(super) fn read(root: &Path) -> io::Result<Self> {
        let mut found = Self::default();
        let (_, complete) = crate::index::sources(root, |path, text| found.add(path, text))?;
        if !complete {
            return Err(io::Error::other("the project exceeds the decision source scan limit"));
        }
        Ok(found)
    }

    pub(super) fn add(&mut self, path: &str, text: &str) {
        let Ok(module) = python::read(text) else { return };
        let Some(path) = path.strip_suffix(".py") else { return };
        let path = path.strip_suffix("/__init__").unwrap_or(path).replace('/', ".");
        for decl in module.decls {
            let Some(source) = text.get(decl.source) else { continue };
            let hash = hex(&Sha256::digest(source.replace("\r\n", "\n").as_bytes()));
            let qualified = format!("{path}.{}", decl.name);
            record(&mut self.qualified, qualified, hash.clone());
            record(&mut self.short, decl.name, hash);
        }
    }

    pub(super) fn find(&self, name: &str) -> Result<&str, String> {
        match self.qualified.get(name).or_else(|| self.short.get(name)) {
            Some(Some(hash)) => Ok(hash),
            Some(None) => Err(format!("{name} names several declarations. Use its module and name")),
            None => Err(format!("there is no declaration {name}. Name a class or function")),
        }
    }
}

fn record(map: &mut BTreeMap<String, Option<String>>, name: String, hash: String) {
    map.entry(name).and_modify(|found| *found = None).or_insert(Some(hash));
}
