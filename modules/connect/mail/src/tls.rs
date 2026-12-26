//! TLS for the relay: TLS 1.2 or 1.3, the certificate and the host name always checked.
//! The roots are the system's, or the file in `ca_file`, which replaces them (as in 1.0.0).
//! The provider is named here (aws-lc-rs), so a second provider in the lock cannot make
//! the choice by chance.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::{TlsConnector, client::TlsStream};
use v2_sdk::Error;

use crate::fault::Fault;

pub(crate) fn client_config(ca_file: Option<&Path>) -> Result<Arc<ClientConfig>, Error> {
    let mut roots = RootCertStore::empty();
    match ca_file {
        Some(path) => {
            let bad =
                |why: String| Error::refused("bad_settings", format!("[mail].ca_file: {why}"));
            let certs = CertificateDer::pem_file_iter(path)
                .map_err(|e| bad(format!("cannot read the file: {e}")))?;
            for cert in certs {
                let cert = cert.map_err(|e| bad(format!("a certificate is broken: {e}")))?;
                roots
                    .add(cert)
                    .map_err(|e| bad(format!("a certificate is not usable: {e}")))?;
            }
            if roots.is_empty() {
                return Err(bad("the file has no certificate".to_owned()));
            }
        }
        None => {
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            if roots.is_empty() {
                return Err(Error::refused(
                    "bad_settings",
                    "[mail]: this system has no CA certificates. Set ca_file to the relay's CA file",
                ));
            }
        }
    }
    let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
        .map_err(|_| Error::failed("tls", "the TLS provider cannot make TLS 1.2 or 1.3"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// The TLS handshake on the plain socket, checked against `host`, within `limit`.
pub(crate) async fn upgrade(
    stream: TcpStream,
    config: &Arc<ClientConfig>,
    host: &str,
    limit: Duration,
) -> Result<TlsStream<TcpStream>, Fault> {
    let name = ServerName::try_from(host.to_owned())
        .map_err(|_| Fault::permanent("[mail].host is not a name that a certificate can match"))?;
    let connector = TlsConnector::from(config.clone());
    match timeout(limit, connector.connect(name, stream)).await {
        Ok(Ok(tls)) => Ok(tls),
        Ok(Err(error)) => Err(handshake_fault(&error)),
        Err(_) => Err(Fault::temporary("the TLS handshake took too long")),
    }
}

/// A handshake error. A certificate that does not check out is permanent (fix it, or
/// set ca_file). A reset or a dropped connection is temporary, as in 1.0.0.
fn handshake_fault(error: &std::io::Error) -> Fault {
    let certificate = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        .is_some_and(|tls| matches!(tls, rustls::Error::InvalidCertificate(_)));
    if certificate {
        Fault::permanent(
            "the relay's TLS certificate did not check out. Fix the certificate, or set ca_file",
        )
    } else {
        Fault::temporary("the TLS handshake with the relay failed")
    }
}
