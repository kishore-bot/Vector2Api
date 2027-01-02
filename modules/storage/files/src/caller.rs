//! Who asks: the asker cell of the engine, `[handle, tenant, user, permissions]`.

use v2_sdk::{Args, Error, Val};

#[derive(Debug, Clone)]
pub(crate) struct Caller {
    /// The asker as it came, for the calls to storage.
    pub asker: Val,
    pub tenant: String,
    pub user: String,
    pub permissions: Vec<String>,
}

impl Caller {
    /// Tenant and user.
    pub(crate) fn name(&self) -> (&str, &str) {
        (&self.tenant, &self.user)
    }

    /// Refuses a caller without `permission`.
    pub(crate) fn needs(&self, permission: &str) -> Result<(), Error> {
        if self.permissions.iter().any(|held| held == permission) {
            Ok(())
        } else {
            Err(Error::refused("E_FORBIDDEN", format!("this needs the {permission} permission")))
        }
    }
}

/// The signed-in user at `index`, who must have a tenant.
pub(crate) fn of(args: &Args<'_>, index: usize) -> Result<Caller, Error> {
    let unknown = || Error::refused("E_UNAUTHORIZED", "sign in to use files");
    if args.is_null(index) {
        return Err(unknown());
    }
    let asker = args.list(index)?;
    let tenant = asker.text(1)?.to_owned();
    if tenant.is_empty() {
        return Err(unknown());
    }
    let held = asker.list(3)?;
    let mut permissions = Vec::with_capacity(held.len());
    for at in 0..held.len() {
        permissions.push(held.text(at)?.to_owned());
    }
    Ok(Caller { asker: asker.to_val(), tenant, user: asker.text(2)?.to_owned(), permissions })
}
