//! Which servers the client for tools trusts.

mod support;

use std::io::Write;
use std::net::{SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use support::{Identity, LOOPBACK, Server};
use v2_core::{Reply, Response, Route};
use v2_transport::{Limits, Listen, call};

/// An authority, and a server certificate for `name` that it signed.
fn signed(name: &str) -> (CertificateDer<'static>, Identity) {
    let mut params = CertificateParams::new(vec![]).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().unwrap();
    let ca = params.self_signed(&ca_key).unwrap().der().clone();
    let issuer = Issuer::new(params, ca_key);
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec![name.to_string()]).unwrap();
    let cert = leaf.signed_by(&key, &issuer).unwrap().der().clone();
    let key = PrivateKeyDer::try_from(key.serialize_der()).unwrap();
    (ca, Identity { cert, key })
}

fn serve(identity: &Identity) -> Server {
    let hello = Route::new(Method::GET, "/hello", |_, _| {
        Reply::Now(Response::json(b"\"hello\"".to_vec()))
    });
    let listen = Listen::On(LOOPBACK.parse().unwrap());
    identity.serve(listen, vec![hello], Limits::default())
}

/// Writes a PEM file that stays until the test program ends.
fn file(cert: &CertificateDer<'_>) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let name = format!("v2-client-{}-{number}.pem", std::process::id());
    let path = std::env::temp_dir().join(name);
    let pem = rcgen_pem(cert);
    std::fs::File::create(&path)
        .unwrap()
        .write_all(pem.as_bytes())
        .unwrap();
    path
}

fn rcgen_pem(cert: &CertificateDer<'_>) -> String {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in cert.chunks(48) {
        for part in line.chunks(3) {
            let bits =
                part.iter().fold(0u32, |sum, b| sum << 8 | u32::from(*b)) << (8 * (3 - part.len()));
            for i in 0..4 {
                let digit = DIGITS[(bits >> (18 - 6 * i) & 63) as usize];
                text.push(if i <= part.len() { digit as char } else { '=' });
            }
        }
        text.push('\n');
    }
    text + "-----END CERTIFICATE-----\n"
}

async fn ask(addr: SocketAddr, ca: &CertificateDer<'_>) -> Result<Bytes, String> {
    let url = format!("https://localhost:{}/hello", addr.port());
    let request = Request::get(url).body(Bytes::new()).unwrap();
    let answer = call(request, Some(&file(ca)), Duration::from_secs(5)).await;
    answer.map(|a| a.into_body()).map_err(|e| e.to_string())
}

#[tokio::test]
async fn a_server_signed_by_the_given_authority_is_trusted() {
    let (ca, identity) = signed("localhost");
    let server = serve(&identity);
    assert_eq!(ask(server.running.addr(), &ca).await.unwrap(), "\"hello\"");
}

#[tokio::test]
async fn a_certificate_for_another_name_is_refused() {
    let (ca, identity) = signed("other.example");
    let server = serve(&identity);
    let error = ask(server.running.addr(), &ca).await.unwrap_err();
    assert!(error.contains("certificate"), "{error}");
}

#[tokio::test]
async fn another_authority_is_refused() {
    let (_, identity) = signed("localhost");
    let (other, _) = signed("localhost");
    let server = serve(&identity);
    let error = ask(server.running.addr(), &other).await.unwrap_err();
    assert!(error.contains("certificate"), "{error}");
    assert_eq!(server.running.stats().served, 0);
}

#[tokio::test]
async fn silence_ends_with_a_helpful_message() {
    let silent = UdpSocket::bind(LOOPBACK).unwrap();
    let port = silent.local_addr().unwrap().port();
    let request = Request::get(format!("https://127.0.0.1:{port}/"));
    let (ca, _) = signed("localhost");
    let limit = Duration::from_millis(300);
    let request = request.body(Bytes::new()).unwrap();
    let error = call(request, Some(&file(&ca)), limit).await.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert!(error.to_string().contains("UDP"), "{error}");
}
