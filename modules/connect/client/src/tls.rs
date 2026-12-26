//! The TLS settings of the client: one config, made at start, shared by all hosts.
//! The crypto provider is named, so no process-wide default is needed.

use std::path::Path;
use std::sync::Arc;

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};

use crate::error::{Error, Kind};

/// Builds the config. With `h2`, HTTP/2 is offered first, then HTTP/1.1.
pub(crate) fn config(ca_file: Option<&Path>, h2: bool) -> Result<Arc<ClientConfig>, Error> {
    let mut roots = RootCertStore::empty();
    match ca_file {
        Some(path) => {
            let bad = || Error::new(Kind::Tls, "the CA file cannot be read or has no certificate");
            let certs = CertificateDer::pem_file_iter(path).map_err(|_| bad())?;
            for cert in certs {
                roots.add(cert.map_err(|_| bad())?).map_err(|_| bad())?;
            }
            if roots.is_empty() {
                return Err(bad());
            }
        }
        None => {
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            if roots.is_empty() {
                return Err(Error::new(Kind::Tls, "this system has no CA certificates; set ca_file"));
            }
        }
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::new(Kind::Tls, "the TLS versions are not available"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    if h2 {
        config.alpn_protocols.insert(0, b"h2".to_vec());
    }
    Ok(Arc::new(config))
}
