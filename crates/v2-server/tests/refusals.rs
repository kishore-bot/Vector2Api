//! The binary refuses to start with a manifest it should not serve, and says
//! why. Serving itself is tested from Python against real PostgreSQL, next to
//! the Python-hosted server (`tests/test_native_server.py`).

use std::path::PathBuf;
use std::process::Command;

use v2_server::manifest::{FORMAT, VERSION, sha256_hex};

const BINARY: &str = env!("CARGO_BIN_EXE_vector2-server");

fn manifest(name: &str, routes: &str, flavor: &str, auth: &str) -> PathBuf {
    let body = format!(
        r#"{{"app":"app.py","flavor":"{flavor}",
        "server":{{"host":"127.0.0.1","port":0,"cert":null,"key":null}},
        "limits":{{"max_connections":10,"max_streams_per_connection":10,"max_inflight":10,
            "max_memory":null,"tenant_inflight":null,"tenant_rate":null,"tenant_burst":20,
            "max_header_bytes":16384,"max_body_bytes":1024,"handshake_timeout":10,
            "idle_timeout":30,"request_deadline":30,"write_timeout":10,"drain":10}},
        "auth":{auth},"database":null,"routes":[{routes}],"missing":[],"warnings":[]}}
"#
    );
    let path =
        std::env::temp_dir().join(format!("v2-server-{name}-{}.manifest", std::process::id()));
    let file = format!(
        "{FORMAT} {VERSION} sha256:{}\n{body}",
        sha256_hex(body.as_bytes())
    );
    std::fs::write(&path, file).unwrap();
    path
}

fn start(path: &PathBuf, extra: &[&str]) -> (bool, String) {
    let output = Command::new(BINARY)
        .arg(path)
        .args(extra)
        .env_remove("VECTOR_FLAVOR")
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

const PYTHON: &str = r#"{"name":"Orders.create","method":"POST","path":"/orders","public":true,
    "allow":null,"essential":false,"gate":null,"page":null,"row":null,
    "reason":"it runs a Python handler"}"#;

#[test]
fn refuses_python_routes_without_allow_partial() {
    let path = manifest("partial", PYTHON, "dev", "null");
    let (ok, error) = start(&path, &[]);
    assert!(!ok);
    assert!(
        error.contains("POST /orders (Orders.create): it runs a Python handler"),
        "{error}"
    );
    assert!(error.contains("--allow-partial"), "{error}");
    // Allowed, it goes on to the next thing it needs. Dev with no
    // certificate at all would make one and serve, so give half a pair.
    let (ok, error) = start(&path, &["--allow-partial", "--cert", "cert.pem"]);
    assert!(!ok);
    assert!(error.contains("give --cert and --key"), "{error}");
    let _ = std::fs::remove_file(path);
}

#[test]
fn other_flavors_need_a_certificate() {
    let path = manifest("no-cert", "", "release", "null");
    let (ok, error) = start(&path, &[]);
    assert!(!ok);
    assert!(
        error.contains("release needs a certificate. Set cert and key in [flavors.release.server]"),
        "{error}"
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn refuses_a_changed_or_missing_file() {
    let path = manifest("changed", "", "dev", "null");
    let mut bytes = std::fs::read(&path).unwrap();
    let last = bytes.len() - 3;
    bytes[last] ^= 1;
    std::fs::write(&path, bytes).unwrap();
    let (ok, error) = start(&path, &[]);
    assert!(!ok && error.contains("changed after export"), "{error}");

    let (ok, error) = start(&PathBuf::from("/nothing/here.manifest"), &[]);
    assert!(!ok && error.contains("cannot read"), "{error}");
    let _ = std::fs::remove_file(path);
}

#[test]
fn explains_its_options() {
    let output = Command::new(BINARY).arg("--help").output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("usage: vector2-server MANIFEST"));
}

#[test]
fn fixed_tokens_are_for_dev_only() {
    let tokens = format!(
        r#"{{"kind":"tokens","tokens":[{{"sha256":"{}","tenant":"blue","permissions":[]}}]}}"#,
        sha256_hex(b"blue")
    );
    let path = manifest("tokens", "", "release", &tokens);
    let (ok, error) = start(&path, &[]);
    assert!(!ok && error.contains("for the dev flavor only"), "{error}");
    let _ = std::fs::remove_file(path);
}
