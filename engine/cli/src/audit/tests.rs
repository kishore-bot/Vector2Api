//! The exit codes, against a local TLS server and saved answers. No internet.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tempfile::TempDir;

use super::{Server, osv, packages, run};
use crate::args_checks::Audit;
use crate::target::Target;

const LOCK: &str = r#"
[[package]]
name = "app"
version = "1.0.0"
source = { virtual = "." }

[[package]]
name = "Some_Pkg"
version = "1.2.3"
source = { registry = "https://pypi.org/simple" }

[[package]]
name = "a-fork"
version = "0.1"
source = { editable = "../fork" }

[[package]]
name = "secret-pkg"
version = "9.9"
source = { registry = "https://packages.example/simple" }
"#;

const CLEAN: &str = r#"{"results":[{}]}"#;
const BAD: &str = r#"{"results":[{"vulns":[{"id":"GHSA-aaaa-bbbb"}]}]}"#;

fn project(lock: &str) -> TempDir {
    let folder = tempfile::tempdir().expect("folder");
    std::fs::write(folder.path().join("uv.lock"), lock).expect("lock");
    std::fs::write(folder.path().join("app.py"), "").expect("app");
    folder
}

fn asked(folder: &Path) -> Audit {
    let app = folder.join("app.py").display().to_string();
    Audit { target: Target::parse(&app), offline: None, save: None }
}

/// Answers each connection with the next of `answers` (status line, body) and
/// sends back what it was asked. An empty status: it stays silent.
fn server(answers: Vec<(&'static str, String)>) -> (Server, CertificateDer<'static>, Receiver<String>) {
    let silent = answers.iter().any(|(status, _)| status.is_empty());
    let key = rcgen::KeyPair::generate().expect("key");
    let cert = rcgen::CertificateParams::new(vec!["localhost".to_owned()])
        .expect("params")
        .self_signed(&key)
        .expect("cert")
        .der()
        .clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .expect("config");
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").expect("port");
    let port = listener.local_addr().expect("address").port();
    let (heard, hears) = channel();
    thread::spawn(move || {
        for (status, body) in answers {
            let Ok((tcp, _)) = listener.accept() else { return };
            let connection = rustls::ServerConnection::new(Arc::clone(&config)).expect("connection");
            let mut stream = rustls::StreamOwned::new(connection, tcp);
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            while !whole(&request) {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&chunk[..read]),
                }
            }
            let _ = heard.send(String::from_utf8_lossy(&request).into_owned());
            if status.is_empty() {
                thread::sleep(Duration::from_secs(5));
                continue;
            }
            let head = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body.as_bytes()));
            stream.conn.send_close_notify();
            let _ = stream.flush();
        }
    });
    let tls = osv::trust(vec![cert.clone()]).expect("trust");
    // Long, so that a busy computer fails no test; short only where silence is the test.
    let patience = Duration::from_secs(if silent { 2 } else { 15 });
    let server = Server { host: "localhost".into(), port, tls, time: patience };
    (server, cert, hears)
}

fn whole(request: &[u8]) -> bool {
    let text = String::from_utf8_lossy(request);
    let Some((head, body)) = text.split_once("\r\n\r\n") else { return false };
    let length = head.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length: ")?.parse::<usize>().ok());
    body.len() >= length.unwrap_or(0)
}

/// The exit code and what was printed.
fn ran(asked: &Audit, server: Server) -> (i32, String) {
    let mut out = Vec::new();
    let code = run(asked, || Ok(server), &mut out);
    (code, String::from_utf8(out).expect("text"))
}

fn answered(body: &str) -> (i32, String, Receiver<String>) {
    let folder = project(LOCK);
    let (server, _, hears) = server(vec![("200 OK", body.to_owned())]);
    let (code, out) = ran(&asked(folder.path()), server);
    (code, out, hears)
}

