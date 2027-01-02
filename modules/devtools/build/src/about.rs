//! `about.json`: what the package is, with the hash of every file. `sbom.json`: the
//! packages inside, in the form of CycloneDX.

use serde_json::{Value as Json, json};

use crate::archive::{Content, Entry};
use crate::stage::packages::Installed;

pub struct About<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub flavor: &'a str,
    pub platform: &'a str,
    pub python: &'a str,
    pub modules: &'a [String],
    pub packages: &'a [Installed],
    /// None: 2.28, as the wheels of the engine.
    pub glibc: Option<&'a str>,
}

impl About<'_> {
    /// The hashes find a damaged file. They stop nobody who changes the package:
    /// for that, compare the hash of the whole file with the one that `build` said.
    pub fn about(&self, content: &Content) -> String {
        let files: serde_json::Map<String, Json> = content
            .iter()
            .filter_map(|(rel, entry)| match entry {
                Entry::File { sha256, .. } => Some((rel.clone(), json!(sha256))),
                Entry::Link(target) => Some((rel.clone(), json!({"link": target}))),
                Entry::Folder => None,
            })
            .collect();
        let engine = self.packages.iter().find(|one| one.name == "vector2api").map(|one| one.version.as_str());
        let packages: serde_json::Map<String, Json> = self.packages.iter().map(|one| (one.name.clone(), json!(one.version))).collect();
        let mut about = json!({
            "format": 1, "name": self.name, "version": self.version, "flavor": self.flavor, "platform": self.platform,
            "python": self.python, "engine": engine, "modules": self.modules, "packages": packages, "files": files,
        });
        if let Some(glibc) = self.glibc {
            about["needs"] = json!(glibc);
        }
        format!("{about:#}\n")
    }

    pub fn sbom(&self) -> String {
        let mut parts = vec![json!({
            "type": "platform", "bom-ref": format!("python@{}", self.python), "name": "python", "version": self.python,
            "licenses": [{"expression": "Python-2.0"}], "purl": format!("pkg:generic/python@{}", self.python),
        })];
        for one in self.packages {
            let purl = format!("pkg:pypi/{}@{}", one.name, one.version.replace('+', "%2B"));
            let mut part = json!({"type": "library", "bom-ref": purl, "name": one.name, "version": one.version, "purl": purl});
            if !one.license.is_empty() {
                // A name as the author wrote it: it need not be one of SPDX.
                part["licenses"] = json!([{"license": {"name": one.license}}]);
            }
            parts.push(part);
        }
        let own = format!("{}@{}", self.name, self.version);
        let depends: Vec<&Json> = parts.iter().map(|part| &part["bom-ref"]).collect();
        let bom = json!({
            "$schema": "http://cyclonedx.org/schema/bom-1.6.schema.json", "bomFormat": "CycloneDX", "specVersion": "1.6", "version": 1,
            "metadata": {"component": {"type": "application", "bom-ref": own, "name": self.name, "version": self.version}},
            "components": parts, "dependencies": [{"ref": own, "dependsOn": depends}],
        });
        format!("{bom:#}\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_has_its_hash_and_every_package_its_place() {
        let packages = [Installed { name: "vector2api".into(), version: "2.0.0b3".into(), license: "Apache-2.0".into(), ..Installed::default() }];
        let modules = ["db".to_owned()];
        let about = About { name: "shop", version: "1", flavor: "release", platform: "linux-x86_64", python: "3.15.3", modules: &modules, packages: &packages, glibc: None };
        let content = Content::from([("app/a.py".into(), Entry::File { from: "x".into(), size: 1, sha256: "ab".into(), program: false })]);
        let read: Json = serde_json::from_str(&about.about(&content)).unwrap();
        assert_eq!((&read["files"]["app/a.py"], &read["engine"], read.get("needs")), (&json!("ab"), &json!("2.0.0b3"), None));
        let bom: Json = serde_json::from_str(&about.sbom()).unwrap();
        assert_eq!(bom["components"][1]["purl"], "pkg:pypi/vector2api@2.0.0b3");
        assert_eq!(bom["dependencies"][0]["dependsOn"].as_array().unwrap().len(), 2);
    }
}
