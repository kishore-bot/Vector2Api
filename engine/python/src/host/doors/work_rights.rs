//! Who a run of work acts for. Its permissions were stored with the job, days ago
//! perhaps, so the roles of today and the rights of today (`[auth] rights`) are
//! asked before it gets them.

use std::sync::{Arc, Weak};
use std::time::Duration;

use v2_abi::{Answer, Cell, Value, shape};
use v2_loader::Set;
use v2_security::{AccessTable, Identity, Verified, valid_permission};

/// The services that say what an account may do today.
pub(crate) struct Rights {
    set: Weak<Set>,
    targets: Box<[u32]>,
    /// Every auth module of the app has one, so an account that none knows is gone.
    all: bool,
}

/// What the rights services said about the user of a run.
#[derive(Debug)]
pub(super) enum Direct {
    /// No user, no such service, or the account is of a module that cannot say.
    NotAsked,
    /// The permissions that the account has directly, at this moment.
    Today(Vec<String>),
    /// Every auth module can say, and none knows the account.
    Gone,
}

impl Rights {
    /// `targets` are the rights services; `modules` is the number of auth modules.
    pub(crate) fn new(set: Weak<Set>, targets: Vec<u32>, modules: usize) -> Option<Self> {
        let all = targets.len() == modules;
        let targets: Box<[u32]> = targets.into();
        (!targets.is_empty()).then_some(Self { set, targets, all })
    }

    /// The first module that knows the account wins. An error means "cannot tell",
    /// and is never read as a yes.
    pub(super) async fn ask(&self, tenant: &str, user: &str, limit: Duration) -> Result<Direct, ()> {
        let asked = async {
            for &target in &self.targets {
                let call = {
                    let set = self.set.upgrade().ok_or(())?;
                    let items = [Cell::text(tenant).map_err(drop)?, Cell::text(user).map_err(drop)?];
                    set.call(target, &Cell::list(&items).map_err(drop)?)
                };
                let answer = call.await.map_err(|error| cannot(&error.code))?;
                if let Some(names) = read(&answer).map_err(|()| cannot("bad_answer"))? {
                    return Ok(Direct::Today(names));
                }
            }
            Ok(if self.all { Direct::Gone } else { Direct::NotAsked })
        };
        tokio::time::timeout(limit, asked).await.unwrap_or_else(|_| {
            cannot("timeout");
            Err(())
        })
    }
}

/// Only the code goes to the log: a message of a module may name the account.
fn cannot(code: &str) {
    let line = format!("the rights of an account cannot be read ({code}). The work did not run.");
    v2_loader::write_log(v2_abi::level::ERROR, &line);
}

/// A LIST of permission names, or NULL when there is no such account.
fn read(answer: &Answer) -> Result<Option<Vec<String>>, ()> {
    if answer.shape() != shape::CELL {
        return Err(());
    }
    match answer.cell() {
        Value::Null => Ok(None),
        Value::List(items) => items
            .iter()
            .map(|item| match item.get() {
                Value::Text(name) if valid_permission(name) => Ok(name.to_owned()),
                _ => Err(()),
            })
            .collect::<Result<_, _>>()
            .map(Some),
        _ => Err(()),
    }
}

/// With roles only what today's roles still give counts, and never more than was
/// stored: the list is also the cap of the identity, so a later `engine.call/1`
/// cannot get more. That cap alone does not make the caller limited: `limited()`
/// is what was asked with the job, so login's checks for a full account still let a
/// full account through. Without roles a limited run is capped to the stored list,
/// and a run that is not limited has no cap.
///
/// When the account itself can be asked (`today`), a run has never more than a
/// request of the same user would have now: a direct permission and a role of the
/// code count only while the account still has them. So an account that is switched
/// off, which answers an empty list, has nothing.
///
/// # Errors
/// The roles of today cannot be read.
pub(super) fn identity_of(
    roles: Option<&AccessTable>,
    tenant: &str,
    user: &str,
    stored: Vec<String>,
    limited: bool,
    today: Direct,
) -> Result<Verified, ()> {
    let kept = match (roles, today) {
        (_, Direct::Gone) => Vec::new(),
        (None, Direct::NotAsked) => stored,
        (None, Direct::Today(list)) => {
            stored.into_iter().filter(|name| list.contains(name)).collect()
        }
        (Some(table), Direct::NotAsked) => table.still(tenant, user, &stored).map_err(drop)?,
        (Some(table), Direct::Today(list)) => {
            // What a request of this user could do at this moment, and nothing else:
            // a role that is stored with the job only by its name gives nothing.
            let access = table.of(tenant, user, &list).map_err(drop)?;
            stored.into_iter().filter(|name| access.permits(name)).collect()
        }
    };
    let cap = (limited || roles.is_some()).then(|| kept.clone());
    let mut identity = Identity::new(tenant.to_owned(), user.to_owned(), kept, cap);
    if !limited {
        identity = identity.of_full_account();
    }
    if roles.is_some() {
        identity = identity.of_work();
    }
    Ok(Verified::new(Arc::new(identity)))
}

#[cfg(test)]
mod tests;
