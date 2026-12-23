//! The certificate of the dev flavor. It is only for this computer.
//!
//! `vector dev`, `vector run` and `vector2-server` share one pair in
//! `<project>/.vector`: `cert.pem` and `key.pem`. Python decides when to make
//! it in `vector2/api/certificate.py`; `dev_certificate_files` does the same
//! for `vector2-server`, with the same names, times and file modes.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rcgen::{CertificateParams, DnType, KeyPair, date_time_ymd};

const DAY: u64 = 24 * 60 * 60;
const VALID_DAYS: u64 = 365;
const RENEW_AFTER_DAYS: u64 = 300;
const NAMES: [&str; 3] = ["localhost", "127.0.0.1", "::1"];

/// A new key and a certificate for it that it signed itself, both as PEM.
/// Valid from the start of day `first` to the start of day `last`, as
/// `(year, month, day)`.
///
/// # Errors
/// A name that is not a DNS name or an address, or a day that does not exist.
pub fn dev_certificate(
    names: Vec<String>,
    first: (i32, u8, u8),
    last: (i32, u8, u8),
) -> io::Result<(String, String)> {
    make(names, |params| {
        params.not_before = date_time_ymd(first.0, first.1, first.2);
        params.not_after = date_time_ymd(last.0, last.1, last.2);
    })
}

/// `<project>/.vector/cert.pem` and `key.pem`, made when missing or older
/// than 300 days. The new one is valid from yesterday for 365 days.
///
/// # Errors
/// The folder or the files cannot be read or written.
pub fn dev_certificate_files(project: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let home = project.join(".vector");
    let (cert, key) = (home.join("cert.pem"), home.join("key.pem"));
    let now = SystemTime::now();
    if cert.exists() && key.exists() {
        let made = fs::metadata(&cert)?.modified()?;
        // A time ahead of the clock counts as new, as in Python.
        let fresh = now
            .duration_since(made)
            .ok()
            .is_none_or(|age| age < Duration::from_secs(RENEW_AFTER_DAYS * DAY));
        if fresh {
            return Ok((cert, key));
        }
    }
    private_folder(&home)?;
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
    write_private(&cert, &cert_pem)?;
    write_private(&key, &key_pem)?;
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
        .push(DnType::CommonName, "vector dev");
    let key = KeyPair::generate().map_err(io::Error::other)?;
    let cert = params.self_signed(&key).map_err(io::Error::other)?;
    Ok((cert.pem(), key.serialize_pem()))
}

/// `home`, readable by this user only, with a `.gitignore` so that Git never
/// sees a key. As `private_folder` in Python.
fn private_folder(home: &Path) -> io::Result<()> {
    let ignore = home.join(".gitignore");
    if ignore.exists() {
        return Ok(());
    }
    let mut folder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    if let Err(e) = folder.create(home)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    fs::write(ignore, "*\n")
}

/// Replaces `path` in one step with a file that only this user can read, as
/// `write_private` in Python: a sibling file first, then a rename.
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let name = path
        .file_name()
        .map_or_else(|| "file".into(), |name| name.to_string_lossy().into_owned());
    let temp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&temp);
    let written = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Tls;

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
        let (cert, key) = dev_certificate_files(&folder).unwrap();
        assert_eq!(cert, folder.join(".vector").join("cert.pem"));
        assert_eq!(key, folder.join(".vector").join("key.pem"));
        assert_eq!(
            fs::read_to_string(folder.join(".vector/.gitignore")).unwrap(),
            "*\n"
        );
        Tls::from_pem_files(&cert, &key).unwrap();
        let first = fs::read(&cert).unwrap();
        dev_certificate_files(&folder).unwrap();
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
    fn makes_a_new_pair_when_old_or_half_gone() {
        let folder = project("renew");
        let (cert, key) = dev_certificate_files(&folder).unwrap();
        let first = fs::read(&cert).unwrap();
        let old = SystemTime::now() - Duration::from_secs((RENEW_AFTER_DAYS + 1) * DAY);
        fs::File::options()
            .write(true)
            .open(&cert)
            .unwrap()
            .set_modified(old)
            .unwrap();
        dev_certificate_files(&folder).unwrap();
        let second = fs::read(&cert).unwrap();
        assert_ne!(second, first);
        fs::remove_file(&key).unwrap();
        dev_certificate_files(&folder).unwrap();
        assert_ne!(fs::read(&cert).unwrap(), second);
        Tls::from_pem_files(&cert, &key).unwrap();
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn makes_pem_for_python() {
        let (cert, key) =
            dev_certificate(vec!["localhost".into()], (2026, 1, 1), (2027, 1, 1)).unwrap();
        assert!(cert.starts_with("-----BEGIN CERTIFICATE-----"));
        assert!(key.contains("PRIVATE KEY"));
    }
}
