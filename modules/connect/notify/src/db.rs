//! `Ledger` over the database module, `jobs` and `webhooks`, in one transaction.

use v2_db_use::{Param, Time};
use v2_sdk::{Error, Reply, Val};

use crate::core::Core;
use crate::errors::{invalid, odd};
use crate::mail;
use crate::send::{Ledger, Notice, Ways};
use crate::store::*;

pub(crate) struct Txn<'a> {
    pub(crate) core: &'a Core,
    pub(crate) tenant: &'a str,
    pub(crate) transaction: i64,
}

impl Txn<'_> {
    async fn run(&self, fun: v2_db_use::Fun, args: &[Param]) -> Result<v2_db_use::Answer, Error> {
        self.core.store.run(fun, Some(self.transaction), Some(self.tenant), args).await
    }
}

impl Ledger for Txn<'_> {
    async fn found(&self, user: &str, key: &str) -> Result<Option<String>, Error> {
        let rows = self.run(FOUND, &[user.into(), key.into()]).await?.rows()?;
        rows.first().map(|row| row.get(ID)).transpose()
    }

    async fn in_last_hour(&self, user: &str) -> Result<i64, Error> {
        let since = Time(Time::now().0 - 3_600_000_000);
        self.run(RECENT, &[user.into(), since.into()]).await?.count()
    }

    async fn choice(&self, user: &str, kind: &str) -> Result<Option<Ways>, Error> {
        let rows = self.run(CHOICE, &[user.into(), kind.into()]).await?.rows()?;
        let Some(row) = rows.first() else { return Ok(None) };
        let names: String = row.get(WAYS)?;
        Ways::read(&names.split_whitespace().collect::<Vec<_>>()).map(Some)
    }

    async fn keep(&self, notice: &Notice<'_>, shown: bool) -> Result<bool, Error> {
        let args: [Param; 7] = [
            notice.id.into(),
            notice.user.into(),
            notice.kind.into(),
            notice.key.into(),
            notice.title.into(),
            notice.text.into(),
            shown.into(),
        ];
        Ok(self.run(KEEP, &args).await?.put()?.1)
    }

    async fn mail(&self, notice: &Notice<'_>, address: &str) -> Result<(), Error> {
        let mail = self.core.mail.ok_or_else(|| invalid("add the modules mail and jobs to use the way mail"))?;
        self.core.same_database(mail.open, "jobs").await?;
        mail::put(mail, self.transaction, self.tenant, notice, address).await
    }

    async fn webhook(&self, notice: &Notice<'_>) -> Result<(), Error> {
        let hooks = self.core.hooks.ok_or_else(|| invalid("add the module webhooks to use the way webhook"))?;
        self.core.same_database(hooks.open, "webhooks").await?;
        let data = serde_json::json!({
            "id": notice.id, "user": notice.user, "title": notice.title, "text": notice.text,
        });
        // [asker, tenant, transaction, type, data]
        let call = Val::list([
            Val::Null,
            Val::from(self.tenant),
            Val::Int(self.transaction),
            Val::Text(format!("notify.{}", notice.kind)),
            Val::Bytes(data.to_string().into_bytes()),
        ]);
        match hooks.send.ask(call).await? {
            Reply::Value(Val::Text(_)) => Ok(()),
            _ => Err(odd("webhooks.send/1")),
        }
    }
}
