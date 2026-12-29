//! What the module stores, and the words that the rules ask a database with.

pub(crate) mod db;
mod functions;
pub(crate) mod person;

use std::future::Future;
use std::pin::Pin;

use crate::fault::Fault;

pub(crate) type Step<'a, T> = Pin<Box<dyn Future<Output = Result<T, Fault>> + 'a>>;

/// A stored role of one tenant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Role {
    pub id: String,
    pub tenant: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Grant {
    pub role: String,
    pub tenant: String,
    pub permission: String,
}

/// A user has a role. `fixed`: a role of the code, else a stored one. So a role
/// that a later release adds with the name of a stored one gets no members from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Member {
    pub tenant: String,
    pub user: String,
    pub role: String,
    pub fixed: bool,
    /// When it ends, in microseconds since 1970. It counts before that moment only.
    pub ends: Option<i64>,
}

impl Member {
    /// Whether it still counts at that moment.
    pub fn counts(&self, at: i64) -> bool {
        self.ends.is_none_or(|ends| at < ends)
    }

    /// Whether it counts for at least as long as something that ends then
    /// (None: never).
    pub fn outlasts(&self, until: Option<i64>) -> bool {
        match (self.ends, until) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(ends), Some(until)) => until <= ends,
        }
    }
}

/// This moment, in microseconds since 1970.
pub(crate) fn now() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    i64::try_from(since.as_micros()).unwrap_or(i64::MAX)
}

/// One change of the roles: who did what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub tenant: String,
    pub actor: String,
    pub action: &'static str,
    pub role: String,
    pub detail: String,
}

#[derive(Default)]
pub(crate) struct Everything {
    pub roles: Vec<Role>,
    pub grants: Vec<Grant>,
    pub members: Vec<Member>,
}

/// How a session holds the lock that puts the changes one after the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Counts the number of changes up first, so every worker reads again.
    Change,
    /// The same lock, and nothing changes while it reads.
    Look,
    /// No lock and no transaction: for one permission of one request.
    Loose,
}

pub(crate) trait Store {
    /// Makes the tables and functions known to the database.
    fn load(&self) -> Step<'_, ()>;
    /// Makes the row of the number, if it is not there.
    fn mark(&self) -> Step<'_, ()>;
    /// The number that counts the changes. A missing one is a failed read.
    fn number(&self) -> Step<'_, i64>;
    fn session(&self, mode: Mode) -> Step<'_, Box<dyn Session + '_>>;
    /// A [`Mode::Change`] session in a transaction that another module holds on
    /// this database entry. Its `commit` does nothing: the holder commits.
    fn join(&self, transaction: i64) -> Step<'_, Box<dyn Session + '_>>;
}

/// Members are given with those whose time is over: whoever reads them asks
/// [`Member::counts`]. Every list is exact: a database that compares without case must not give the
/// rows of another tenant or user.
pub(crate) trait Session {
    fn number(&self) -> Step<'_, i64>;
    fn everything(&self) -> Step<'_, Everything>;
    fn members_of<'a>(&'a self, tenant: &'a str, user: &'a str) -> Step<'a, Vec<Member>>;
    fn members_with<'a>(&'a self, tenant: &'a str, role: &'a str, fixed: bool) -> Step<'a, Vec<Member>>;
    fn roles<'a>(&'a self, tenant: &'a str) -> Step<'a, Vec<Role>>;
    fn role<'a>(&'a self, tenant: &'a str, name: &'a str) -> Step<'a, Option<Role>>;
    fn grants<'a>(&'a self, tenant: &'a str) -> Step<'a, Vec<Grant>>;
    fn grants_of<'a>(&'a self, role: &'a Role) -> Step<'a, Vec<String>>;
    fn add_role<'a>(&'a self, tenant: &'a str, name: &'a str) -> Step<'a, Role>;
    fn add_grant<'a>(&'a self, role: &'a Role, permission: &'a str) -> Step<'a, ()>;
    fn remove_grant<'a>(&'a self, role: &'a Role, permission: &'a str) -> Step<'a, ()>;
    /// The role and its grants. Its members are removed one by one.
    fn remove_role<'a>(&'a self, role: &'a Role) -> Step<'a, ()>;
    fn add_member<'a>(&'a self, member: &'a Member) -> Step<'a, ()>;
    fn remove_member<'a>(&'a self, member: &'a Member) -> Step<'a, ()>;
    fn log(&self, entry: Entry) -> Step<'_, ()>;
    /// Commits. A session that is dropped without it changes nothing.
    fn commit<'a>(self: Box<Self>) -> Step<'a, ()>
    where
        Self: 'a;
}
