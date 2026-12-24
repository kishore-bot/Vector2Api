//! TLS 1.3 setup for QUIC.

use std::io;
use std::path::Path;
use std::sync::{Arc, Once};

use quinn::crypto::rustls::QuicServerConfig;
use ring::hmac;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// The library collects its first random numbers from the timing of the
/// processor. That takes 30 to 50 ms, once for each process. This does it in
/// the background at the start, so that the first connection does not wait.
fn warm_up() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // Without this thread the first connection does the work itself.
        let _ = std::thread::Builder::new()
            .name("v2-tls-warm".into())
            .spawn(|| {
                let provider = rustls::crypto::aws_lc_rs::default_provider();
                for group in &provider.kx_groups {
                    let _ = group.start();
                }
            });
    });
}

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
    // This provider has X25519MLKEM768, the key exchange that current clients
    // send a key for. Without it, rustls asks them for a P-384 key: one more
    // round trip and slower keys.
    pub(crate) fn into_rustls(
        self,
        alpn_protocols: Vec<Vec<u8>>,
    ) -> io::Result<rustls::ServerConfig> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        warm_up();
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

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::{PrivatePkcs8KeyDer, ServerName};
    use rustls::{ClientConfig, ClientConnection, HandshakeKind, NamedGroup, ServerConnection};

    /// The server must take the key that the client sends first, and not ask
    /// for another one (HelloRetryRequest).
    #[test]
    fn a_handshake_needs_one_round_trip_and_is_post_quantum() {
        let made = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert = made.cert.der().clone();
        let key = PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
        let tls = Tls::new(vec![cert.clone()], key.into());
        let mut server = ServerConnection::new(Arc::new(tls.into_rustls(vec![]).unwrap())).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = ServerName::try_from("localhost").unwrap();
        let mut client = ClientConnection::new(Arc::new(config), name).unwrap();
        while client.is_handshaking() || server.is_handshaking() {
            let mut bytes = Vec::new();
            while client.wants_write() {
                client.write_tls(&mut bytes).unwrap();
            }
            let mut rest = bytes.as_slice();
            while !rest.is_empty() {
                server.read_tls(&mut rest).unwrap();
                server.process_new_packets().unwrap();
            }
            bytes.clear();
            while server.wants_write() {
                server.write_tls(&mut bytes).unwrap();
            }
            let mut rest = bytes.as_slice();
            while !rest.is_empty() {
                client.read_tls(&mut rest).unwrap();
                client.process_new_packets().unwrap();
            }
        }
        assert_eq!(server.handshake_kind(), Some(HandshakeKind::Full));
        let group = server.negotiated_key_exchange_group().unwrap();
        assert_eq!(group.name(), NamedGroup::X25519MLKEM768);
    }
}
