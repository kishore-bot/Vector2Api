//! A store in memory, with the lock of the number, and what the rule tests share.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::code::{Code, MANAGE};
use crate::fault::Fault;
use crate::rights::Actor;
use crate::store::{Entry, Everything, Grant, Member, Mode, Role, Session, Step, Store};

#[derive(Clone, Default)]
pub(super) struct Data {
    pub number: i64,
    pub roles: Vec<Role>,
    pub grants: Vec<Grant>,
    pub members: Vec<Member>,
    pub log: Vec<Entry>,
    next: u32,
}

#[derive(Clone, Default)]
pub(super) struct Memory {
    pub data: Arc<Mutex<Data>>,
    lock: Arc<Mutex<()>>,
    /// The database is down.
    pub down: Arc<Cell<bool>>,
}

impl Memory {
    pub(super) async fn read(&self) -> Data {
        self.data.lock().await.clone()
    }

    pub(super) async fn member(&self, tenant: &str, user: &str, role: &str, fixed: bool) {
        self.member_until(tenant, user, role, fixed, None).await;
    }

    pub(super) async fn member_until(&self, tenant: &str, user: &str, role: &str, fixed: bool, ends: Option<i64>) {
        let member = Member { tenant: tenant.into(), user: user.into(), role: role.into(), fixed, ends };
        self.data.lock().await.members.push(member);
    }

    /// A stored role, as if an earlier release of the app had made it.
    pub(super) async fn role(&self, tenant: &str, name: &str, permissions: &[&str]) {
        let mut data = self.data.lock().await;
        data.next += 1;
        let id = format!("r{}", data.next);
        data.roles.push(Role { id: id.clone(), tenant: tenant.into(), name: name.into() });
        for permission in permissions {
            data.grants.push(Grant { role: id.clone(), tenant: tenant.into(), permission: (*permission).into() });
        }
    }

    fn up(&self) -> Result<(), Fault> {
        match self.down.get() {
            true => Err(Fault::Unavailable("down".into())),
            false => Ok(()),
        }
    }
}

impl Store for Memory {
    fn load(&self) -> Step<'_, ()> {
        Box::pin(async { self.up() })
    }

    fn mark(&self) -> Step<'_, ()> {
        Box::pin(async { self.up() })
    }

    fn number(&self) -> Step<'_, i64> {
        Box::pin(async {
            self.up()?;
            Ok(self.data.lock().await.number)
        })
    }

    fn session(&self, mode: Mode) -> Step<'_, Box<dyn Session + '_>> {
        Box::pin(async move {
            self.up()?;
            let held = match mode {
                Mode::Loose => None,
                Mode::Change | Mode::Look => Some(self.lock.clone().lock_owned().await),
            };
            let mut data = self.read().await;
            if mode == Mode::Change {
                data.number += 1;
            }
            let session = Open { store: self, data: RefCell::new(data), _held: held };
            Ok(Box::new(session) as Box<dyn Session>)
        })
    }

    /// The outer transaction is not modelled: the changes count at `commit`.
    fn join(&self, _transaction: i64) -> Step<'_, Box<dyn Session + '_>> {
        self.session(Mode::Change)
    }
}

struct Open<'a> {
    store: &'a Memory,
    data: RefCell<Data>,
    _held: Option<OwnedMutexGuard<()>>,
}

/// Gives way, so sessions of two tasks really run at the same time.
async fn later<T>(value: T) -> Result<T, Fault> {
    tokio::task::yield_now().await;
    Ok(value)
}

