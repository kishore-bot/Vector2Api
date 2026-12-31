//! What the next commit holds is judged by what it holds, not by the files on disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::review::{Options, review};

/// A repository of this test only, removed at the end.
struct Repo(PathBuf);

impl Repo {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("v2-core-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("repo")).expect("folder");
        let at = Self(path);
        at.git(&["init", "-q"]);
        at
    }

    fn root(&self) -> PathBuf {
        self.0.join("repo")
    }

    fn write(&self, path: &str, text: &str) {
        let full = self.root().join(path);
        fs::create_dir_all(full.parent().expect("parent")).expect("folders");
        fs::write(full, text).expect("write");
    }

    fn git(&self, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(["-c", "core.autocrlf=false", "-C"])
            .arg(self.root())
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .expect("git");
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "x"]);
    }

    fn staged(&self) -> Vec<&'static str> {
        let options = Options { staged: true, base: None };
        let found = review(&self.root(), &self.0.join("home"), &options).expect("review");
        let mut ids: Vec<&str> = found.findings.iter().map(|one| one.rule.id).collect();
        ids.sort_unstable();
        ids
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const MONOLITH: &str = "[shape]\nkind = \"monolith\"\n";
const INSIDE: &str = "from features.payments.repo import Repo\n";

fn app(name: &str, under: &str) -> Repo {
    let repo = Repo::new(name);
    repo.write(&format!("{under}features/payments/repo.py"), "class Repo:\n    pass\n");
    repo.write(&format!("{under}features/orders/unit.py"), "x = 1\n");
    repo.commit();
    repo
}

#[test]
fn a_shape_on_disk_only_does_not_switch_the_border_rules_off() {
    for under in ["", "services/shop/"] {
        let repo = app(&format!("shape-disk{}", under.len()), under);
        repo.write(&format!("{under}features/orders/unit.py"), INSIDE);
        repo.git(&["add", "-A"]);
        repo.write(&format!("{under}vector.toml"), MONOLITH);
        assert_eq!(repo.staged(), ["border.import"], "{under}");
    }
}

#[test]
fn the_shape_of_the_commit_counts() {
    let repo = app("shape-index", "");
    repo.write("features/orders/unit.py", INSIDE);
    repo.write("vector.toml", MONOLITH);
    repo.git(&["add", "-A"]);
    fs::remove_file(repo.root().join("vector.toml")).expect("only on disk");
    assert!(!repo.staged().contains(&"border.import"));
}

#[test]
fn a_feature_that_is_only_deleted_on_disk_is_still_one() {
    let repo = app("feature-gone", "");
    repo.write("features/orders/unit.py", INSIDE);
    repo.git(&["add", "-A"]);
    fs::remove_dir_all(Path::new(&repo.root()).join("features/payments")).expect("only on disk");
    assert_eq!(repo.staged(), ["border.import"]);
}
