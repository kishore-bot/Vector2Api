//! `Repo` over the database module and the module `jobs`.

use v2_db_use::{Param, Row, Time};
use v2_sdk::{Error, Reply, Val};

use crate::core::Core;
use crate::errors::odd;
use crate::repo::{Delivery, Endpoint, Failure, Repo, Sender};
use crate::sign;
use crate::store::tables::*;
use crate::store::{endpoints, inbox, outbox};

/// The name of the delivery job of this module.
pub(crate) const DELIVER: &str = "webhooks/deliver";
/// Tries of a job that a crash or a database fault cut short.
const JOB_RETRIES: i64 = 20;

pub(crate) fn endpoint_of(row: &Row) -> Result<Endpoint, Error> {
    Ok(Endpoint {
        id: row.get(ID)?,
        url: row.get(URL)?,
        events: row.get(TYPES)?,
        secret: row.get(SECRET)?,
        old_secret: row.get(OLD_SECRET)?,
        old_until: row.get(OLD_UNTIL)?,
        active: row.get(ACTIVE)?,
        failures: row.get(FAILURES)?,
        paused_until: row.get(PAUSED_UNTIL)?,
        last_error: row.get(LAST_ERROR)?,
    })
}

pub(crate) fn delivery_of(row: &Row) -> Result<Delivery, Error> {
    Ok(Delivery {
        id: row.get(ID)?,
        endpoint: row.get(ENDPOINT)?,
        event: row.get(EVENT)?,
        tries: row.get(TRIES)?,
        waiting: row.get::<String>(STATE)? == WAITING,
        made: row.get(MADE)?,
    })
}

pub(crate) fn sender_of(row: &Row) -> Result<Sender, Error> {
    Ok(Sender {
        id: row.get(ID)?,
        tenant: row.get(TENANT)?,
        name: row.get(NAME)?,
        job: row.get(JOB)?,
        secret: row.get(SECRET)?,
        old_secret: row.get(OLD_SECRET)?,
        old_until: row.get(OLD_UNTIL)?,
    })
}

impl Core {
    /// One delivery job, in the transaction when there is one.
    pub(crate) async fn put_job(
        &self,
        tenant: &str,
        delivery: &str,
        tries: i64,
        after: i64,
        transaction: Option<i64>,
    ) -> Result<(), Error> {
        // [name, input, after, key, tenant, user, permissions, retries, priority, transaction]
        let job = Val::list([
            Val::from(DELIVER),
            Val::Bytes(format!("{delivery} {tries}").into_bytes()),
            if after > 0 { Val::Int(after) } else { Val::Null },
            Val::Null,
            Val::from(tenant),
            Val::Null,
            Val::list([]),
            Val::Int(JOB_RETRIES),
            Val::Int(0),
            transaction.map_or(Val::Null, Val::Int),
        ]);
        match self.jobs.put.ask(job).await? {
            Reply::Value(Val::Text(_)) => Ok(()),
            _ => Err(odd("jobs.put/1")),
        }
    }

    pub(crate) async fn endpoint_in(
        &self,
        tenant: &str,
        id: &str,
        transaction: Option<i64>,
    ) -> Result<Option<Endpoint>, Error> {
        let found = self.store.run(endpoints::ONE, transaction, Some(tenant), &[id.into()]).await?;
        found.rows()?.first().map(endpoint_of).transpose()
    }
}

impl Repo for Core {
    async fn delivery(&self, tenant: &str, id: &str) -> Result<Option<Delivery>, Error> {
        let found = self.run(outbox::ONE, None, &[tenant.into(), id.into()]).await?;
        found.rows()?.first().map(delivery_of).transpose()
    }

    async fn endpoint(&self, tenant: &str, id: &str) -> Result<Option<Endpoint>, Error> {
        self.endpoint_in(tenant, id, None).await
    }

    async fn body(&self, tenant: &str, event: &str) -> Result<Option<String>, Error> {
        let found = self.run(outbox::EVENT_BODY, None, &[tenant.into(), event.into()]).await?;
        found.rows()?.first().map(|row| row.get(BODY)).transpose()
    }

    async fn later(&self, tenant: &str, delivery: &Delivery, after: i64) -> Result<(), Error> {
        self.put_job(tenant, &delivery.id, delivery.tries, after, None).await
    }

