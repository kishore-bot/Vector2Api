use std::fs;

use super::{ConfigAction, run};

const SECRET: &str = "s3cr3t-value-77";

const FILE: &str = "[server]
port = 9000

[shop]
currency = \"EUR\"
api_key = \"s3cr3t-value-77\"
mirror = \"https://me:s3cr3t-value-77@host\"
nodes = [{ host = \"a\", password = \"s3cr3t-value-77\" }]

[shop.deep.er]
token = \"s3cr3t-value-77\"

[flavors.uat.server]
port = 9100

[flavors.uat.shop]
api_key = \"s3cr3t-value-77-other\"
";

fn app(text: &str) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("vector.toml"), text).unwrap();
    folder
}

fn flavor(name: &str) -> String {
    name.into()
}

fn text(folder: &tempfile::TempDir, action: &ConfigAction) -> String {
    let out = match run(action, folder.path()) {
        Ok((text, _)) => text,
        Err(text) => text,
    };
    assert!(!out.contains(SECRET) && !out.contains("s3cr3t"), "a secret is printed:\n{out}");
    out
}

#[test]
fn show_says_the_value_and_where_it_comes_from() {
    let folder = app(FILE);
    let out = text(&folder, &ConfigAction::Show { flavor: flavor("uat") });
    for line in [
        "  port = 9100  (flavor, vector.toml line 14)",
        "  host = \"127.0.0.1\"  (default)",
        "  currency = \"EUR\"  (vector.toml line 5)",
        "  api_key = <REDACTED>  (flavor, vector.toml line 17)",
        "  mirror = <REDACTED>  (vector.toml line 7)",
        "  deep.er.token = <REDACTED>  (vector.toml line 11)",
        "[shop]  (of the app or a module",
    ] {
        assert!(out.contains(line), "{line} is not in:\n{out}");
    }
    assert!(out.contains("password = <REDACTED>"), "{out}");
}

#[test]
fn explain_shows_every_layer() {
    let folder = app(FILE);
    let out = text(&folder, &ConfigAction::Explain { key: "server.port".into(), flavor: flavor("uat") });
    for line in [
        "server.port = 9100  (from flavor, vector.toml line 14, flavor uat)",
        "default:  8443",
        "file:     9000  (vector.toml line 2)",
        "flavor:   9100  (vector.toml line 14)",
        "vault:    not set",
    ] {
        assert!(out.contains(line), "{line} is not in:\n{out}");
    }
    let out = text(&folder, &ConfigAction::Explain { key: "shop.api_key".into(), flavor: flavor("dev") });
    assert!(out.contains("shop.api_key = <REDACTED>") && out.contains("not known here"), "{out}");
    let out = text(&folder, &ConfigAction::Explain { key: "shop.nothing".into(), flavor: flavor("dev") });
    assert!(out.contains("there is no setting shop.nothing"), "{out}");
    let out = text(&folder, &ConfigAction::Explain { key: "port".into(), flavor: flavor("dev") });
    assert!(out.contains("section.key"), "{out}");
}

#[test]
fn diff_says_that_two_secrets_differ_and_no_more() {
    let folder = app(FILE);
    let out = text(&folder, &ConfigAction::Diff { first: flavor("dev"), second: flavor("uat") });
    assert!(out.contains("server.port: 9000 -> 9100"), "{out}");
    assert!(out.contains("shop.api_key: differs (both hidden)"), "{out}");
    assert!(!out.contains("shop.currency"), "{out}");
    let same = text(&folder, &ConfigAction::Diff { first: flavor("dev"), second: flavor("dev") });
    assert_eq!(same, "dev and dev have the same settings");
}

#[test]
fn a_vault_value_is_named_and_never_opened() {
    let folder = app("");
    // Sealed by nobody: reading it would fail, and there is no key.
    let sealed = "[dev]\n\"mail.password\" = \"v2:00:AAAA\"\n";
    fs::write(folder.path().join("secrets.toml"), sealed).unwrap();
    let out = text(&folder, &ConfigAction::Show { flavor: flavor("dev") });
    assert!(out.contains("  password = <REDACTED>  (vault (secrets.toml))"), "{out}");
}

#[test]
fn a_broken_line_with_a_password_is_not_quoted() {
    let folder = app(&format!("[db]\npassword = \"{SECRET}\nport = 1\n"));
    for action in [
        ConfigAction::Show { flavor: flavor("dev") },
        ConfigAction::Explain { key: "db.password".into(), flavor: flavor("dev") },
        ConfigAction::Check { flavor: None, json: false },
        ConfigAction::Check { flavor: None, json: true },
    ] {
        let out = text(&folder, &action);
        assert!(out.contains("Invalid TOML"), "{out}");
    }
}

#[test]
fn check_fails_on_a_broken_rule_and_passes_a_good_file() {
    let good = app("[server]\nport = 9000\n[shop]\ncurrency = \"EUR\"\n");
    let (out, failed) = run(&ConfigAction::Check { flavor: None, json: false }, good.path()).unwrap();
    assert!(!failed && out.contains("ok: no problem") && out.contains("[shop]"), "{out}");
    let bad = app(&format!("[server]\nport = 99999\n[shop]\nsecret = \"{SECRET}\"\n"));
    let (out, failed) = run(&ConfigAction::Check { flavor: None, json: true }, bad.path()).unwrap();
    assert!(failed && !out.contains(SECRET), "{out}");
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["findings"][0]["level"], "error");
    // Release needs a certificate: a rule of the engine, not of the file's form.
    let (out, failed) = run(&ConfigAction::Check { flavor: Some(flavor("release")), json: false }, good.path()).unwrap();
    assert!(failed && out.contains("server.cert"), "{out}");
}

#[test]
fn a_table_that_a_flavor_gives_again_says_so() {
    let folder = app("[db.logs]\nhost = \"a\"\nport = 1\n[flavors.uat.db.logs]\nhost = \"b\"\n");
    let out = text(&folder, &ConfigAction::Show { flavor: flavor("uat") });
    assert!(out.contains("logs.port = not set  (not set: the flavor replaces the table that holds it)"), "{out}");
}

#[test]
fn check_does_not_call_the_advisor_section_unchecked() {
    let folder = app("[advisor]\nprovider = \"off\"\n[shop]\ncurrency = \"EUR\"\n");
    let (out, _) = run(&ConfigAction::Check { flavor: None, json: true }, folder.path()).unwrap();
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["not_checked"], serde_json::json!(["shop"]), "{out}");
}
