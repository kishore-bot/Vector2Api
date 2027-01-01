//! The calls of `Access`. Each change runs behind the lock of the number, asks
//! there what the caller may do at that moment, and writes its log row in the same
//! transaction. Nobody gives, changes or takes more than they have.

use std::collections::BTreeSet;

use crate::code::{Code, MANAGE, MOST_PERMISSIONS};
use crate::fault::Fault;
use crate::rights::{Actor, has_admin, lasting, rights, stored_gives};
use crate::store::{Entry, Member, Mode, Role, Session, Store, now};

const MOST_NAME: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RoleInfo {
    pub name: String,
    pub permissions: Vec<String>,
    /// Written in the code, so it cannot be changed here.
    pub fixed: bool,
}

/// One change that an admin asks for.
#[derive(Clone, Debug)]
pub(crate) enum Change {
    Add { name: String, permissions: Vec<String> },
    Set { name: String, permissions: Vec<String> },
    Remove { name: String },
    /// `until`: microseconds since 1970, None for a role without an end.
    Give { user: String, role: String, until: Option<i64> },
    Take { user: String, role: String },
}

pub(crate) fn role_name(name: &str) -> Result<(), Fault> {
    let mut letters = name.bytes();
    let first = letters.next().is_some_and(|first| first.is_ascii_lowercase());
    let rest = letters.all(|one| one.is_ascii_lowercase() || one.is_ascii_digit() || one == b'-');
    match first && rest && name.len() <= 64 {
        true => Ok(()),
        false => Err(Fault::invalid("role: use 1 to 64 letters a-z, digits and -")),
    }
}

fn person_name(what: &str, value: &str) -> Result<(), Fault> {
    match value.trim().is_empty() || value.len() > MOST_NAME {
        true => Err(Fault::invalid(format!("{what}: use 1 to 256 bytes"))),
        false => Ok(()),
    }
}

/// A name for a stored role: not one of the code.
fn own_name(code: &Code, name: &str) -> Result<(), Fault> {
    role_name(name)?;
    match code.taken(name) {
        true => Err(Fault::Conflict(format!("the role {name} is part of the code. Take another name"))),
        false => Ok(()),
    }
}

fn wanted(code: &Code, permissions: &[String]) -> Result<BTreeSet<String>, Fault> {
    if permissions.is_empty() || permissions.len() > MOST_PERMISSIONS {
        return Err(Fault::invalid("permissions: a role has 1 to 1024"));
    }
    if permissions.iter().any(|name| !code.known.contains(name)) {
        return Err(Fault::invalid("permissions: use only permissions that the code declares"));
    }
    Ok(permissions.iter().cloned().collect())
}

/// Nobody can hand out, or take away, more than they have.
fn within<'a>(mine: &BTreeSet<String>, asked: impl IntoIterator<Item = &'a String>) -> Result<(), Fault> {
    let more: Vec<&str> = asked.into_iter().filter(|name| !mine.contains(*name)).map(String::as_str).take(5).collect();
    match more.is_empty() {
        true => Ok(()),
        false => Err(Fault::forbidden(format!("you do not have {} yourself", more.join(", ")))),
    }
}

async fn manager(code: &Code, session: &dyn Session, actor: &Actor) -> Result<BTreeSet<String>, Fault> {
    let mine = rights(code, session, actor).await?;
    match mine.contains(MANAGE) {
        true => Ok(mine),
        false => Err(Fault::forbidden("roles need the permission access:manage")),
    }
}

async fn stored(session: &dyn Session, tenant: &str, name: &str) -> Result<Role, Fault> {
    let found = session.role(tenant, name).await?;
    found.ok_or_else(|| Fault::NotFound(format!("there is no stored role {name}")))
}

/// Like [`within`], for what outlives this call: not more than the actor has until
/// then.
fn within_lasting<'a>(mine: &BTreeSet<String>, asked: impl IntoIterator<Item = &'a String>) -> Result<(), Fault> {
    let more: Vec<&str> = asked.into_iter().filter(|name| !mine.contains(*name)).map(String::as_str).take(5).collect();
    match more.is_empty() {
        true => Ok(()),
        false => Err(Fault::forbidden(format!("you do not have {} for that long yourself", more.join(", ")))),
    }
}

/// The member of `user` and `role`, as `give` makes it: a name of a role of the
/// code means that role.
fn member(code: &Code, tenant: &str, user: &str, role: &str, ends: Option<i64>) -> Member {
    let fixed = code.roles.contains_key(role);
    Member { tenant: tenant.to_owned(), user: user.to_owned(), role: role.to_owned(), fixed, ends }
}

/// What a membership hands out.
async fn hands(code: &Code, session: &dyn Session, member: &Member) -> Result<BTreeSet<String>, Fault> {
    if member.fixed {
        return Ok(code.roles.get(&member.role).cloned().unwrap_or_default());
    }
    let role = stored(session, &member.tenant, &member.role).await?;
    if code.taken(&role.name) {
        return Err(Fault::Conflict(format!("{} has a name of the code now. Remove the stored role", role.name)));
    }
    stored_gives(code, session, &role).await
}