impl Session for Open<'_> {
    fn number(&self) -> Step<'_, i64> {
        Box::pin(later(self.data.borrow().number))
    }

    fn everything(&self) -> Step<'_, Everything> {
        let data = self.data.borrow();
        let all = Everything { roles: data.roles.clone(), grants: data.grants.clone(), members: data.members.clone() };
        Box::pin(later(all))
    }

    fn members_of<'a>(&'a self, tenant: &'a str, user: &'a str) -> Step<'a, Vec<Member>> {
        let data = self.data.borrow();
        let found = data.members.iter().filter(|one| one.tenant == tenant && one.user == user);
        Box::pin(later(found.cloned().collect()))
    }

    fn members_with<'a>(&'a self, tenant: &'a str, role: &'a str, fixed: bool) -> Step<'a, Vec<Member>> {
        let data = self.data.borrow();
        let found = data.members.iter().filter(|one| one.tenant == tenant && one.role == role && one.fixed == fixed);
        Box::pin(later(found.cloned().collect()))
    }

    fn roles<'a>(&'a self, tenant: &'a str) -> Step<'a, Vec<Role>> {
        let data = self.data.borrow();
        Box::pin(later(data.roles.iter().filter(|one| one.tenant == tenant).cloned().collect()))
    }

    fn role<'a>(&'a self, tenant: &'a str, name: &'a str) -> Step<'a, Option<Role>> {
        let data = self.data.borrow();
        Box::pin(later(data.roles.iter().find(|one| one.tenant == tenant && one.name == name).cloned()))
    }

    fn grants<'a>(&'a self, tenant: &'a str) -> Step<'a, Vec<Grant>> {
        let data = self.data.borrow();
        Box::pin(later(data.grants.iter().filter(|one| one.tenant == tenant).cloned().collect()))
    }

    fn grants_of<'a>(&'a self, role: &'a Role) -> Step<'a, Vec<String>> {
        let data = self.data.borrow();
        let found = data.grants.iter().filter(|one| one.role == role.id);
        Box::pin(later(found.map(|one| one.permission.clone()).collect()))
    }

    fn add_role<'a>(&'a self, tenant: &'a str, name: &'a str) -> Step<'a, Role> {
        let mut data = self.data.borrow_mut();
        data.next += 1;
        let role = Role { id: format!("r{}", data.next), tenant: tenant.into(), name: name.into() };
        data.roles.push(role.clone());
        Box::pin(later(role))
    }

    fn add_grant<'a>(&'a self, role: &'a Role, permission: &'a str) -> Step<'a, ()> {
        let grant = Grant { role: role.id.clone(), tenant: role.tenant.clone(), permission: permission.into() };
        self.data.borrow_mut().grants.push(grant);
        Box::pin(later(()))
    }

    fn remove_grant<'a>(&'a self, role: &'a Role, permission: &'a str) -> Step<'a, ()> {
        self.data.borrow_mut().grants.retain(|one| one.role != role.id || one.permission != permission);
        Box::pin(later(()))
    }

    fn remove_role<'a>(&'a self, role: &'a Role) -> Step<'a, ()> {
        let mut data = self.data.borrow_mut();
        data.grants.retain(|one| one.role != role.id);
        data.roles.retain(|one| one.id != role.id);
        Box::pin(later(()))
    }

    fn add_member<'a>(&'a self, member: &'a Member) -> Step<'a, ()> {
        self.data.borrow_mut().members.push(member.clone());
        Box::pin(later(()))
    }

    fn remove_member<'a>(&'a self, member: &'a Member) -> Step<'a, ()> {
        self.data.borrow_mut().members.retain(|one| one != member);
        Box::pin(later(()))
    }

    fn log(&self, entry: Entry) -> Step<'_, ()> {
        self.data.borrow_mut().log.push(entry);
        Box::pin(later(()))
    }

    fn commit<'a>(self: Box<Self>) -> Step<'a, ()>
    where
        Self: 'a,
    {
        Box::pin(async move {
            *self.store.data.lock().await = self.data.into_inner();
            Ok(())
        })
    }
}

pub(super) const READ: &str = "orders:read";
pub(super) const WRITE: &str = "orders:write";

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|&name| name.into()).collect()
}

pub(super) fn text(names: &[&str]) -> Vec<String> {
    names.iter().map(|&name| name.into()).collect()
}

/// `admin` manages and reads; `writer` writes.
pub(super) fn code() -> Code {
    let roles = BTreeMap::from([("admin".into(), set(&[MANAGE, READ])), ("writer".into(), set(&[WRITE]))]);
    Code { refresh: Duration::from_secs(5), roles, known: set(&[MANAGE, READ, WRITE]) }
}

pub(super) fn actor(tenant: &str, user: &str) -> Actor {
    Actor { tenant: tenant.into(), user: user.into(), ..Actor::default() }
}

/// Ann and Bob are the admins of `acme`.
pub(super) async fn two_admins() -> Memory {
    let store = Memory::default();
    store.member("acme", "ann", "admin", true).await;
    store.member("acme", "bob", "admin", true).await;
    store
}
