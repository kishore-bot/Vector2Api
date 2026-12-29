//! Who this service is, and who a peer is: the certificates of the app's own
//! small authority. The name of a service is the DNS name in its certificate.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
use rustls::ClientConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use v2_sdk::Error;
use v2_transport::Tls;

use crate::settings::Config;

pub struct Identity {
    /// The name of this service.
    pub name: String,
    signer: EcdsaKeyPair,
    pub server: Tls,
    pub client: Arc<ClientConfig>,
}

fn refuse(message: impl std::fmt::Display) -> Error {
    Error::refused("certificates", format!("[remote] {message}"))
}

/// The folder of the certificates. In dev the missing ones are made.
fn folder(config: &Config, services: &[String]) -> Result<PathBuf, Error> {
    let app = Path::new(&config.folder);
    if let Some(given) = &config.certs {
        return Ok(app.join(given));
    }
    if config.flavor == "dev" {
        return v2_server::make_service_certificates(app, &config.flavor, services)
            .map_err(|error| refuse(format!("cannot make the certificates of dev: {error}")));
    }
    Ok(app.join(v2_server::SERVICE_CERTIFICATES).join(&config.flavor))
}

impl Identity {
    pub fn load(config: &Config, name: &str, services: &[String]) -> Result<Self, Error> {
        let folder = folder(config, services)?;
        let missing = |file: &str, why: &dyn std::fmt::Display| {
            refuse(format!(
                "cannot use {}: {why}. A service does not start without its certificates: run \
                 `vector2 secrets services --flavor {}`, then give it ca.crt, {name}.crt and {name}.key",
                folder.join(file).display(),
                config.flavor
            ))
        };
        let read = |file: &str| {
            let found: Result<Vec<_>, _> =
                CertificateDer::pem_file_iter(folder.join(file)).and_then(Iterator::collect);
            match found {
                Ok(found) if !found.is_empty() => Ok(found),
                Ok(_) => Err(missing(file, &"no certificate in the file")),
                Err(error) => Err(missing(file, &error)),
            }
        };
        let (authority, chain) = (read("ca.crt")?, read(&format!("{name}.crt"))?);
        let key_file = format!("{name}.key");
        let key = PrivateKeyDer::from_pem_file(folder.join(&key_file))
            .map_err(|error| missing(&key_file, &error))?;
        if !names(&chain[0], name) {
            return Err(refuse(format!("{name}.crt is not the certificate of the service {name}")));
        }
        let signer = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, key.secret_der(), &SystemRandom::new())
            .map_err(|error| missing(&key_file, &error))?;
        let server = Tls::new(chain.clone(), key.clone_key())
            .require_peers(authority.clone())
            .map_err(|error| missing("ca.crt", &error))?;
        let mut roots = rustls::RootCertStore::empty();
        for one in authority {
            roots.add(one).map_err(|error| missing("ca.crt", &error))?;
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut client = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(refuse)?
            .with_root_certificates(roots)
            .with_client_auth_cert(chain, key)
            .map_err(|error| missing(&key_file, &error))?;
        client.alpn_protocols = vec![b"h2".to_vec()];
        Ok(Self {
            name: name.into(),
            signer,
            server,
            client: Arc::new(client),
        })
    }

    /// Signs with the key of this service's certificate.
    pub fn sign(&self, message: &[u8]) -> Option<Vec<u8>> {
        let signed = self.signer.sign(&SystemRandom::new(), message).ok()?;
        Some(signed.as_ref().to_vec())
    }
}

/// Whether the certificate is for this service.
pub fn names(certificate: &CertificateDer<'_>, service: &str) -> bool {
    let (Ok(certificate), Ok(name)) = (webpki::EndEntityCert::try_from(certificate), ServerName::try_from(service)) else {
        return false;
    };
    certificate.verify_is_valid_for_subject_name(&name).is_ok()
}

/// Whether the key of this certificate signed the message.
pub fn signed_by(certificate: &CertificateDer<'_>, message: &[u8], signature: &[u8]) -> bool {
    let Ok(certificate) = webpki::EndEntityCert::try_from(certificate) else {
        return false;
    };
    let algorithm = webpki::aws_lc_rs::ECDSA_P256_SHA256;
    certificate.verify_signature(algorithm, message, signature).is_ok()
}
