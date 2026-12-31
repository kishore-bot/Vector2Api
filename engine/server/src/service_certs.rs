//! The small authority of an app that runs as several services, and one
//! certificate for each service with its name in it.
//!
//! One folder for each flavor, so a key of dev is worth nothing in release.
//! In it: `ca.crt`, `ca.key`, `NAME.crt` and `NAME.key`. A running
//! service reads `ca.crt` and its own pair only. `ca.key` stays with the
//! developer: whoever has it can speak for every service.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
};
use v2_config::private::{private_folder, replace};

/// Where `vector2 secrets services` puts them in a project.
pub const FOLDER: &str = ".vector/services";

/// Makes what is missing in `project/.vector/services/FLAVOR` for these names.
/// A pair that is there is kept. Gives the folder.
///
/// # Errors
/// The files cannot be written, or the key of the authority is gone while a
/// certificate is missing.
pub fn make_service_certificates(project: &Path, flavor: &str, names: &[String]) -> io::Result<PathBuf> {
    let folder = private_folder(project, &format!("services/{flavor}"))?;
    // Services of dev can start at the same moment.
    let turn = fs::File::create(folder.join("lock"))?;
    turn.lock()?;
    let (ca_cert, ca_key) = (folder.join("ca.crt"), folder.join("ca.key"));
    let wanted: Vec<&String> = names
        .iter()
        .filter(|name| {
            !folder.join(format!("{name}.crt")).exists()
                || !folder.join(format!("{name}.key")).exists()
        })
        .collect();
    if wanted.is_empty() && ca_cert.exists() {
        return Ok(folder);
    }
    let params = authority()?;
    let key = if ca_key.exists() {
        let key = KeyPair::from_pem(&fs::read_to_string(&ca_key)?).map_err(io::Error::other)?;
        if !ca_cert.exists() {
            // The same name and key: the certificates that it signed stay good.
            replace(&ca_cert, &params.self_signed(&key).map_err(io::Error::other)?.pem(), 0o644)?;
        }
        key
    } else if ca_cert.exists() {
        return Err(io::Error::other(format!(
            "{} is missing, so no certificate can be added. Remove the folder and make all again",
            ca_key.display()
        )));
    } else {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(io::Error::other)?;
        let cert = params.self_signed(&key).map_err(io::Error::other)?;
        replace(&ca_key, &key.serialize_pem(), 0o600)?;
        replace(&ca_cert, &cert.pem(), 0o644)?;
        key
    };
    let issuer = Issuer::new(params, key);
    for name in wanted {
        let mut leaf = CertificateParams::new(vec![name.clone()]).map_err(io::Error::other)?;
        leaf.distinguished_name.push(DnType::CommonName, name.as_str());
        leaf.extended_key_usages = vec![
            ExtendedKeyUsagePurpose::ServerAuth,
            ExtendedKeyUsagePurpose::ClientAuth,
        ];
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(io::Error::other)?;
        let cert = leaf.signed_by(&key, &issuer).map_err(io::Error::other)?;
        replace(&folder.join(format!("{name}.key")), &key.serialize_pem(), 0o600)?;
        replace(&folder.join(format!("{name}.crt")), &cert.pem(), 0o644)?;
    }
    Ok(folder)
}

/// The same words each time, so the issuer of a new certificate is the same.
fn authority() -> io::Result<CertificateParams> {
    let mut params = CertificateParams::new(Vec::new()).map_err(io::Error::other)?;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params
        .distinguished_name
        .push(DnType::CommonName, "vector2 services");
    Ok(params)
}

#[cfg(test)]
mod tests {
    use super::make_service_certificates;
    use std::fs;

    #[test]
    fn a_lost_ca_certificate_is_made_again_from_its_key() {
        let project = std::env::temp_dir().join(format!("v2-service-certs-{}", std::process::id()));
        fs::create_dir_all(&project).expect("a folder");
        let folder = make_service_certificates(&project, "dev", &["orders".into()]).expect("made");
        let read = |name: &str| fs::read_to_string(folder.join(name)).expect(name);
        let (key, pair) = (read("ca.key"), read("orders.crt"));
        fs::remove_file(folder.join("ca.crt")).expect("removed");
        make_service_certificates(&project, "dev", &["orders".into()]).expect("made again");
        assert!(read("ca.crt").contains("BEGIN CERTIFICATE"));
        assert_eq!((read("ca.key"), read("orders.crt")), (key, pair));
        fs::remove_dir_all(&project).expect("cleaned");
    }
}
