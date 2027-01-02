//! Each check against files and local ports. No internet, nothing is changed.

use std::net::{TcpListener, UdpSocket};
use std::path::Path;

use rcgen::{CertificateParams, KeyPair, date_time_ymd};

use super::report::{Level, Report};
use super::certs::Use;
use super::{Facts, certs, examine};
use crate::args_checks::Doctor;
use crate::target::Target;

fn run(toml: &str, flavor: &str) -> (Report, tempfile::TempDir) {
    let folder = tempfile::tempdir().expect("folder");
    std::fs::write(folder.path().join("vector.toml"), toml).expect("toml");
    (look(folder.path(), flavor), folder)
}

fn look(folder: &Path, flavor: &str) -> Report {
    let app = folder.join("app.py");
    std::fs::write(&app, "").expect("app");
    let asked = Doctor { target: Target::parse(&app.display().to_string()), flavor: flavor.into(), json: false };
    let facts = Facts { python: (3, 15), uvloop: Ok(()), package: folder.join("site/vector2") };
    examine(&asked, &facts)
}

fn level(report: &Report, check: &str) -> Level {
    let found = report.0.iter().find(|line| line.check.starts_with(check));
    found.unwrap_or_else(|| panic!("no {check} in\n{}", report.text())).level
}

#[test]
fn a_reachable_database_is_ok_and_a_closed_port_is_a_fault() {
    let open = TcpListener::bind("127.0.0.1:0").expect("port");
    let port = open.local_addr().expect("address").port();
    let closed = TcpListener::bind("127.0.0.1:0").expect("port").local_addr().expect("address").port();
    let toml = format!(
        "[server]\nport = 0\n[db]\nkind = \"postgres\"\nport = {port}\npassword = \"p@ss-word\"\n\
         [db.logs]\nkind = \"mysql\"\nport = {closed}\n[db.bad]\nkind = \"postgres\"\nhost = \"u:hid@den@h\"\n\
         [db.file]\nkind = \"sqlite\"\nname = \"no/such/a.db\"\n"
    );
    let (report, folder) = run(&toml, "dev");
    assert_eq!(level(&report, "database db"), Level::Ok);
    assert_eq!(level(&report, "database db.logs"), Level::Fault);
    assert_eq!(level(&report, "database db.bad"), Level::Fault);
    assert_eq!(level(&report, "database db.file"), Level::Fault);
    assert_eq!(report.code(), 1);
    for shown in [report.text(), report.json()] {
        assert!(!shown.contains("p@ss") && !shown.contains("hid@den"), "{shown}");
    }
    // Nothing is made: no certificate, no database file.
    assert!(!folder.path().join(".vector").exists() && !folder.path().join("no").exists());
    let json: serde_json::Value = serde_json::from_str(&report.json()).expect("json");
    assert_eq!(json["checks"].as_array().map(Vec::len), Some(report.0.len()));
}

#[test]
fn a_shared_cache_that_cannot_be_reached_is_a_fault() {
    let (report, _folder) = run("[cache]\nkind = \"redis\"\nurl = \"redis://127.0.0.1:1\"\nprefix = \"a\"\n", "dev");
    assert!(matches!(level(&report, "cache"), Level::Fault));
}

#[test]
fn a_port_in_use_is_a_warning_for_udp_and_tcp() {
    // Another program may hold the same number for TCP: then the next one.
    let (_udp, _tcp, port) = (0..50)
        .find_map(|_| {
            let udp = UdpSocket::bind("127.0.0.1:0").expect("udp");
            let port = udp.local_addr().expect("address").port();
            Some((udp, TcpListener::bind(("127.0.0.1", port)).ok()?, port))
        })
        .expect("a port that is free for both");
    let (report, _folder) = run(&format!("[server]\nport = {port}\nhttp_tcp = true\n"), "dev");
    assert_eq!(level(&report, &format!("port {port} UDP")), Level::Warning);
    assert_eq!(level(&report, &format!("port {port} TCP")), Level::Warning);
    assert_eq!(report.code(), 0, "{}", report.text());
    let (report, _folder) = run(&format!("[server]\nport = {port}\n"), "dev");
    assert!(!report.text().contains("TCP"), "{}", report.text());
}

#[test]
fn settings_that_cannot_be_read_are_a_fault_and_nothing_is_guessed() {
    let (report, _folder) = run("[server\npassword = \"s3cret\"", "dev");
    assert_eq!(level(&report, "vector.toml"), Level::Fault);
    assert_eq!(level(&report, "port"), Level::Warning);
    assert!(!report.text().contains("s3cret"));
}