/// Makes the change in the session. Gives the log row, or None when nothing changed.
async fn apply(
    code: &Code,
    session: &dyn Session,
    actor: &Actor,
    mine: &BTreeSet<String>,
    change: &Change,
) -> Result<Option<Entry>, Fault> {
    let tenant = actor.tenant.as_str();
    let entry = |action, role: &str, detail: String| {
        let (tenant, actor) = (tenant.to_owned(), actor.user.clone());
        Some(Entry { tenant, actor, action, role: role.to_owned(), detail })
    };
    let joined = |names: &BTreeSet<String>| names.iter().map(String::as_str).collect::<Vec<_>>().join(" ");
    match change {
        Change::Add { name, permissions } => {
            own_name(code, name)?;
            let wanted = wanted(code, permissions)?;
            within(mine, &wanted)?;
            within_lasting(&lasting(code, session, actor, None).await?, &wanted)?;
            if session.role(tenant, name).await?.is_some() {
                return Err(Fault::Conflict(format!("there is a role {name} already")));
            }
            let role = session.add_role(tenant, name).await?;
            for permission in &wanted {
                session.add_grant(&role, permission).await?;
            }
            Ok(entry("add role", name, joined(&wanted)))
        }
        Change::Set { name, permissions } => {
            own_name(code, name)?;
            let wanted = wanted(code, permissions)?;
            let role = stored(session, tenant, name).await?;
            let old: BTreeSet<String> = session.grants_of(&role).await?.into_iter().collect();
            within(mine, &wanted)?;
            within(mine, old.iter().filter(|name| code.known.contains(*name)))?;
            within_lasting(&lasting(code, session, actor, None).await?, wanted.difference(&old))?;
            for permission in old.difference(&wanted) {
                session.remove_grant(&role, permission).await?;
            }
            for permission in wanted.difference(&old) {
                session.add_grant(&role, permission).await?;
            }
            Ok(entry("change role", name, joined(&wanted)))
        }
        Change::Remove { name } => {
            // Also a role whose name the code has taken since: it must be removable.
            role_name(name)?;
            let role = stored(session, tenant, name).await?;
            let old: BTreeSet<String> = session.grants_of(&role).await?.into_iter().collect();
            within(mine, old.iter().filter(|name| code.known.contains(*name)))?;
            // Its members too, or adding the role again would bring them back.
            for member in session.members_with(tenant, name, false).await? {
                session.remove_member(&member).await?;
            }
            session.remove_role(&role).await?;
            Ok(entry("remove role", name, joined(&old)))
        }
        Change::Give { user, role, until } => {
            person_name("user_id", user)?;
            role_name(role)?;
            if until.is_some_and(|until| until <= now()) {
                return Err(Fault::invalid("until: use a time that is still to come"));
            }
            actor.not_itself(tenant, user)?;
            let member = member(code, tenant, user, role, *until);
            let gives = hands(code, session, &member).await?;
            within(mine, &gives)?;
            within_lasting(&lasting(code, session, actor, *until).await?, &gives)?;
            // The same role again only moves its end. One that is over has its row still.
            let held = session.members_of(tenant, user).await?;
            if let Some(old) = held.iter().find(|one| one.role == member.role && one.fixed == member.fixed) {
                if old.ends == member.ends {
                    return Ok(None);
                }
                session.remove_member(old).await?;
            }
            session.add_member(&member).await?;
            Ok(entry(if until.is_some() { "give for a time" } else { "give" }, role, user.clone()))
        }
        Change::Take { user, role } => {
            person_name("user_id", user)?;
            role_name(role)?;
            let (held, at) = (session.members_of(tenant, user).await?, now());
            let found: Vec<&Member> = held.iter().filter(|one| one.role == *role && one.counts(at)).collect();
            if found.is_empty() {
                return Err(Fault::NotFound(format!("this user does not have the role {role}")));
            }
            for member in found {
                // A membership that gives nothing any more may always go.
                let gives = match member.fixed {
                    true => code.roles.get(role).cloned().unwrap_or_default(),
                    false => match session.role(tenant, role).await? {
                        Some(stored) => stored_gives(code, session, &stored).await?,
                        None => BTreeSet::new(),
                    },
                };
                within(mine, &gives)?;
                session.remove_member(member).await?;
            }
            Ok(entry("take", role, user.clone()))
        }
    }
}

/// One change, in one transaction. A tenant that had an admin keeps one, so of two
/// admins that remove each other at the same moment only the first one wins.
pub(crate) async fn change(code: &Code, store: &dyn Store, actor: &Actor, change: &Change) -> Result<(), Fault> {
    actor.person()?;
    let session = store.session(Mode::Change).await?;
    let mine = manager(code, &*session, actor).await?;
    let had = has_admin(code, &*session, &actor.tenant).await?;
    let Some(entry) = apply(code, &*session, actor, &mine, change).await? else {
        return Ok(());
    };
    if had && !has_admin(code, &*session, &actor.tenant).await? {
        return Err(Fault::Conflict("this would leave the tenant without an admin. Make another one first".into()));
    }
    session.log(entry).await?;
    session.commit().await
}