#[test]
fn only_public_names_and_versions_are_sent() {
    let (code, out, hears) = answered(CLEAN);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Nothing else is sent") && out.contains("not from the public index: a-fork, secret-pkg"), "{out}");
    let request = hears.recv().expect("request");
    assert!(request.starts_with("POST /v1/querybatch ") && request.contains("user-agent: vector2-audit"), "{request}");
    let body = request.split_once("\r\n\r\n").expect("body").1;
    assert_eq!(body, r#"{"queries":[{"package":{"ecosystem":"PyPI","name":"some-pkg"},"version":"1.2.3"}]}"#);
}

#[test]
fn a_known_fault_gives_1() {
    let (code, out, _) = answered(BAD);
    assert_eq!(code, 1);
    assert!(out.contains("fault  some-pkg 1.2.3  GHSA-aaaa-bbbb"), "{out}");
}

#[test]
fn the_next_page_is_asked_for_with_its_token() {
    let folder = project(LOCK);
    let first = r#"{"results":[{"next_page_token":"t1"}]}"#;
    let (server, _, hears) = server(vec![("200 OK", first.into()), ("200 OK", BAD.into())]);
    assert_eq!(ran(&asked(folder.path()), server).0, 1);
    assert!(hears.recv().is_ok());
    assert!(hears.recv().expect("second").contains(r#""page_token":"t1""#));
}

#[test]
fn every_answer_that_is_not_whole_gives_2() {
    let large = format!("{{\"results\":[{{}}],\"x\":\"{}\"}}", "a".repeat(5 * 1024 * 1024));
    let bad = [
        ("500 Internal Server Error", CLEAN.to_owned()),
        ("302 Found", CLEAN.to_owned()),
        ("200 OK", "not json".to_owned()),
        ("200 OK", r#"{"results":[]}"#.to_owned()),
        ("200 OK", r#"{"results":[{},{}]}"#.to_owned()),
        ("200 OK", r#"{"results":[{"error":"x"}]}"#.to_owned()),
        ("200 OK", r#"{"results":[{"vulns":[{}]}]}"#.to_owned()),
        ("200 OK", large),
        ("", String::new()),
    ];
    for (status, body) in bad {
        let folder = project(LOCK);
        let (server, _, _hears) = server(vec![(status, body.clone())]);
        let (code, out) = ran(&asked(folder.path()), server);
        assert_eq!(code, 2, "{status} {}: {out}", &body[..body.len().min(40)]);
        assert!(!out.contains("known faults"), "{out}");
    }
}

#[test]
fn a_certificate_that_is_not_trusted_gives_2() {
    let folder = project(LOCK);
    let (mut good, _, hears) = server(vec![("200 OK", CLEAN.into())]);
    let (_, other, _) = server(Vec::new());
    good.tls = osv::trust(vec![other]).expect("trust");
    assert_eq!(ran(&asked(folder.path()), good).0, 2);
    assert_ne!(hears.recv_timeout(Duration::from_secs(2)).map(|r| r.contains("some-pkg")), Ok(true));
}

#[test]
fn a_saved_answer_is_used_offline_and_only_for_its_packages() {
    let folder = project(LOCK);
    let file = folder.path().join("answer.json");
    let (online, _, _hears) = server(vec![("200 OK", BAD.into())]);
    let mut first = asked(folder.path());
    first.save = Some(file.clone());
    assert_eq!(ran(&first, online).0, 1);
    let offline = |file: &Path| {
        let mut offline = asked(folder.path());
        offline.offline = Some(file.to_path_buf());
        let mut out = Vec::new();
        let code = run(&offline, || Err("offline must not connect".into()), &mut out);
        (code, String::from_utf8(out).expect("text"))
    };
    assert_eq!(offline(&file).0, 1);
    std::fs::write(folder.path().join("uv.lock"), LOCK.replace("1.2.3", "1.2.4")).expect("lock");
    let (code, out) = offline(&file);
    assert_eq!(code, 2);
    assert!(out.contains("some-pkg 1.2.4 is not in the saved answer"), "{out}");
    std::fs::write(&file, BAD).expect("raw answer");
    assert_eq!(offline(&file).0, 2);
    assert_eq!(offline(&folder.path().join("none.json")).0, 2);
}

#[test]
fn a_project_without_exact_versions_gives_2() {
    let offline = |folder: &Path| run(&asked(folder), || Err("no server".into()), &mut Vec::new());
    let empty = tempfile::tempdir().expect("folder");
    std::fs::write(empty.path().join("app.py"), "").expect("app");
    assert_eq!(offline(empty.path()), 2);
    assert_eq!(offline(project("not toml [").path()), 2);
    std::fs::write(empty.path().join("requirements.txt"), "flask>=2\n").expect("write");
    assert_eq!(offline(empty.path()), 2);
    // A pinned one beside it is asked about, and the whole is still not complete.
    std::fs::write(empty.path().join("requirements.txt"), "flask>=2\nidna==3.0\n").expect("write");
    let (server, _, _hears) = server(vec![("200 OK", CLEAN.into())]);
    assert_eq!(ran(&asked(empty.path()), server).0, 2);
}

#[test]
fn requirements_and_the_environment_are_read() {
    let folder = tempfile::tempdir().expect("folder");
    let site = folder.path().join(".venv/lib/python3.15/site-packages");
    for (dist, direct) in [("Idna-3.0", false), ("mine-1.0", true)] {
        let info = site.join(format!("{dist}.dist-info"));
        std::fs::create_dir_all(&info).expect("folder");
        let (name, version) = dist.split_once('-').expect("two");
        std::fs::write(info.join("METADATA"), format!("Name: {name}\nVersion: {version}\n\nbody")).expect("write");
        if direct {
            std::fs::write(info.join("direct_url.json"), "{}").expect("write");
        }
    }
    let found = packages::read(folder.path()).expect("venv");
    assert_eq!((found.from, found.public.len()), (".venv", 1));
    assert!(found.public.contains(&("idna".into(), "3.0".into())) && found.private.contains("mine"));
    let text = "# c\nidna[x]==3.0 ; python_version > '3' \\\n  --hash=sha256:ab\n-r more.txt\n";
    std::fs::write(folder.path().join("requirements.txt"), text).expect("write");
    let found = packages::read(folder.path()).expect("requirements");
    assert_eq!((found.public.len(), found.unclear.len()), (1, 1));
    std::fs::write(folder.path().join("requirements.txt"), "x @ https://u:pw@h/x?a==1\n").expect("write");
    let found = packages::read(folder.path()).expect("requirements");
    assert!(found.public.is_empty() && !found.unclear.concat().contains("pw"), "{:?}", found.unclear);
    let text = "--extra-index-url https://user:pw@example/simple\nidna==3.0\n";
    std::fs::write(folder.path().join("requirements.txt"), text).expect("write");
    let found = packages::read(folder.path()).expect("requirements");
    assert!(found.public.is_empty() && !found.unclear.concat().contains("pw@"));
}

#[test]
fn a_reader_that_is_gone_keeps_the_exit_code() {
    struct Gone;
    impl std::io::Write for Gone {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }
    let folder = project(LOCK);
    let (server, _, _hears) = server(vec![("200 OK", CLEAN.to_owned())]);
    assert_eq!(run(&asked(folder.path()), || Ok(server), &mut Gone), 0);
}

#[test]
fn one_fault_with_two_names_has_one_line() {
    let folder = project(LOCK);
    let batch = r#"{"results":[{"vulns":[{"id":"GHSA-aaaa-bbbb"},{"id":"PYSEC-2026-1"},{"id":"PYSEC-2026-2"}]}]}"#;
    let records = r#"{"vulns":[{"id":"PYSEC-2026-1","aliases":["CVE-2026-1","GHSA-aaaa-bbbb"]},
        {"id":"GHSA-aaaa-bbbb","aliases":["CVE-2026-1"]},{"id":"PYSEC-2026-2"}]}"#;
    let (server, _, hears) = server(vec![("200 OK", batch.into()), ("200 OK", records.into())]);
    let (code, out) = ran(&asked(folder.path()), server);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("GHSA-aaaa-bbbb") && out.contains("PYSEC-2026-2"), "{out}");
    assert!(!out.contains("PYSEC-2026-1") && out.contains("2 known faults"), "{out}");
    assert!(hears.recv().is_ok());
    let second = hears.recv().expect("second");
    assert!(second.starts_with("POST /v1/query "), "{second}");
    let body = second.split_once("\r\n\r\n").expect("body").1;
    assert_eq!(body, r#"{"package":{"ecosystem":"PyPI","name":"some-pkg"},"version":"1.2.3"}"#);
}
