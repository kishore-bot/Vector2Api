//! A certificate of one service never speaks for another, and nothing of a
//! statement is believed before it agrees with the certificate.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::{HeaderMap, HeaderValue, StatusCode};
use v2_transport::PEER_CERTIFICATE;

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

use crate::identity::{Identity, names};
use crate::listener::{Shared, serve};
use crate::pool::Peer;
use crate::state::Running;
use crate::settings::Config;
use crate::statement::{self, Claims};

pub(super) struct Folder(PathBuf);

impl Folder {
    pub(super) fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("v2-remote-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn config(&self, flavor: &str) -> Config {
        Config {
            folder: self.0.display().to_string(),
            flavor: flavor.into(),
            certs: None,
            host: "127.0.0.1".into(),
            max_message: 1 << 20,
            max_inflight: 4,
            max_flows: 2,
            flow_idle: 5,
        }
    }

    pub(super) fn identity(&self, name: &str) -> Identity {
        let services = ["orders".to_owned(), "payments".to_owned()];
        Identity::load(&self.config("dev"), name, &services).unwrap()
    }

    pub(super) fn certificate(&self, name: &str) -> CertificateDer<'static> {
        let file = self.0.join(".vector/services/dev").join(format!("{name}.crt"));
        CertificateDer::from_pem_file(file).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn claims(tag: &str) -> Claims {
    Claims {
        tag: tag.into(),
        tenant: "acme".into(),
        user: "ann".into(),
        permissions: vec!["orders:read".into()],
        depth: 1,
        trace: String::new(),
    }
}

#[test]
fn outside_dev_nothing_is_made() {
    let folder = Folder::new("release");
    assert!(Identity::load(&folder.config("release"), "orders", &[]).is_err());
}

#[test]
fn a_certificate_names_its_own_service_only() {
    let folder = Folder::new("names");
    folder.identity("orders");
    assert!(names(&folder.certificate("orders"), "orders"));
    assert!(!names(&folder.certificate("orders"), "payments"));
}

#[test]
fn a_statement_counts_for_its_sender_receiver_and_body_only() {
    let folder = Folder::new("statement");
    let orders = folder.identity("orders");
    let (mine, other) = (folder.certificate("orders"), folder.certificate("payments"));
    let header = statement::make(&orders, "payments", "", "P.charge", b"{}", &claims("route:pay"), 5_000).unwrap();
    let open = |certificate, from, me, body: &[u8]| statement::open(&header, certificate, from, me, body);
    let found = open(&mine, "orders", "payments", b"{}").unwrap();
    assert_eq!((found.tenant.as_str(), found.tag.as_str()), ("acme", "route:pay"));
    assert!(open(&other, "orders", "payments", b"{}").is_err());
    assert!(open(&mine, "payments", "payments", b"{}").is_err());
    assert!(open(&mine, "orders", "billing", b"{}").is_err());
    assert!(open(&mine, "orders", "payments", b"{\"a\":1}").is_err());
}

#[test]
fn a_statement_that_does_not_say_whose_rules_count_is_refused() {
    let folder = Folder::new("tag");
    let orders = folder.identity("orders");
    let mine = folder.certificate("orders");
    for tag in ["", "everything"] {
        let header = statement::make(&orders, "payments", "", "P.price", b"{}", &claims(tag), 5_000).unwrap();
        assert!(statement::open(&header, &mine, "orders", "payments", b"{}").is_err());
    }
}

#[test]
fn more_than_eight_calls_in_a_row_are_refused() {
    let folder = Folder::new("depth");
    let orders = folder.identity("orders");
    let mine = folder.certificate("orders");
    let mut deep = claims("own");
    deep.depth = statement::MOST_DEPTH + 1;
    let header = statement::make(&orders, "payments", "", "P.price", b"{}", &deep, 5_000).unwrap();
    assert!(statement::open(&header, &mine, "orders", "payments", b"{}").is_err());
}

#[tokio::test]
async fn a_service_that_no_needs_names_is_refused_by_the_receiver() {
    let folder = Folder::new("needs");
    let orders = folder.identity("orders");
    let peer = Peer::new("orders".into(), &["https://127.0.0.1:1".into()]).unwrap();
    let running = Running::new(
        folder.identity("payments"),
        HashMap::from([("orders".to_owned(), Arc::new(peer))]),
        serde_json::json!({"P": {"price": {"writes": false}}}),
        String::new(),
        HashSet::new(),
    );
    let shared = Shared {
        running: Arc::new(OnceLock::from(running)),
        max_inflight: 1,
        max_message: 1024,
        max_flows: 1,
        flow_idle: 5,
    };
    let header = statement::make(&orders, "payments", "", "P.price", b"{}", &claims("own"), 5_000).unwrap();
    let certificate = STANDARD.encode(folder.certificate("orders"));
    let mut headers = HeaderMap::new();
    headers.insert(PEER_CERTIFICATE, HeaderValue::from_str(&certificate).unwrap());
    headers.insert(statement::HEADER, HeaderValue::from_str(&header).unwrap());
    let refused = serve(&shared, &headers, b"{}").await.unwrap_err();
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
}
