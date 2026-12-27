//! The port of the runner over the tables and the engine.

use std::sync::Arc;

use v2_db_use::Row;
use v2_sdk::{Error, Reply, Val};

use crate::core::Core;
use crate::follow;
use crate::run::port::{Claim, Claimed, End, Port, WorkCall};
use crate::state::{DEAD, DONE};
use crate::store::claim::{AGAIN, CLAIM, CLAIM_FREE, END, FULL, GONE, LOOK, RENEW};
use crate::store::tables::{ATTEMPT, BINARY, ID, INPUT, LEFT, LIMITED, NAME, PERMS, TENANT, TRIES, USER};

fn input(row: &Row) -> Result<Vec<u8>, Error> {
    let text: String = row.get(INPUT)?;
    if !row.get::<bool>(BINARY)? {
        return Ok(text.into_bytes());
    }
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD.decode(text);
    decoded.map_err(|_| Error::failed("bad_row", "the stored input of a job is not base64"))
}

fn claimed(row: &Row) -> Result<Claimed, Error> {
    let permissions: String = row.get(PERMS)?;
    Ok(Claimed {
        id: row.get(ID)?,
        name: row.get(NAME)?,
        tenant: row.get(TENANT)?,
        user: row.get(USER)?,
        permissions: permissions.split_whitespace().map(str::to_owned).collect(),
        limited: row.get(LIMITED)?,
        input: input(row)?,
        attempt: row.get(ATTEMPT)?,
        tries: row.get(TRIES)?,
        left: row.get(LEFT)?,
    })
}

impl Core {
    /// Claims a job. `slot` names the places it must take one of; None for the
    /// jobs of other modules.
    pub(crate) async fn take_one(
        &self,
        id: &str,
        slot: Option<(&str, i64)>,
        token: &str,
        lease: i64,
    ) -> Result<Claim, Error> {
        let result = match slot {
            Some((name, most)) => {
                let args = [id.into(), name.into(), most.into(), token.into(), lease.into(), id.into()];
                self.run(CLAIM, &args).await
            }
            None => self.run(CLAIM_FREE, &[id.into(), token.into(), lease.into(), id.into()]).await,
        };
        match result {
            Ok(answer) => Ok(Claim::Job(Box::new(claimed(&answer.row()?)?))),
            Err(error) if error.code() == FULL => Ok(Claim::Full),
            Err(error) if error.code() == GONE => Ok(Claim::Gone),
            Err(error) => Err(error),
        }
    }

    pub(crate) async fn renew_lease(&self, id: &str, token: &str, lease: i64) -> Result<bool, Error> {
        match self.run(RENEW, &[id.into(), token.into(), lease.into()]).await {
            Ok(_) => Ok(true),
            Err(error) if error.code() == GONE => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Writes the end of a try in a transaction of the caller, or on its own.
    pub(crate) async fn write_end(
        &self,
        transaction: Option<i64>,
        id: &str,
        token: &str,
        end: &End,
    ) -> Result<bool, Error> {
        let answer = match end {
            End::Done => {
                let args = [id.into(), token.into(), i64::from(DONE).into(), None::<&str>.into(), None::<&str>.into()];
                self.run_in(transaction, END, &args).await?
            }
            End::Dead { class, text } => {
                let state = i64::from(DEAD).into();
                let args = [id.into(), token.into(), state, class.as_str().into(), text.as_str().into()];
                self.run_in(transaction, END, &args).await?
            }
            End::Again { after, back, unran, error } => {
                let args = [
                    id.into(),
                    token.into(),
                    (*after).into(),
                    i64::from(*back).into(),
                    i64::from(*unran).into(),
                    error.as_ref().map(|(class, _)| class.as_str()).into(),
                    error.as_ref().map(|(_, text)| text.as_str()).into(),
                ];
                self.run_in(transaction, AGAIN, &args).await?
            }
        };
        Ok(answer.count()? == 1)
    }
}

impl Port for Arc<Core> {
    async fn look(&self, names: Vec<String>, many: i64) -> Result<Vec<(String, String)>, Error> {
        let rows = self.run(LOOK, &[names.into(), many.into()]).await?.rows()?;
        rows.iter().map(|row| Ok((row.get(ID)?, row.get(NAME)?))).collect()
    }

    async fn claim(&self, id: &str, slot: &str, most: i64, token: &str, lease: i64) -> Result<Claim, Error> {
        self.take_one(id, Some((slot, most)), token, lease).await
    }

    async fn renew(&self, id: &str, token: &str, lease: i64) -> Result<bool, Error> {
        self.renew_lease(id, token, lease).await
    }

    async fn end(&self, id: &str, token: &str, end: &End, answer: Option<&[u8]>) -> Result<bool, Error> {
        self.end_try(id, token, end, answer).await
    }

    async fn gate(&self, job: &Claimed) -> Result<Option<End>, Error> {
        follow::gate(self, job).await
    }

    async fn work(&self, call: WorkCall) -> Result<(i64, Vec<u8>), Error> {
        let text = |value: Option<String>| value.map_or(Val::Null, Val::Text);
        let args = Val::list([
            Val::Int(call.number),
            text(call.tenant),
            text(call.user),
            Val::list(call.permissions.into_iter().map(Val::Text)),
            Val::Bytes(call.input),
            Val::Int(call.seconds),
            // For `job_id()`: the engine puts it in `vector2._loop.work_id`.
            Val::Text(call.id),
            Val::Bool(call.limited),
        ]);
        let odd = || Error::failed("bad_answer", "engine.work/1 gave no [status, body]");
        let Reply::Value(Val::List(items)) = self.engine_work()?.ask(args).await? else {
            return Err(odd());
        };
        match <[Val; 2]>::try_from(items) {
            Ok([Val::Int(status), Val::Bytes(body)]) => Ok((status, body)),
            _ => Err(odd()),
        }
    }

    fn warn(&self, message: &str) {
        Core::warn(self, message);
    }

    fn warn_rarely(&self, kind: &'static str, message: &str) {
        Core::warn_rarely(self, kind, message);
    }
}
