//! Memberships of a user who leaves: an account that was deleted or switched off,
//! or a user of an outside provider that the app forgets.
//!
//! Without this the rows would stay, and a tenant could count an admin that no
//! longer exists.

use std::collections::BTreeSet;

use crate::code::Code;
use crate::fault::Fault;
use crate::refresh::{Renewal, Table};
use crate::rights::{Actor, has_admin, rights, stored_gives};
use crate::store::{Entry, Member, Mode, Session, Store};

/// The actor of the log for `roles.forget/1`: the module that owns the accounts.
const ACCOUNTS: &str = "login";

/// Removes the memberships, with one row of the log for each, as `take` writes it.
async fn drop_all(session: &dyn Session, members: &[Member], actor: &str) -> Result<(), Fault> {
    for member in members {
        session.remove_member(member).await?;
        let entry = Entry {
            tenant: member.tenant.clone(),
            actor: actor.to_owned(),
            action: "forget",
            role: member.role.clone(),
            detail: member.user.clone(),
        };
        session.log(entry).await?;
    }
    Ok(())
}

/// For the module that owns the accounts: all memberships of this user go, also
/// those of the last admin, because that account cannot act any more (then
/// `first_admin` works again). With `transaction` this happens in the transaction
/// of the caller, on the same database entry, and counts when the caller commits.
/// `true`: there was a membership.
pub(crate) async fn forget(store: &dyn Store, tenant: &str, user: &str, transaction: Option<i64>) -> Result<bool, Fault> {
    let session = match transaction {
        Some(transaction) => store.join(transaction).await?,
        None => store.session(Mode::Change).await?,
    };
    let members = session.members_of(tenant, user).await?;
    if members.is_empty() {
        return Ok(false);
    }
    drop_all(&*session, &members, ACCOUNTS).await?;
    session.commit().await?;
    Ok(true)
}

/// `forget` for a call of this worker, which also has to stop counting here.
/// `Some`: the rows are gone, but the table could not be read again.
pub(crate) async fn forget_here(
    store: &dyn Store,
    renewal: &Renewal,
    code: &Code,
    table: &dyn Table,
    tenant: &str,
    user: &str,
    transaction: Option<i64>,
) -> Result<Option<Fault>, Fault> {
    // In a transaction of the caller nothing is committed yet. The number moved
    // with it, so every worker reads it at its next refresh.
    if !forget(store, tenant, user, transaction).await? || transaction.is_some() {
        return Ok(None);
    }
    Ok(renewal.changed(code, store, table).await.err())
}

/// What `member` hands out now; nothing for a role that is gone.
async fn hands(code: &Code, session: &dyn Session, member: &Member) -> Result<BTreeSet<String>, Fault> {
    if member.fixed {
        return Ok(code.roles.get(&member.role).cloned().unwrap_or_default());
    }
    match session.role(&member.tenant, &member.role).await? {
        Some(role) => stored_gives(code, session, &role).await,
        None => Ok(BTreeSet::new()),
    }
}

/// `Roles.forget_user`, for apps whose users come from outside. In a request the
/// rules of `take` hold: an admin who takes no more than they have, and the tenant
/// keeps an admin. Outside a request the code is trusted and names the tenant.
pub(crate) async fn forget_user(
    code: &Code,
    store: &dyn Store,
    actor: Option<&Actor>,
    tenant: Option<&str>,
    user: &str,
) -> Result<(), Fault> {
    if user.trim().is_empty() || user.len() > 256 {
        return Err(Fault::invalid("user_id: use 1 to 256 bytes"));
    }
    let tenant = match actor {
        Some(actor) => {
            actor.person()?;
            if tenant.is_some_and(|tenant| tenant != actor.tenant) {
                return Err(Fault::forbidden("a request manages roles of its own tenant only"));
            }
            actor.tenant.as_str()
        }
        None => tenant.ok_or_else(|| Fault::invalid("tenant: name it when no request runs"))?,
    };
    if tenant.trim().is_empty() || tenant.len() > 256 {
        return Err(Fault::invalid("tenant: use 1 to 256 bytes"));
    }
    let session = store.session(Mode::Change).await?;
    let members = session.members_of(tenant, user).await?;
    if let Some(actor) = actor {
        let mine = rights(code, &*session, actor).await?;
        if !mine.contains(crate::code::MANAGE) {
            return Err(Fault::forbidden("roles need the permission access:manage"));
        }
        for member in &members {
            if !hands(code, &*session, member).await?.is_subset(&mine) {
                return Err(Fault::forbidden("this user has more than you have yourself"));
            }
        }
    }
    if members.is_empty() {
        return Ok(());
    }
    let had = actor.is_some() && has_admin(code, &*session, tenant).await?;
    drop_all(&*session, &members, actor.map_or("app", |actor| actor.user.as_str())).await?;
    if had && !has_admin(code, &*session, tenant).await? {
        return Err(Fault::Conflict("this would leave the tenant without an admin. Make another one first".into()));
    }
    session.commit().await
}