#[test]
fn a_module_in_use_that_cannot_load_is_a_fault() {
    let folder = tempfile::tempdir().expect("folder");
    std::fs::write(folder.path().join("vector.toml"), "[server]\nport = 0\n[modules]\nuse = [\"csv\"]\n").expect("toml");
    assert_eq!(level(&look(folder.path(), "dev"), "module csv"), Level::Fault);
    // A library that is not one. Not in use, it only warns.
    let module = folder.path().join("site/vector2/geo");
    std::fs::create_dir_all(&module).expect("folder");
    std::fs::write(module.join("module.toml"), "[module]\nname = \"geo\"\n").expect("manifest");
    std::fs::write(module.join(v2_loader::LIBRARY), "no library").expect("library");
    assert_eq!(level(&look(folder.path(), "dev"), "module geo"), Level::Warning);
}

#[test]
fn outside_dev_a_certificate_is_needed() {
    let (report, _folder) = run("[server]\nport = 0\n", "release");
    assert_eq!(level(&report, "certificate"), Level::Fault);
    let (report, _folder) = run("[server]\nport = 0\n", "dev");
    assert_eq!(level(&report, "certificate"), Level::Ok);
    assert_eq!(report.code(), 0, "{}", report.text());
}

#[test]
fn the_dates_of_a_certificate_decide() {
    let folder = tempfile::tempdir().expect("folder");
    let key = KeyPair::generate().expect("key");
    let cases = [(2000, 2001, Level::Fault), (2000, 2200, Level::Ok), (2100, 2200, Level::Fault)];
    for (from, until, expected) in cases {
        let mut params = CertificateParams::new(vec!["localhost".to_owned()]).expect("params");
        params.not_before = date_time_ymd(from, 3, 1);
        params.not_after = date_time_ymd(until, 3, 1);
        let file = folder.path().join("cert.pem");
        std::fs::write(&file, params.self_signed(&key).expect("cert").pem()).expect("write");
        let mut report = Report::default();
        certs::check(&mut report, "certificate", &file, Use::Chain);
        assert_eq!(report.0[0].level, expected, "{}", report.text());
    }
    let mut report = Report::default();
    certs::check(&mut report, "certificate", &folder.path().join("none.pem"), Use::Chain);
    assert_eq!(report.code(), 1);
}

#[test]
fn an_old_authority_beside_a_good_one_is_fine_and_a_dev_pair_is_made_again() {
    let folder = tempfile::tempdir().expect("folder");
    let key = KeyPair::generate().expect("key");
    let pem = |from: i32, until: i32| {
        let mut params = CertificateParams::new(vec!["localhost".to_owned()]).expect("params");
        params.not_before = date_time_ymd(from, 3, 1);
        params.not_after = date_time_ymd(until, 3, 1);
        params.self_signed(&key).expect("cert").pem()
    };
    let file = folder.path().join("ca.pem");
    std::fs::write(&file, pem(2000, 2001) + &pem(2000, 2200)).expect("write");
    for (used_as, expected) in [(Use::Trusted, Level::Ok), (Use::Chain, Level::Fault)] {
        let mut report = Report::default();
        certs::check(&mut report, "certificate", &file, used_as);
        assert_eq!(report.0[0].level, expected, "{}", report.text());
    }
    // A run out dev certificate with its key is a fault; without, dev repairs it.
    std::fs::create_dir(folder.path().join(".vector")).expect("folder");
    std::fs::write(folder.path().join(".vector/cert.pem"), pem(2000, 2001)).expect("write");
    assert_eq!(level(&look(folder.path(), "dev"), "certificate"), Level::Ok);
    std::fs::write(folder.path().join(".vector/key.pem"), "key").expect("write");
    assert_eq!(level(&look(folder.path(), "dev"), "certificate (dev)"), Level::Fault);
}

#[test]
fn a_module_that_one_in_use_needs_is_in_use() {
    let folder = tempfile::tempdir().expect("folder");
    std::fs::write(folder.path().join("vector.toml"), "[server]\nport = 0\n[modules]\nuse = [\"geo\"]\n").expect("toml");
    let module = folder.path().join("site/vector2/geo");
    std::fs::create_dir_all(&module).expect("folder");
    let manifest = "[module]\nname = \"geo\"\nabout = \"a\"\nstate = \"trial\"\nneeds = [\"csv\"]\ngives = []\n";
    std::fs::write(module.join("module.toml"), manifest).expect("manifest");
    assert_eq!(level(&look(folder.path(), "dev"), "module csv"), Level::Fault);
}
