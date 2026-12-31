//! Who asks: the asker cell of the engine, `[handle, tenant, user, permissions]`.

use v2_sdk::{Args, Error, Val};

use crate::layout;

/// A signed-in user that may upload.
#[derive(Debug, Clone)]
pub(crate) struct Caller {
    /// The asker as it came, for the calls to storage.
    pub asker: Val,
    /// The folder of the uploads of this user, below `_uploads`.
    pub folder: String,
    pub tenant: String,
}

impl Caller {
    /// Whose bodies are counted together: one user of one tenant.
    pub(crate) fn sender(&self) -> String {
        format!("{}\n{}", self.tenant, self.folder)
    }
}

/// The caller at `index`, who must have a tenant, a user and `permission`.
pub(crate) fn of(args: &Args<'_>, index: usize, permission: &str) -> Result<Caller, Error> {
    let unknown = || Error::refused("E_UNAUTHORIZED", "sign in to upload");
    if args.is_null(index) {
        return Err(unknown());
    }
    let asker = args.list(index)?;
    let (tenant, user) = (asker.text(1)?, asker.text(2)?);
    if tenant.is_empty() || user.is_empty() {
        return Err(unknown());
    }
    let held = asker.list(3)?;
    let mut allowed = false;
    for at in 0..held.len() {
        allowed |= held.text(at)? == permission;
    }
    if !allowed {
        return Err(Error::refused("E_FORBIDDEN", format!("uploading needs the {permission} permission")));
    }
    // The tenant is kept apart by storage, the user by the folder.
    Ok(Caller { asker: asker.to_val(), folder: layout::user_folder(user), tenant: tenant.to_owned() })
}
