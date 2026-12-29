//! The asker of a call: the verified caller that the engine gives with every
//! storage call, as `[handle, tenant, user, permissions]`, or NULL when there is
//! none. The engine fills it in; a client never sends it.

use v2_sdk::{Args, Error};

use crate::error::{failed, forbidden};
use crate::path::tenant_folder;

/// The longest tenant or user name the engine may pass.
const MAX_NAME: usize = 256;

/// Who is asking. `handle` is the engine's stale-safe number for this request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asker {
    pub handle: i64,
    pub tenant: String,
    pub user: String,
    pub permissions: Vec<String>,
}

impl Asker {
    /// Whether the caller holds `permission`, such as `files:share`.
    pub fn has(&self, permission: &str) -> bool {
        self.permissions.iter().any(|held| held == permission)
    }

    /// The tenant folder of the caller: where its files live.
    pub fn folder(&self) -> String {
        tenant_folder(&self.tenant)
    }

    /// The caller as the storage needs it for files: it must have a tenant.
    pub fn tenant(who: &Option<Asker>) -> Result<&Asker, Error> {
        match who {
            Some(asker) if !asker.tenant.is_empty() => Ok(asker),
            _ => Err(forbidden("files need the tenant of a request. Use them in a route that has one")),
        }
    }
}

/// Reads the asker at `index` of a call. NULL is `Ok(None)`; a wrong shape is an
/// internal error, because only the engine makes it.
pub fn from_arg(args: &Args<'_>, index: usize) -> Result<Option<Asker>, Error> {
    if args.is_null(index) {
        return Ok(None);
    }
    let asker = args.list(index)?;
    // The engine may add items at the end, such as whether the credential is limited.
    if asker.len() < 4 {
        return Err(failed("the asker must be [handle, tenant, user, permissions]"));
    }
    let handle = asker.int(0)?;
    let tenant = bounded(asker.text(1)?)?;
    let user = bounded(asker.text(2)?)?;
    let granted = asker.list(3)?;
    let mut permissions = Vec::with_capacity(granted.len());
    for at in 0..granted.len() {
        permissions.push(granted.text(at)?.to_owned());
    }
    Ok(Some(Asker { handle, tenant, user, permissions }))
}

fn bounded(text: &str) -> Result<String, Error> {
    if text.len() > MAX_NAME {
        return Err(failed("the asker holds a name that is too long"));
    }
    Ok(text.to_owned())
}
