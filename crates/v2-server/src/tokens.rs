//! Fixed tokens of the dev flavor. The manifest holds only their SHA-256, so
//! the file gives nobody a token. Tenants and callers are numbered as in the
//! Python-hosted server: callers in token order, tenants by first use.

use v2_core::{Authenticator, Caller, MAX_PERMISSIONS, valid_permission};

use crate::manifest::TokenSpec;

pub struct DigestTokens {
    /// SHA-256 of each token, and its caller.
    known: Vec<([u8; 32], Caller)>,
    permissions: Vec<Vec<String>>,
    rate_subjects: Vec<Option<(String, String)>>,
}

impl DigestTokens {
    /// The tokens, and the name of each tenant number.
    ///
    /// # Errors
    /// A digest or a permission that is not written right.
    pub fn new(tokens: &[TokenSpec]) -> Result<(Self, Vec<Box<str>>), String> {
        let mut tenants: Vec<Box<str>> = Vec::new();
        let mut known = Vec::with_capacity(tokens.len());
        let mut permissions = Vec::with_capacity(tokens.len());
        let mut rate_subjects = Vec::with_capacity(tokens.len());
        for (token, id) in tokens.iter().zip(0u32..) {
            let digest = hex32(&token.sha256).ok_or("a token digest is 64 hex digits")?;
            let tenant = match tenants.iter().position(|name| **name == *token.tenant) {
                Some(at) => at,
                None => {
                    tenants.push(token.tenant.as_str().into());
                    tenants.len() - 1
                }
            };
            if token.permissions.len() > MAX_PERMISSIONS
                || !token.permissions.iter().all(|name| valid_permission(name))
            {
                return Err("Check the caller's permission names".into());
            }
            let tenant = u32::try_from(tenant).map_err(|_| "too many tenants")?;
            known.push((digest, Caller { id, tenant }));
            permissions.push(token.permissions.clone());
            rate_subjects.push(
                token
                    .rate_subject
                    .as_ref()
                    .map(|subject| (token.tenant.clone(), subject.clone())),
            );
        }
        Ok((
            Self {
                known,
                permissions,
                rate_subjects,
            },
            tenants,
        ))
    }
}

impl Authenticator for DigestTokens {
    fn verify(&self, token: &[u8]) -> Option<Caller> {
        let digest = ring::digest::digest(&ring::digest::SHA256, token);
        // Every entry in full, so timing says nothing about which one fits.
        let mut found = None;
        for (known, caller) in &self.known {
            let same = known
                .iter()
                .zip(digest.as_ref())
                .fold(0u8, |acc, (x, y)| acc | (x ^ y))
                == 0;
            if same {
                found = Some(*caller);
            }
        }
        found
    }

    fn permits(&self, caller: Caller, permission: &str) -> bool {
        self.permissions
            .get(caller.id as usize)
            .is_some_and(|names| names.iter().any(|name| name == permission))
    }

    fn rate_subject(&self, caller: Caller) -> Option<(&str, &str)> {
        self.rate_subjects
            .get(caller.id as usize)?
            .as_ref()
            .map(|(tenant, account)| (tenant.as_str(), account.as_str()))
    }
}

fn hex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut out = [0; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::sha256_hex;

    fn spec(token: &str, tenant: &str, permissions: &[&str]) -> TokenSpec {
        TokenSpec {
            sha256: sha256_hex(token.as_bytes()),
            tenant: tenant.into(),
            permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
            rate_subject: None,
        }
    }

    #[test]
    fn numbers_like_the_python_server() {
        let specs = [
            spec("blue", "blue", &[]),
            spec("green", "green", &["orders.read"]),
            spec("blue-2", "blue", &[]),
        ];
        let (tokens, tenants) = DigestTokens::new(&specs).unwrap();
        assert_eq!(
            tenants,
            vec!["blue".into(), "green".into()] as Vec<Box<str>>
        );
        assert_eq!(tokens.verify(b"blue-2"), Some(Caller { id: 2, tenant: 0 }));
        let green = tokens.verify(b"green").unwrap();
        assert_eq!(green, Caller { id: 1, tenant: 1 });
        assert!(tokens.permits(green, "orders.read"));
        assert!(!tokens.permits(Caller { id: 0, tenant: 0 }, "orders.read"));
        assert_eq!(tokens.verify(b"red"), None);
        assert_eq!(tokens.verify(b""), None);
    }

    #[test]
    fn refuses_bad_digests_and_permissions() {
        let mut bad = spec("x", "t", &[]);
        bad.sha256.truncate(10);
        assert!(DigestTokens::new(&[bad]).is_err());
        assert!(DigestTokens::new(&[spec("x", "t", &["has space"])]).is_err());
    }
}
