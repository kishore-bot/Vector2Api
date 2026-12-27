//! `roles.forget/1?`: an account that is deleted or switched off loses its stored
//! roles, so no tenant counts an admin that cannot act.

use std::future::Future;
use std::pin::Pin;

use v2_sdk::{Ask, Error, Val};

pub(crate) type Forgetting<'a> = Pin<Box<dyn Future<Output = Result<(), Error>> + 'a>>;

pub(crate) trait Memberships: Send + Sync {
    /// `transaction`: the one of the change of the account, which `roles` joins
    /// when it keeps its tables on the same database entry.
    fn forget<'a>(&'a self, tenant: &'a str, user: &'a str, transaction: Option<i64>) -> Forgetting<'a>;
}

/// The module `roles`, and the database entry of the accounts.
pub(crate) struct Roles {
    pub(crate) ask: Ask,
    pub(crate) entry: String,
}

impl Memberships for Roles {
    fn forget<'a>(&'a self, tenant: &'a str, user: &'a str, transaction: Option<i64>) -> Forgetting<'a> {
        Box::pin(async move {
            let args = Val::list([
                Val::from(tenant),
                Val::from(user),
                Val::from(self.entry.as_str()),
                transaction.map_or(Val::Null, Val::Int),
            ]);
            self.ask.ask(args).await.map(drop)
        })
    }
}
