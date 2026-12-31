//! The certificate of the dev flavor. It is only for this computer.
//!
//! One pair in `<project>/.vector`: `cert.pem` and `key.pem`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ECDSA_P256_SHA256, date_time_ymd};
use v2_config::private::{private_folder, replace};
use v2_transport::Tls;

const DAY: u64 = 24 * 60 * 60;
const VALID_DAYS: u64 = 365;
const RENEW_AFTER_DAYS: u64 = 300;
const NAMES: [&str; 3] = ["localhost", "127.0.0.1", "::1"];

/// `<project>/.vector/cert.pem` and `key.pem`, made when missing or older
/// than 300 days. The new one is valid from yesterday for 365 days.
///
/// # Errors
/// The folder or the files cannot be read or written.
pub(crate) fn dev_certificate(project: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let home = project.join(".vector");
    let (cert, key) = (home.join("cert.pem"), home.join("key.pem"));
    private_folder(project, "")?;
    // Several workers can start at the same time. Without the lock their files
    // mix, and a certificate does not fit its key. It ends with `turn`.
    let turn = fs::File::create(home.join("cert.lock"))?;
    turn.lock()?;
    let now = SystemTime::now();
    if cert.exists() && key.exists() {
        let made = fs::metadata(&cert)?.modified()?;
        // A time ahead of the clock counts as new, so it is kept.
        let fresh = now
            .duration_since(made)
            .ok()
            .is_none_or(|age| age < Duration::from_secs(RENEW_AFTER_DAYS * DAY));
        // A crash between the two renames leaves a pair that does not fit.
        if fresh && Tls::from_pem_files(&cert, &key).is_ok_and(|pair| pair.key_fits()) {
            return Ok((cert, key));
        }
    }
    let today = now
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs()
        / DAY;
    let day = |n: u64| date_time_ymd(1970, 1, 1) + Duration::from_secs(n * DAY);
    let (cert_pem, key_pem) = make(NAMES.map(String::from).to_vec(), |params| {
        params.not_before = day(today.saturating_sub(1));
        params.not_after = day(today + VALID_DAYS);
    })?;
    replace(&cert, &cert_pem, 0o600)?;
    replace(&key, &key_pem, 0o600)?;
    Ok((cert, key))
}

fn make(
    names: Vec<String>,
    period: impl FnOnce(&mut CertificateParams),
) -> io::Result<(String, String)> {
    let mut params = CertificateParams::new(names).map_err(io::Error::other)?;
    period(&mut params);
    params
        .distinguished_name
        .push(DnType::CommonName, "vector2 dev");
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(io::Error::other)?;
    let cert = params.self_signed(&key).map_err(io::Error::other)?;
    Ok((cert.pem(), key.serialize_pem()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("v2-dev-cert-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn makes_one_pair_and_keeps_it() {
        let folder = project("keep");
        let (cert, key) = dev_certificate(&folder).unwrap();
        assert_eq!(cert, folder.join(".vector").join("cert.pem"));
        assert_eq!(key, folder.join(".vector").join("key.pem"));
        assert_eq!(
            fs::read_to_string(folder.join(".vector/.gitignore")).unwrap(),
            "*\n"
        );
        Tls::from_pem_files(&cert, &key).unwrap();
        let first = fs::read(&cert).unwrap();
        dev_certificate(&folder).unwrap();
        assert_eq!(fs::read(&cert).unwrap(), first);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&cert), 0o600);
            assert_eq!(mode(&key), 0o600);
            assert_eq!(mode(&folder.join(".vector")), 0o700);
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn many_at_once_get_one_pair_that_fits() {
        let folder = project("many");
        let pairs = std::thread::scope(|scope| {
            let one = || {
                let (cert, key) = dev_certificate(&folder).unwrap();
                Tls::from_pem_files(&cert, &key).unwrap();
                fs::read(&cert).unwrap()
            };
            let threads: Vec<_> = (0..8).map(|_| scope.spawn(one)).collect();
            let pairs = threads.into_iter().map(|thread| thread.join().unwrap());
            pairs.collect::<Vec<_>>()
        });
        assert!(pairs.iter().all(|cert| *cert == pairs[0]));
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn makes_a_new_pair_when_old_or_half_gone() {
        let folder = project("renew");
        let (cert, key) = dev_certificate(&folder).unwrap();
        let first = fs::read(&cert).unwrap();
        let old = SystemTime::now() - Duration::from_secs((RENEW_AFTER_DAYS + 1) * DAY);
        fs::File::options()
            .write(true)
            .open(&cert)
            .unwrap()
            .set_modified(old)
            .unwrap();
        dev_certificate(&folder).unwrap();
        let second = fs::read(&cert).unwrap();
        assert_ne!(second, first);
        fs::remove_file(&key).unwrap();
        dev_certificate(&folder).unwrap();
        assert_ne!(fs::read(&cert).unwrap(), second);
        Tls::from_pem_files(&cert, &key).unwrap();
        // The key of another pair, as a crash between the two writes leaves it.
        let other = project("other");
        let (_, strange) = dev_certificate(&other).unwrap();
        fs::copy(&strange, &key).unwrap();
        assert!(!Tls::from_pem_files(&cert, &key).unwrap().key_fits());
        dev_certificate(&folder).unwrap();
        assert!(Tls::from_pem_files(&cert, &key).unwrap().key_fits());
        fs::remove_dir_all(&other).unwrap();
        fs::remove_dir_all(&folder).unwrap();
    }
}
