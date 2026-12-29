//! Who may ask for whose data. The tenant and the caller come from the engine's
//! caller cell, never from an argument.

use v2_sdk::{Args, Error};

use crate::errors::{forbidden, invalid};

/// The longest user id.
const MAX_NAME: usize = 256;

#[derive(Clone, Debug, Default)]
pub(crate) struct Caller {
    pub(crate) tenant: String,
    pub(crate) user: String,
    pub(crate) permissions: Vec<String>,
    /// A limited credential, such as an API key.
    pub(crate) limited: bool,
}

/// The caller at `index`, `[handle, tenant, user, permissions]`. Without one, or
/// without a tenant, nothing is done.
pub(crate) fn caller(args: &Args<'_>, index: usize) -> Result<Caller, Error> {
    if args.is_null(index) {
        return Err(Error::refused("E_UNAUTHORIZED", "sign in to ask for the data of a person"));
    }
    let cell = args.list(index)?;
    let (tenant, user) = (cell.text(1)?, cell.text(2)?);
    if tenant.is_empty() {
        return Err(forbidden("the data of a person needs the tenant of a caller"));
    }
    let held = cell.list(3)?;
    let permissions = (0..held.len()).map(|at| held.text(at).map(str::to_owned)).collect::<Result<_, _>>()?;
    // Unknown is limited, as `login` reads the cell.
    let limited = cell.bool(4).unwrap_or(true);
    Ok(Caller { tenant: tenant.to_owned(), user: user.to_owned(), permissions, limited })
}

impl Caller {
    fn holds(&self, permission: &str) -> bool {
        self.permissions.iter().any(|held| held == permission)
    }

    /// An API key cannot plan or run an erase, as it cannot delete an account.
    pub(crate) fn full(&self) -> Result<(), Error> {
        if self.limited {
            return Err(forbidden("an API key cannot erase the data of a person. Log in"));
        }
        Ok(())
    }

    /// A user asks for their own data; for another one the permission is needed.
    pub(crate) fn may(&self, person: &str, permission: &str) -> Result<(), Error> {
        if person.is_empty() || person.len() > MAX_NAME || person.contains('\0') {
            return Err(invalid("a user id has 1 to 256 bytes"));
        }
        if person == self.user || self.holds(permission) {
            return Ok(());
        }
        Err(forbidden("only the user, or a caller with the permission of [userdata], may ask for this data"))
    }
}
