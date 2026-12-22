//! TLS 1.3 setup for QUIC.

use std::io;
use std::path::Path;
use std::sync::Arc;

use quinn::crypto::rustls::QuicServerConfig;
use ring::hmac;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// A certificate chain and its private key.
pub struct Tls {
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
}

impl Tls {
    pub fn new(chain: Vec<CertificateDer<'static>>, key: PrivateKeyDer<'static>) -> Self {
        Self { chain, key }
    }

    /// Copy the identity when multiple listeners use the same certificate.
    pub fn clone_identity(&self) -> Self {
        Self::new(self.chain.clone(), self.key.clone_key())
    }

    pub fn from_pem_files(cert: &Path, key: &Path) -> io::Result<Self> {
        let bad = |path: &Path, e: &dyn std::fmt::Display| {
            io::Error::other(format!("cannot read {}: {e}", path.display()))
        };
        let chain: Vec<_> = CertificateDer::pem_file_iter(cert)
            .and_then(Iterator::collect)
            .map_err(|e| bad(cert, &e))?;
        if chain.is_empty() {
            return Err(bad(cert, &"no certificate in the file"));
        }
        let key = PrivateKeyDer::from_pem_file(key).map_err(|e| bad(key, &e))?;
        Ok(Self { chain, key })
    }

    /// Signs the message "I do not know this connection". It comes from the
    /// private key, so clients believe it from any process of this server, also
    /// after a restart. Then they connect again at once instead of waiting for
    /// a timeout.
    pub(crate) fn reset_key(&self) -> hmac::Key {
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.key.secret_der());
        let derived = hmac::sign(&key, b"vector2 stateless reset");
        hmac::Key::new(hmac::HMAC_SHA256, derived.as_ref())
    }

    // Early data (0-RTT) stays off, which is the rustls default. An attacker
    // can replay it, so P06 turns it on only for `query` operations.
    //
    // The ring provider is marked deprecated because it has no post-quantum
    // key exchange. It is the provider measured in P02.
    #[allow(deprecated)]
    pub(crate) fn into_rustls(
        self,
        alpn_protocols: Vec<Vec<u8>>,
    ) -> io::Result<rustls::ServerConfig> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_no_client_auth()
            .with_single_cert(self.chain, self.key)
            .map_err(io::Error::other)?;
        config.alpn_protocols = alpn_protocols;
        Ok(config)
    }

    pub(crate) fn into_quic(self) -> io::Result<Arc<QuicServerConfig>> {
        QuicServerConfig::try_from(self.into_rustls(vec![b"h3".to_vec()])?)
            .map(Arc::new)
            .map_err(io::Error::other)
    }
}