    async fn delivered(&self, tenant: &str, delivery: &Delivery, status: i64) -> Result<(), Error> {
        let args: [Param; 4] = [tenant.into(), delivery.id.as_str().into(), delivery.tries.into(), status.into()];
        self.run(outbox::DELIVERED, None, &args).await?;
        let id = [delivery.endpoint.as_str().into()];
        self.store.run(endpoints::GOOD, None, Some(tenant), &id).await.map(drop)
    }

    async fn failed(&self, tenant: &str, delivery: &Delivery, failure: Failure) -> Result<(), Error> {
        let next = delivery.tries + 1;
        let state = if failure.next.is_some() { WAITING } else { DEAD };
        let args: [Param; 7] = [
            tenant.into(),
            delivery.id.as_str().into(),
            delivery.tries.into(),
            next.into(),
            state.into(),
            failure.status.into(),
            failure.why.as_str().into(),
        ];
        self.store
            .transaction(async |transaction| {
                let id = Some(transaction.id());
                if self.run(outbox::FAILED, id, &args).await?.count()? == 0 {
                    return Ok(());
                }
                if let Some(after) = failure.next {
                    self.put_job(tenant, &delivery.id, next, after, id).await?;
                }
                let endpoint = delivery.endpoint.as_str();
                if failure.off {
                    let off = [endpoint.into(), "the endpoint answered 410 Gone".into()];
                    transaction.run(endpoints::OFF, Some(tenant), &off).await?;
                } else {
                    let bad: [Param; 4] = [
                        endpoint.into(),
                        failure.why.as_str().into(),
                        self.settings.pause_after.into(),
                        self.settings.pause.into(),
                    ];
                    transaction.run(endpoints::BAD, Some(tenant), &bad).await?;
                }
                Ok(())
            })
            .await
    }

    async fn dropped(&self, tenant: &str, delivery: &Delivery, why: &str) -> Result<(), Error> {
        let args: [Param; 7] = [
            tenant.into(),
            delivery.id.as_str().into(),
            delivery.tries.into(),
            delivery.tries.into(),
            DEAD.into(),
            0_i64.into(),
            why.into(),
        ];
        self.run(outbox::FAILED, None, &args).await.map(drop)
    }

    async fn sender(&self, id: &str) -> Result<Option<Sender>, Error> {
        let found = self.run(inbox::SENDER_BY_ID, None, &[id.into()]).await?;
        found.rows()?.first().map(sender_of).transpose()
    }

    async fn take_once(&self, sender: &Sender, message: &str, body: &str) -> Result<bool, Error> {
        self.same_database().await?;
        let id = sign::new_id()?;
        let args: [Param; 5] = [
            sender.tenant.as_str().into(),
            id.as_str().into(),
            sender.id.as_str().into(),
            message.into(),
            body.into(),
        ];
        self.store
            .transaction(async |transaction| {
                let (_, new) = transaction.run(inbox::TAKE, None, &args).await?.put()?;
                if !new {
                    return Ok(false);
                }
                let input = serde_json::json!({"sender": sender.name, "message_id": id}).to_string();
                // [name, input, after, key, asker, transaction, [retries, priority, allow]]
                let asker = Val::list([
                    Val::Int(0),
                    Val::from(sender.tenant.as_str()),
                    Val::from("webhooks"),
                    Val::list([]),
                    Val::Bool(true),
                ]);
                let job = Val::list([
                    Val::from(sender.job.as_str()),
                    Val::Bytes(input.into_bytes()),
                    Val::Null,
                    Val::Null,
                    asker,
                    Val::Int(transaction.id()),
                    Val::list([Val::Int(5), Val::Int(0), Val::Null]),
                ]);
                match self.jobs.add.ask(job).await? {
                    Reply::Value(Val::Text(_)) => Ok(true),
                    _ => Err(odd("jobs.add/1")),
                }
            })
            .await
    }
}

/// Ends deliveries that waited too long and removes what is old.
pub(crate) async fn clean(core: &Core, now: Time) -> Result<(), Error> {
    let ago = |days: i64| Param::from(Time(now.0.saturating_sub(days * 86_400_000_000)));
    core.run(outbox::EXPIRE, None, &[ago(8)]).await?;
    let keep = ago(core.settings.keep_days);
    core.run(outbox::CLEAN, None, std::slice::from_ref(&keep)).await?;
    core.run(outbox::CLEAN_EVENTS, None, std::slice::from_ref(&keep)).await?;
    core.run(inbox::CLEAN, None, std::slice::from_ref(&keep)).await.map(drop)
}
