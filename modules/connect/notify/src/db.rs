//! `Ledger` over the database module, `jobs` and `webhooks`, in one transaction.

use v2_db_use::{Param, Time};
use v2_sdk::{Error, Reply, Val};

use crate::core::Core;
use crate::errors::{invalid, odd};
use crate::mail;
use crate::outbox::{Book, Delivery, WAITING};
use crate::provider::Way;
use crate::queue::{self, Kind};
use crate::send::{Ledger, Notice};
use crate::service::new_id;
use crate::ways::Ways;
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

impl Txn<'_> {
    /// Stores one message to one receiver and gives its id. Its job holds only the
    /// id: no address, number, token or text stands in the queue.
    async fn delivery(&self, notice: &Notice<'_>, way: &str, receiver: &str, title: &str) -> Result<String, Error> {
        let id = new_id()?;
        let args: [Param; 9] = [
            id.as_str().into(),
            notice.user.into(),
            notice.id.into(),
            way.into(),
            receiver.into(),
            title.into(),
            notice.text.into(),
            WAITING.into(),
            "".into(),
        ];
        self.run(QUEUE, &args).await?;
        Ok(id)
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
        let jobs = self.core.jobs.filter(|_| self.core.mail.is_some());
        let jobs = jobs.ok_or_else(|| invalid("add the modules mail and jobs to use the way mail"))?;
        self.core.same_database(jobs.open, "jobs").await?;
        let id = self.delivery(notice, mail::WAY, address, notice.title).await?;
        queue::put(jobs, self.transaction, self.tenant, Kind::Mail, id.into_bytes()).await
    }

    async fn queued_in_last_hour(&self, way: Way) -> Result<i64, Error> {
        let since = Time(Time::now().0 - 3_600_000_000);
        self.run(QUEUED, &[way.name().into(), since.into()]).await?.count()
    }

    async fn queue(&self, notice: &Notice<'_>, way: Way, receiver: &str) -> Result<(), Error> {
        let jobs = self.core.jobs.filter(|_| self.core.phones.of(way).is_some());
        let jobs = jobs.ok_or_else(|| invalid(format!("the way {} is not set up", way.name())))?;
        self.core.same_database(jobs.open, "jobs").await?;
        let title = match way {
            Way::Sms => "",
            Way::Push => notice.title,
        };
        let id = self.delivery(notice, way.name(), receiver, title).await?;
        queue::put(jobs, self.transaction, self.tenant, Kind::Phone(way), id.into_bytes()).await
    }

    async fn webhook(&self, notice: &Notice<'_>) -> Result<(), Error> {
        let hooks = self.core.hooks.ok_or_else(|| invalid("add the module webhooks to use the way webhook"))?;
        self.core.same_database(hooks.open, "webhooks").await?;
        let data = serde_json::json!({
            "id": notice.id, "user": notice.user, "title": notice.title, "text": notice.text,
        });
        // [asker, tenant, transaction, type, data, user]
        let call = Val::list([
            Val::Null,
            Val::from(self.tenant),
            Val::Int(self.transaction),
            Val::Text(format!("notify.{}", notice.kind)),
            Val::Bytes(data.to_string().into_bytes()),
            Val::from(notice.user),
        ]);
        match hooks.send.ask(call).await? {
            Reply::Value(Val::Text(_)) => Ok(()),
            _ => Err(odd("webhooks.send/1")),
        }
    }
}

/// The deliveries of one tenant, outside any transaction of the app.
pub(crate) struct Rows<'a> {
    pub(crate) core: &'a Core,
    pub(crate) tenant: &'a str,
}

impl Rows<'_> {
    pub(crate) async fn run(&self, fun: v2_db_use::Fun, args: &[Param]) -> Result<v2_db_use::Answer, Error> {
        self.core.store.run(fun, None, Some(self.tenant), args).await
    }
}

impl Book for Rows<'_> {
    async fn read(&self, id: &str) -> Result<Option<Delivery>, Error> {
        let rows = self.run(DELIVERY, &[id.into()]).await?.rows()?;
        rows.first()
            .map(|row| Ok(Delivery { receiver: row.get(RECEIVER)?, title: row.get(TITLE)?, body: row.get(BODY)? }))
            .transpose()
    }

    async fn step(&self, id: &str, from: &str, to: &str) -> Result<bool, Error> {
        Ok(self.run(STEP, &[id.into(), from.into(), to.into()]).await?.count()? > 0)
    }

    async fn close(&self, id: &str, state: &str, reason: &str, receiver: &str) -> Result<(), Error> {
        let args: [Param; 6] = [id.into(), state.into(), reason.into(), receiver.into(), "".into(), "".into()];
        self.run(CLOSE, &args).await.map(drop)
    }
}
