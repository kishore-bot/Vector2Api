//! `Ledger` over the database module. Each call stands alone, so each is stored
//! for good when it returns.

use v2_db_use::{Param, Reason, Row, Store, reason};
use v2_sdk::Error;

use crate::errors::internal;
use crate::repo::{Claim, Claimed, Ledger, State, Stored};
use crate::store::*;

fn stored(row: &Row) -> Result<Stored, Error> {
    Ok(Stored {
        binding: row.get(BINDING)?,
        state: State::of(&row.get::<String>(STATE)?),
        status: row.get(STATUS)?,
        answer: row.get(ANSWER)?,
        receipt: row.get(RECEIPT)?,
    })
}

impl Ledger for Store {
    async fn claim(&self, claim: &Claim) -> Result<Claimed, Error> {
        let args: [Param; 11] = [
            claim.id.as_str().into(),
            claim.tenant.as_str().into(),
            claim.user.as_str().into(),
            claim.binding.as_str().into(),
            claim.operation.as_str().into(),
            claim.payer.as_str().into(),
            claim.amount.as_str().into(),
            claim.network.as_str().into(),
            claim.asset.as_str().into(),
            claim.mandate.as_deref().unwrap_or(&claim.id).into(),
            State::Claimed.word().into(),
        ];
        match self.run(CLAIM, None, None, &args).await {
            Ok(answer) => {
                let (row, new) = answer.put()?;
                Ok(if new { Claimed::New } else { Claimed::Seen(stored(&row)?) })
            }
            // The only other unique rule of the table.
            Err(error) if claim.mandate.is_some() && reason(&error) == Reason::Conflict => Ok(Claimed::MandateUsed),
            Err(error) => Err(error),
        }
    }

    async fn find(&self, id: &str) -> Result<Option<Stored>, Error> {
        let found = self.run(ONE, None, None, &[id.into()]).await?;
        found.rows()?.first().map(stored).transpose()
    }

    async fn release(&self, id: &str) -> Result<(), Error> {
        self.run(RELEASE, None, None, &[id.into()]).await.map(drop)
    }

    async fn answered(&self, id: &str, status: i64, answer: Option<&str>) -> Result<(), Error> {
        let args: [Param; 4] = [id.into(), State::Ran.word().into(), status.into(), answer.into()];
        let changed = self.run(ANSWERED, None, None, &args).await?.count()?;
        if changed == 1 { Ok(()) } else { Err(internal("the claim is gone")) }
    }

    async fn state(&self, id: &str, state: State, receipt: Option<&str>) -> Result<(), Error> {
        let args: [Param; 3] = [id.into(), state.word().into(), receipt.into()];
        let changed = self.run(MARK, None, None, &args).await?.count()?;
        if changed == 1 { Ok(()) } else { Err(internal("the claim is gone")) }
    }
}
