//! `VECTOR_KEY_FILE`. One test, alone in its program, because it changes the
//! environment.

use std::env;

use v2_config::{KEY_FILE_VARIABLE, Vault};

#[test]
fn an_empty_variable_counts_as_none() {
    let (project, server) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let vault = Vault::open(project.path(), "release").unwrap();
    let given = server.path().join("release.key");
    // SAFETY: no other thread of this program reads the environment.
    unsafe { env::set_var(KEY_FILE_VARIABLE, &given) };
    assert_eq!(vault.init().unwrap(), given);
    assert!(given.exists() && !project.path().join(".vector").exists());

    // SAFETY: as above.
    unsafe { env::set_var(KEY_FILE_VARIABLE, "") };
    let own = project.path().join(".vector/keys/release.key");
    assert_eq!(vault.init().unwrap(), own);
    assert!(own.exists() && project.path().join(".vector/.gitignore").exists());
}
