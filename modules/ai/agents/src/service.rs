//! The services of the app. The first argument is always the caller cell of the
//! engine; a call without a tenant and a user is refused before any work.

use std::sync::Arc;

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::core::{Books, Core};
use crate::declare::Agent;
use crate::errors::{forbidden, invalid, not_ready};
use crate::memo::Run;
use crate::run::Loop;
use crate::who::Who;

pub(crate) type Shared = Arc<Core>;

/// `[handle, tenant, user, permissions, limited]`, or NULL outside a caller.
pub(crate) fn who(args: &Args<'_>) -> Result<Who, Error> {
    let refused = || forbidden("An agent needs a signed-in user.");
    if args.is_null(0) {
        return Err(refused());
    }
    let cell = args.list(0)?;
    if cell.len() < 5 || cell.is_null(1) || cell.is_null(2) {
        return Err(refused());
    }
    let (tenant, user) = (cell.text(1)?.to_owned(), cell.text(2)?.to_owned());
    if tenant.is_empty() || user.is_empty() {
        return Err(refused());
    }
    let permissions = cell.list(3)?;
    let permissions = (0..permissions.len()).map(|at| permissions.text(at).map(str::to_owned));
    Ok(Who {
        tenant,
        user,
        handle: cell.int(0)?,
        permissions: permissions.collect::<Result<_, _>>()?,
        limited: cell.bool(4)?,
        cell: cell.to_val(),
    })
}

fn engine(core: &Core) -> Loop<'_, Books, Core> {
    Loop { book: &core.books, doors: core, settings: &core.settings, busy: &core.busy, durable: core.durable() }
}

fn agent(core: &Core, name: &str) -> Result<Arc<Agent>, Error> {
    let agents = core.agents.get().ok_or_else(|| not_ready("the app is not ready"))?;
    agents.get(name).cloned().ok_or_else(|| invalid("The app has no agent of this name."))
}

/// Reads the arguments now, and runs the future that `run` makes of them.
pub(crate) fn serve<T: 'static>(
    call: Call<Shared>,
    count: usize,
    read: impl FnOnce(&Args<'_>) -> Result<T, Error>,
    run: impl AsyncFnOnce(Shared, Who, T) -> Result<Val, Error> + 'static,
) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| {
        if args.len() != count {
            return Err(invalid(format!("the call takes {count} arguments")));
        }
        Ok((who(&args)?, read(&args)?))
    });
    Box::pin(async move {
        let (who, given) = asked?;
        run(core, who, given).await.map(Reply::Value)
    })
}

pub(crate) fn text(args: &Args<'_>, at: usize) -> Result<String, Error> {
    args.text(at).map(str::to_owned)
}

/// `[asker, agent, question]` -> the run.
pub(crate) fn run(call: Call<Shared>) -> Work {
    serve(
        call,
        3,
        |args| Ok((text(args, 1)?, text(args, 2)?)),
        async |core, who, (name, question)| {
            let agent = agent(&core, &name)?;
            let done = engine(&core).start(&who, &agent, &question, &core.token()).await?;
            Ok(done.cell())
        },
    )
}

async fn go_on(core: &Core, who: &Who, run: Run) -> Result<Val, Error> {
    let agent = agent(core, &run.agent)?;
    Ok(engine(core).resume(who, &agent, run, &core.token()).await?.cell())
}

/// `[asker, run]` -> the run, gone on as far as it can.
pub(crate) fn resume(call: Call<Shared>) -> Work {
    serve(
        call,
        2,
        |args| text(args, 1),
        async |core, who, id| {
            let run = engine(&core).seen(&who, &id).await?;
            go_on(&core, &who, run).await
        },
    )
}

/// `[asker, run, approval, yes]` -> the run. The user's own answer goes on at
/// once; that of another person waits for `resume` of the user.
pub(crate) fn decide(call: Call<Shared>) -> Work {
    serve(
        call,
        4,
        |args| Ok((text(args, 1)?, text(args, 2)?, args.bool(3)?)),
        async |core, who, (id, approval, yes)| {
            let run = engine(&core).decide(&who, &id, &approval, yes).await?;
            if run.user == who.user { go_on(&core, &who, run).await } else { Ok(run.cell()) }
        },
    )
}

/// `[asker, run]` -> the run.
pub(crate) fn get(call: Call<Shared>) -> Work {
    serve(
        call,
        2,
        |args| text(args, 1),
        async |core, who, id| Ok(engine(&core).seen(&who, &id).await?.cell()),
    )
}

/// `[asker]` -> the runs that wait for a yes.
pub(crate) fn waiting(call: Call<Shared>) -> Work {
    serve(
        call,
        1,
        |_| Ok(()),
        async |core, who, ()| Ok(Val::list(engine(&core).waiting(&who).await?.iter().map(Run::cell))),
    )
}

/// `[asker]` -> the caller's runs that have not ended.
pub(crate) fn unfinished(call: Call<Shared>) -> Work {
    serve(
        call,
        1,
        |_| Ok(()),
        async |core, who, ()| Ok(Val::list(engine(&core).unfinished(&who).await?.iter().map(Run::cell))),
    )
}

/// `[asker, run]` -> nothing. The run is gone.
pub(crate) fn forget(call: Call<Shared>) -> Work {
    serve(
        call,
        2,
        |args| text(args, 1),
        async |core, who, id| {
            engine(&core).forget(&who, &id).await?;
            Ok(Val::Null)
        },
    )
}

/// `[asker, run]` -> whether it was stopped now.
pub(crate) fn stop(call: Call<Shared>) -> Work {
    serve(
        call,
        2,
        |args| text(args, 1),
        async |core, who, id| Ok(Val::Bool(engine(&core).stop(&who, &id).await?)),
    )
}
