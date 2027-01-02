//! What a user may do at this moment, asked of the database. No claim of a role
//! table in memory counts here.

use std::collections::BTreeSet;

use crate::code::{Code, MANAGE};
use crate::fault::Fault;
use crate::store::{Member, Role, Session, now};

/// The verified caller of a request, as the engine says it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Actor {
    pub tenant: String,
    pub user: String,
    /// What the token itself says. Empty for background work.
    pub claims: Vec<String>,
    /// Nothing outside of this counts.
    pub cap: Option<Vec<String>>,
    /// A limited credential, such as an API key.
    pub limited: bool,
    /// Background work, not a request.
    pub work: bool,
    /// A fixed token of `tokens=`, which only `dev` takes.
    pub fixed: bool,
}

impl Actor {
    /// A role that a fixed token stores for its own name would stay when the token
    /// is gone, and give that name rights in a real run.
    pub(crate) fn not_itself(&self, tenant: &str, user: &str) -> Result<(), Fault> {
        match self.fixed && self.tenant == tenant && self.user == user {
            true => Err(Fault::forbidden(
                "a fixed token of tokens= cannot give a role to its own user: the role would stay \
                 when the token is gone. Sign in with a real account",
            )),
            false => Ok(()),
        }
    }

    /// The one check for every call about stored roles.
    pub(crate) fn person(&self) -> Result<(), Fault> {
        if self.limited {
            return Err(Fault::forbidden("an API key cannot do this. Log in."));
        }
        if self.work || self.user.is_empty() || self.tenant.is_empty() {
            return Err(Fault::forbidden("roles are changed in a request of a known user"));
        }
        Ok(())
    }
}

/// What the stored role gives. A role with the name of a role or a permission of
/// the code gives nothing, and a permission that the code does not know neither.
pub(crate) async fn stored_gives(
    code: &Code,
    session: &dyn Session,
    role: &Role,
) -> Result<BTreeSet<String>, Fault> {
    if code.taken(&role.name) {
        return Ok(BTreeSet::new());
    }
    let mut found: BTreeSet<String> = session.grants_of(role).await?.into_iter().collect();
    found.retain(|name| code.known.contains(name));
    Ok(found)
}

async fn member_gives(code: &Code, session: &dyn Session, member: &Member) -> Result<BTreeSet<String>, Fault> {
    if member.fixed {
        return Ok(code.roles.get(&member.role).cloned().unwrap_or_default());
    }
    match session.role(&member.tenant, &member.role).await? {
        Some(role) => stored_gives(code, session, &role).await,
        None => Ok(BTreeSet::new()),
    }
}

/// The token, the roles of the code that it names, the stored memberships of this
/// moment, and then the cap.
pub(crate) async fn rights(code: &Code, session: &dyn Session, actor: &Actor) -> Result<BTreeSet<String>, Fault> {
    let at = now();
    rights_by(code, session, actor, |member| member.counts(at)).await
}

/// The rights that the actor has until then at least (None: without an end). More
/// than these cannot be handed on: else a role for a week would make one for ever.
pub(crate) async fn lasting(
    code: &Code,
    session: &dyn Session,
    actor: &Actor,
    until: Option<i64>,
) -> Result<BTreeSet<String>, Fault> {
    let at = now();
    rights_by(code, session, actor, |member| member.counts(at) && member.outlasts(until)).await
}

async fn rights_by(
    code: &Code,
    session: &dyn Session,
    actor: &Actor,
    counts: impl Fn(&Member) -> bool,
) -> Result<BTreeSet<String>, Fault> {
    let mut found: BTreeSet<String> = actor.claims.iter().cloned().collect();
    for name in &actor.claims {
        if let Some(permissions) = code.roles.get(name) {
            found.extend(permissions.iter().cloned());
        }
    }
    for member in session.members_of(&actor.tenant, &actor.user).await?.into_iter().filter(counts) {
        found.extend(member_gives(code, session, &member).await?);
    }
    if let Some(cap) = &actor.cap {
        found.retain(|name| cap.contains(name));
    }
    Ok(found)
}

/// Whether some user of the tenant has a stored membership without an end that may
/// manage: one that ends would leave the tenant without an admin by itself.
/// Admins that only their token makes are not known here.
pub(crate) async fn has_admin(code: &Code, session: &dyn Session, tenant: &str) -> Result<bool, Fault> {
    for name in code.admin_roles() {
        if session.members_with(tenant, &name, true).await?.iter().any(|member| member.ends.is_none()) {
            return Ok(true);
        }
    }
    let roles = session.roles(tenant).await?;
    for grant in session.grants(tenant).await? {
        if grant.permission != MANAGE {
            continue;
        }
        let role = roles.iter().find(|role| role.id == grant.role && !code.taken(&role.name));
        if let Some(role) = role
            && session.members_with(tenant, &role.name, false).await?.iter().any(|member| member.ends.is_none())
        {
            return Ok(true);
        }
    }
    Ok(false)
}