/// The first admin of a tenant, for trusted code such as a sign-up. It asks for no
/// permission, so it works only while the tenant has no stored admin.
pub(crate) async fn first_admin(
    code: &Code,
    store: &dyn Store,
    actor: Option<&Actor>,
    tenant: &str,
    user: &str,
    role: &str,
) -> Result<(), Fault> {
    if actor.is_some_and(|actor| actor.limited || actor.work) {
        return Err(Fault::forbidden("an API key or background work cannot make an admin"));
    }
    person_name("tenant", tenant)?;
    person_name("user_id", user)?;
    role_name(role)?;
    if let Some(actor) = actor {
        actor.not_itself(tenant, user)?;
    }
    if !code.admin_roles().iter().any(|name| name == role) {
        return Err(Fault::invalid("role: the first admin needs a role of the code with AccessCan.MANAGE"));
    }
    let session = store.session(Mode::Change).await?;
    if has_admin(code, &*session, tenant).await? {
        return Err(Fault::Conflict("this tenant has an admin already".into()));
    }
    let member = member(code, tenant, user, role, None);
    // The same role for a time, or one whose time is over, gives its place.
    for old in session.members_of(tenant, user).await?.iter().filter(|one| one.role == role && one.fixed) {
        session.remove_member(old).await?;
    }
    session.add_member(&member).await?;
    let actor = actor.map_or(user, |actor| actor.user.as_str()).to_owned();
    let entry = Entry { tenant: tenant.to_owned(), actor, action: "first admin", role: role.to_owned(), detail: user.to_owned() };
    session.log(entry).await?;
    session.commit().await
}

/// The roles of the code, then the stored ones of the tenant.
pub(crate) async fn roles(code: &Code, store: &dyn Store, actor: &Actor) -> Result<Vec<RoleInfo>, Fault> {
    actor.person()?;
    let session = store.session(Mode::Look).await?;
    manager(code, &*session, actor).await?;
    let mut found: Vec<RoleInfo> = code
        .roles
        .iter()
        .map(|(name, permissions)| RoleInfo {
            name: name.clone(),
            permissions: permissions.iter().cloned().collect(),
            fixed: true,
        })
        .collect();
    let mut stored = session.roles(&actor.tenant).await?;
    stored.sort_by(|one, other| one.name.cmp(&other.name));
    let grants = session.grants(&actor.tenant).await?;
    for role in stored.iter().filter(|role| !code.taken(&role.name)) {
        let mine = grants.iter().filter(|grant| grant.role == role.id);
        let known = mine.filter(|grant| code.known.contains(&grant.permission));
        let mut permissions: Vec<String> = known.map(|grant| grant.permission.clone()).collect();
        permissions.sort();
        found.push(RoleInfo { name: role.name.clone(), permissions, fixed: false });
    }
    Ok(found)
}

/// The names of the roles that are stored for a user.
pub(crate) async fn roles_of(code: &Code, store: &dyn Store, actor: &Actor, user: &str) -> Result<Vec<String>, Fault> {
    actor.person()?;
    person_name("user_id", user)?;
    let session = store.session(Mode::Look).await?;
    manager(code, &*session, actor).await?;
    let (members, at) = (session.members_of(&actor.tenant, user).await?, now());
    let names: BTreeSet<String> = members.into_iter().filter(|one| one.counts(at)).map(|one| one.role).collect();
    Ok(names.into_iter().collect())
}

/// When a role of a user ends, or None: it has no end, or the user does not have it.
pub(crate) async fn ends(code: &Code, store: &dyn Store, actor: &Actor, user: &str, role: &str) -> Result<Option<i64>, Fault> {
    actor.person()?;
    person_name("user_id", user)?;
    role_name(role)?;
    let session = store.session(Mode::Look).await?;
    manager(code, &*session, actor).await?;
    let (members, at) = (session.members_of(&actor.tenant, user).await?, now());
    let held: Vec<Option<i64>> = members.iter().filter(|one| one.role == role && one.counts(at)).map(|one| one.ends).collect();
    // A name of the code and an old stored one may both be there: the later counts.
    Ok(if held.contains(&None) { None } else { held.into_iter().flatten().max() })
}

/// The users that have a role.
pub(crate) async fn members(code: &Code, store: &dyn Store, actor: &Actor, role: &str) -> Result<Vec<String>, Fault> {
    actor.person()?;
    role_name(role)?;
    let session = store.session(Mode::Look).await?;
    manager(code, &*session, actor).await?;
    let found = session.members_with(&actor.tenant, role, code.roles.contains_key(role)).await?;
    let at = now();
    let users: BTreeSet<String> = found.into_iter().filter(|one| one.counts(at)).map(|one| one.user).collect();
    Ok(users.into_iter().collect())
}
