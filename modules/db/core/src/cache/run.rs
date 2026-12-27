//! A call of a `@cached` plan without an open transaction: the kept answer, or
//! the run of an equal call, or a run of its own.

use std::sync::Arc;
use std::time::Duration;

use crate::cache::store::{Found, Lead};
use crate::cache::{key, Keep, MOST_ONE};
use crate::db::Db;
use crate::driver::Driver;
use crate::failure::Failure;
use crate::fill::Ctx;
use crate::ready::{Ready, Variant};
use crate::reply::Out;
use crate::retry::Pause;

impl<D: Driver, P: Pause> Db<D, P> {
    /// `asked` are the arguments as they came, before a cursor was read.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn kept(
        &self,
        ready: &Ready<D>,
        keep: Keep,
        number: usize,
        variant: &Variant<D>,
        asked: &[crate::datum::Datum],
        ctx: &Ctx<'_>,
        json: bool,
    ) -> Result<Out, Failure> {
        let cache = &self.cache;
        let reads = &ready.tables.reads;
        let mut began = v2_sdk::test::instant();
        let stamp = cache.stamp(reads, began);
        let Some(mut stamp) = stamp.filter(|_| cache.budget > 0) else {
            return self.alone(ready, variant, ctx, json).await;
        };
        let call = key::Call {
            plan: keep.id,
            variant: number,
            json,
            tenant: ctx.tenant,
            args: asked,
            // The blocks after the first one carry the rules of `only`.
            caller: ctx.caller.filter(|_| number >= 1 << ready.givens.len()),
        };
        let key = key::of(&call);
        if key.len() > MOST_ONE {
            return self.alone(ready, variant, ctx, json).await;
        }
        let key: Arc<[u8]> = key.into();
        let lead = match cache.find(&key, stamp, began) {
            Found::Kept(out) => return Ok(Out::clone(&out)),
            Found::Run(lead) => lead,
            Found::Wait(mut seen) => {
                let shared = seen.wait_for(Option::is_some).await.ok().and_then(|found| found.clone());
                if let Some(out) = shared {
                    return Ok(Out::clone(&out));
                }
                // The other run failed or was cancelled: this one runs for itself,
                // and does not queue again behind a database that does not answer.
                began = v2_sdk::test::instant();
                let Some(now) = cache.stamp(reads, began) else {
                    return self.alone(ready, variant, ctx, json).await;
                };
                stamp = now;
                Lead::alone(cache, key, stamp)
            }
        };
        let out = self.alone(ready, variant, ctx, json).await?;
        // Counted from before the read, so no answer is older than `seconds`.
        let until = began + Duration::from_secs(u64::from(keep.seconds));
        lead.answered(&out, key::share(ctx.tenant), until, cache.stamp(reads, v2_sdk::test::instant()));
        Ok(out)
    }
}
