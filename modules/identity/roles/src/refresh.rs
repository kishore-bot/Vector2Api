//! The role table of the engine, kept new. Each worker reads the number of changes
//! every `refresh` seconds and reads the tables only when it moved. A table lives
//! for twice that time from the moment its data was current; after that the engine
//! answers 503, because nobody can say whether a role was taken away.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::code::Code;
use crate::fault::Fault;
use crate::store::{Everything, Mode, Step, Store};

/// Writes a line to the log of the app.
pub(crate) type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// One user with a stored membership.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Holder {
    pub tenant: String,
    pub user: String,
    /// The place of the permissions in `sets`; many users share one.
    pub set: usize,
    /// The names of the roles.
    pub roles: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Snapshot {
    pub sets: Vec<Vec<String>>,
    pub members: Vec<Holder>,
}

/// The role table of the engine.
pub(crate) trait Table {
    fn replace(&self, fresh: Duration, snapshot: Snapshot) -> Step<'_, ()>;
    fn keep(&self, fresh: Duration) -> Step<'_, ()>;
}

/// Tenant and name of a stored role to its permissions.
type Stored<'a> = BTreeMap<(&'a str, &'a str), Option<&'a BTreeSet<&'a str>>>;
/// Tenant and user to their permissions and the names of their roles of the code.
type People<'a> = BTreeMap<(&'a str, &'a str), (BTreeSet<&'a str>, BTreeSet<&'a str>)>;

/// The stored rows as the engine takes them. A role with a name of the code, a
/// permission that the code does not know and a role that is gone give nothing.
pub(crate) fn snapshot(code: &Code, all: Everything) -> Snapshot {
    let mut grants: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for grant in &all.grants {
        if code.known.contains(&grant.permission) {
            grants.entry(&grant.role).or_default().insert(&grant.permission);
        }
    }
    let stored: Stored<'_> = all
        .roles
        .iter()
        .filter(|role| !code.taken(&role.name))
        .map(|role| ((role.tenant.as_str(), role.name.as_str()), grants.get(role.id.as_str())))
        .collect();
    let mut people: People<'_> = BTreeMap::new();
    for member in &all.members {
        let gives: Vec<&str> = if member.fixed {
            let Some(permissions) = code.roles.get(&member.role) else {
                continue;
            };
            permissions.iter().map(String::as_str).collect()
        } else {
            let Some(permissions) = stored.get(&(member.tenant.as_str(), member.role.as_str())) else {
                continue;
            };
            permissions.iter().flat_map(|set| set.iter().copied()).collect()
        };
        let (permissions, roles) = people.entry((&member.tenant, &member.user)).or_default();
        permissions.extend(gives);
        // Only a role of the code counts by its name in the engine.
        if member.fixed {
            roles.insert(&member.role);
        }
    }
    let owned = |names: &BTreeSet<&str>| names.iter().map(|&name| name.to_owned()).collect::<Vec<_>>();
    let mut made = Snapshot::default();
    let mut places: BTreeMap<Vec<String>, usize> = BTreeMap::new();
    for ((tenant, user), (permissions, roles)) in &people {
        let set = *places.entry(owned(permissions)).or_insert_with_key(|set| {
            made.sets.push(set.clone());
            made.sets.len() - 1
        });
        made.members.push(Holder { tenant: (*tenant).to_owned(), user: (*user).to_owned(), set, roles: owned(roles) });
    }
    made
}

/// Loads one after the other, so a slow read never replaces a newer table.
#[derive(Default)]
pub(crate) struct Renewal {
    /// The number of the table that the engine has. None: it must be read again.
    loaded: Mutex<Option<i64>>,
}

impl Renewal {
    /// Keeps the table if nothing changed, else reads it.
    pub(crate) async fn renew(&self, code: &Code, store: &dyn Store, table: &dyn Table) -> Result<(), Fault> {
        let mut loaded = self.loaded.lock().await;
        let asked = Instant::now();
        let number = store.number().await?;
        if *loaded == Some(number) {
            return table.keep((2 * code.refresh).saturating_sub(asked.elapsed())).await;
        }
        read(&mut loaded, code, store, table).await
    }

    /// After a change of this worker: it sees it before the call is answered. When
    /// that fails, the old table must not count any more.
    pub(crate) async fn changed(&self, code: &Code, store: &dyn Store, table: &dyn Table) -> Result<(), Fault> {
        let mut loaded = self.loaded.lock().await;
        *loaded = None;
        let done = read(&mut loaded, code, store, table).await;
        if done.is_err() {
            table.keep(Duration::ZERO).await?;
        }
        done
    }
}

async fn read(loaded: &mut Option<i64>, code: &Code, store: &dyn Store, table: &dyn Table) -> Result<(), Fault> {
    // Behind the lock of the number, so no change is half read.
    let session = store.session(Mode::Look).await?;
    let current = Instant::now();
    let number = session.number().await?;
    let all = session.everything().await?;
    // For a database whose lock does not hold writers back.
    if session.number().await? != number {
        return Err(Fault::Unavailable("the roles changed while they were read".into()));
    }
    session.commit().await?;
    let made = snapshot(code, all);
    table.replace((2 * code.refresh).saturating_sub(current.elapsed()), made).await?;
    *loaded = Some(number);
    Ok(())
}
