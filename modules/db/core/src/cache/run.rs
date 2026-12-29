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
        // With `[cache]`: what other machines wrote, asked at most every `check`.
        if cache.budget > 0 {
            cache.fresh(reads).await;
        }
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
        let call = Arc::clone(&key);
        let mut lead = match cache.find(&key, stamp, began) {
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
        // Counted from before the read, so no answer is older than `seconds`.
        let mut until = began + Duration::from_secs(u64::from(keep.seconds));
        // The second level. The number of the plan is local to this process and
        // stands first in the key; its statements name it everywhere.
        let mut server = None;
        if cache.has_server()
            && let Some(name) = cache.server_name(variant.print(&self.catalog), call.get(size_of::<u64>()..).unwrap_or_default())
        {
            let mut look = cache.look(reads, Some(&name)).await;
            lead.restamp(cache.stamp(reads, v2_sdk::test::instant()));
            if let Some((out, ends)) = look.found.take() {
                until = until.min(ends);
                lead.answered(&out, key::share(ctx.tenant), until, cache.stamp(reads, v2_sdk::test::instant()));
                return Ok(out);
            }
            server = Some((name, look));
        }
        let out = self.alone(ready, variant, ctx, json).await?;
        lead.answered(&out, key::share(ctx.tenant), until, cache.stamp(reads, v2_sdk::test::instant()));
        if let Some((name, look)) = server {
            cache.keep_on_server(name, look, &out, until);
        }
        Ok(out)
    }
}
