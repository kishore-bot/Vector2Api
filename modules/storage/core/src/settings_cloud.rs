//! The settings of a cloud provider: which keys it uses, and their rules. Plain
//! An endpoint must be https. Plain http is allowed in the `dev` flavor only, as 1.0.0 did.

use v2_sdk::Error;

use crate::error::settings;
use crate::settings::{Kind, Settings};

/// The keys each cloud kind uses. Any other cloud key set for it is a mistake.
fn allowed(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Local => &["path"],
        Kind::S3 => &["bucket", "prefix", "endpoint", "region", "access_key", "secret_key", "upload_memory"],
        Kind::Gcs => &["bucket", "prefix", "endpoint", "credential", "project", "upload_memory"],
        Kind::Azure => &["bucket", "prefix", "endpoint", "credential", "upload_memory"],
    }
}

/// Checks a cloud entry: its keys, its bucket, prefix, endpoint and key pair.
pub fn check(entry: &Settings) -> Result<(), Error> {
    let used = [
        ("bucket", entry.bucket.is_some()),
        ("prefix", !entry.prefix.is_empty()),
        ("endpoint", entry.endpoint.is_some()),
        ("region", entry.region.is_some()),
        ("access_key", entry.access_key.is_some()),
        ("secret_key", entry.secret_key.is_some()),
        ("credential", entry.credential.is_some()),
        ("project", entry.project.is_some()),
        ("upload_memory", entry.upload_memory.is_some()),
    ];
    let names = allowed(entry.kind);
    for (name, given) in used {
        if given && !names.contains(&name) {
            return Err(settings(format!("storage {name} does not apply to this kind of storage")));
        }
    }
    if entry.kind == Kind::Local {
        return Ok(());
    }
    let Some(bucket) = &entry.bucket else {
        return Err(settings("storage bucket needs the bucket or container name"));
    };
    if !bucket_ok(bucket) {
        return Err(settings("storage bucket must be 2 to 255 letters, digits, dots, dashes or underscores"));
    }
    if !entry.prefix.is_empty() && !prefix_ok(&entry.prefix) {
        return Err(settings("storage prefix must be folder names with / between them, without .."));
    }
    match &entry.endpoint {
        Some(url) if url.starts_with("https://") => {}
        Some(url) if url.starts_with("http://") && entry.flavor == "dev" => {}
        Some(_) => return Err(settings("storage endpoint must start with https://. Plain http is refused outside dev")),
        None if entry.kind == Kind::Azure => {
            return Err(settings("storage endpoint needs the Azure account address, such as https://ACCOUNT.blob.core.windows.net"));
        }
        None => {}
    }
    if entry.access_key.is_some() != entry.secret_key.is_some() {
        return Err(settings("storage access_key and secret_key go together: give both or neither"));
    }
    Ok(())
}

fn bucket_ok(name: &str) -> bool {
    let bytes = name.as_bytes();
    (2..=255).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn prefix_ok(prefix: &str) -> bool {
    // Each folder starts with a letter, digit or `_`, so `..` and `.` can never occur.
    prefix.len() <= 201
        && prefix.split('/').all(|part| {
            let bytes = part.as_bytes();
            bytes.first().is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        })
}
