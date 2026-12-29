//! Who asks: the asker cell of the engine, `[handle, tenant, user, permissions]`.
//! Without a caller of a tenant nothing is read or written.

use v2_sdk::{Args, Error, Val};

#[derive(Debug)]
pub(crate) struct Asker {
    pub(crate) tenant: String,
    /// Those that count for this request: token, roles and cap of the engine.
    permissions: Vec<String>,
}

impl Asker {
    pub(crate) fn may(&self, permission: Option<&str>) -> bool {
        permission.is_none_or(|wanted| self.permissions.iter().any(|held| held == wanted))
    }
}

pub(crate) fn forbidden() -> Error {
    Error::refused("E_FORBIDDEN", "this needs a signed-in user of a tenant")
}

/// The cell, which is NULL without a caller.
fn of_cell(cell: &Val) -> Result<Asker, Error> {
    let Val::List(cell) = cell else { return Err(forbidden()) };
    let [_, Val::Text(tenant), _, Val::List(held), ..] = &cell[..] else { return Err(forbidden()) };
    if tenant.is_empty() {
        return Err(forbidden());
    }
    let permissions = held
        .iter()
        .map(|one| match one {
            Val::Text(name) => Ok(name.clone()),
            _ => Err(forbidden()),
        })
        .collect::<Result<_, _>>()?;
    Ok(Asker { tenant: tenant.clone(), permissions })
}

pub(crate) fn asker(args: &Args<'_>, at: usize) -> Result<Asker, Error> {
    if args.is_null(at) {
        return Err(forbidden());
    }
    of_cell(&args.list(at)?.to_val())
}

#[cfg(test)]
impl Asker {
    pub(crate) fn of(tenant: &str, permissions: &[&str]) -> Self {
        Self { tenant: tenant.into(), permissions: permissions.iter().map(|one| (*one).to_owned()).collect() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(tenant: Val) -> Val {
        Val::list([Val::Int(1), tenant, Val::from("u"), Val::list([Val::from("parks:read")])])
    }

    #[test]
    fn without_a_caller_of_a_tenant_nothing_is_read() {
        let found = of_cell(&cell(Val::from("acme"))).unwrap();
        assert_eq!(found.tenant, "acme");
        assert!(found.may(None) && found.may(Some("parks:read")) && !found.may(Some("parks:write")));
        for wrong in [Val::Null, cell(Val::Null), cell(Val::from("")), Val::list([Val::Int(1)])] {
            assert!(of_cell(&wrong).is_err(), "{wrong:?}");
        }
    }
}
