//! The services of the app. Each reads its arguments at once and refuses a call
//! without a verified tenant before any work. The first argument is always the
//! caller cell of the engine.

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::answer::{self, Ask};
use crate::core::{Asker, Shared};
use crate::errors::{forbidden, invalid, public};
use crate::limits;
use crate::put::{self, Doc, Done};
use crate::search::{self, By, Query};
use crate::whole;

/// `[handle, tenant, user, permissions, ...]`, or NULL outside a caller.
pub(crate) fn asker(args: &Args<'_>) -> Result<Asker, Error> {
    if args.is_null(0) {
        return Err(forbidden());
    }
    let cell = args.list(0)?;
    if cell.len() < 3 || cell.is_null(1) {
        return Err(forbidden());
    }
    let tenant = cell.text(1)?.to_owned();
    if tenant.is_empty() {
        return Err(forbidden());
    }
    let user = if cell.is_null(2) { String::new() } else { cell.text(2)?.to_owned() };
    Ok(Asker { tenant, user, cell: cell.to_val() })
}

fn optional(args: &Args<'_>, at: usize) -> Result<Option<String>, Error> {
    if args.is_null(at) { Ok(None) } else { args.text(at).map(|text| Some(text.to_owned())) }
}

fn texts(args: &Args<'_>, at: usize) -> Result<Option<Vec<String>>, Error> {
    if args.is_null(at) {
        return Ok(None);
    }
    let list = args.list(at)?;
    (0..list.len()).map(|one| list.text(one).map(str::to_owned)).collect::<Result<_, _>>().map(Some)
}

fn takes(args: &Args<'_>, count: usize) -> Result<(), Error> {
    if args.len() == count { Ok(()) } else { Err(invalid(format!("the call takes {count} arguments"))) }
}

/// Reads the arguments now, and runs the future that `run` makes of them.
fn serve<T: 'static>(
    call: Call<Shared>,
    read: impl FnOnce(&Args<'_>) -> Result<(Asker, T), Error>,
    run: impl AsyncFnOnce(Shared, Asker, T) -> Result<Val, Error> + 'static,
) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| read(&args));
    Box::pin(async move {
        let (asker, given) = asked?;
        run(core, asker, given).await.map(Reply::Value).map_err(public)
    })
}

/// The configured names, as `rag.sources/1` gives them.
fn names(sources: &[String]) -> Val {
    Val::list(sources.iter().map(|one| Val::from(one.as_str())))
}

/// `[]` -> the names of `[rag] sources`. They are settings of the app, not data of
/// a tenant, and only modules may ask.
pub(crate) fn sources(core: &Shared, args: Args<'_>) -> Result<Reply, Error> {
    takes(&args, 0)?;
    Ok(Reply::Value(names(&core.settings.sources)))
}

/// `[asker, document, text, source, version, dated]` -> `[state, job, chunks]`.
pub(crate) fn put(call: Call<Shared>) -> Work {
    serve(
        call,
        |args| {
            takes(args, 6)?;
            let doc = Doc {
                document: args.text(1)?.to_owned(),
                text: args.text(2)?.to_owned(),
                source: args.text(3)?.to_owned(),
                version: args.int(4)?,
                dated: optional(args, 5)?,
            };
            Ok((asker(args)?, doc))
        },
        async |core, asker, doc| {
            let (state, job, chunks) = match put::put(&core, &asker, &doc, true).await? {
                Done::Stored(chunks) => ("stored", Val::Null, chunks),
                Done::Unchanged(chunks) => ("unchanged", Val::Null, chunks),
                Done::Queued(job) => ("queued", Val::Text(job), 0),
            };
            Ok(Val::list([Val::from(state), job, Val::Int(chunks as i64)]))
        },
    )
}

/// `[asker, document]` -> whether there was one.
pub(crate) fn remove(call: Call<Shared>) -> Work {
    serve(
        call,
        |args| {
            takes(args, 2)?;
            Ok((asker(args)?, args.text(1)?.to_owned()))
        },
        async |core, asker, document| put::remove(&core, &asker.tenant, &document).await.map(Val::Bool),
    )
}

/// `[asker, question, top_k, sources, since, until, by?]` -> for each hit
/// `[text, score, [document, index, source, version, dated], found by]`.
/// `by` is "both" (also without it), "meaning" or "words"; the score of a search
/// by words is NULL.
pub(crate) fn search(call: Call<Shared>) -> Work {
    serve(
        call,
        |args| {
            if args.len() != 6 {
                takes(args, 7)?;
            }
            let by = match args.len() {
                7 if !args.is_null(6) => By::of(args.text(6)?)?,
                _ => By::Both,
            };
            let query = Query {
                by,
                question: args.text(1)?.to_owned(),
                top_k: args.int(2)?,
                sources: texts(args, 3)?,
                since: optional(args, 4)?,
                until: optional(args, 5)?,
            };
            Ok((asker(args)?, query))
        },
        async |core, asker, query| {
            let hits = search::search(&core, &asker, &query).await?;
            Ok(Val::list(hits.into_iter().map(|hit| {
                let score = hit.score.map_or(Val::Null, Val::Float);
                Val::list([Val::Text(hit.text), score, hit.citation.cell(), Val::Text(hit.found_by)])
            })))
        },
    )
}

/// `[asker, question, budget, min_score, top_k, sources, since, until]` ->
/// `[text, citations, bytes]`.
pub(crate) fn context(call: Call<Shared>) -> Work {
    serve(
        call,
        |args| {
            takes(args, 8)?;
            let budget = if args.is_null(2) { None } else { Some(args.int(2)?) };
            let query = Query {
                by: By::Both,
                question: args.text(1)?.to_owned(),
                top_k: args.int(4)?,
                sources: texts(args, 5)?,
                since: optional(args, 6)?,
                until: optional(args, 7)?,
            };
            Ok((asker(args)?, (budget, args.float(3)?, query)))
        },
        async |core, asker, (budget, min_score, query)| {
            let budget = match budget {
                Some(budget) => limits::budget(budget)?,
                None => limits::room(core.settings.max_input, query.question.len())?
                    .min(limits::MAX_CONTEXT_BYTES as usize),
            };
            let min_score = limits::min_score(min_score)?;
            let hits = search::search(&core, &asker, &query).await?;
            let context = search::quoted(&hits, min_score, budget);
            let bytes = context.text.len() as i64;
            let citations = Val::list(context.citations.iter().map(search::Citation::cell));
            Ok(Val::list([Val::Text(context.text), citations, Val::Int(bytes)]))
        },
    )
}

/// `[asker, source, limit]` -> `[text, citations, digest]`.
pub(crate) fn text(call: Call<Shared>) -> Work {
    serve(
        call,
        |args| {
            takes(args, 3)?;
            let limit = if args.is_null(2) { None } else { Some(args.int(2)?) };
            Ok((asker(args)?, (args.text(1)?.to_owned(), limit)))
        },
        async |core, asker, (source, limit)| {
            let limit = match limit {
                Some(limit) => limits::text_limit(limit)?,
                None => limits::room(core.settings.max_input, 0)?,
            };
            let whole = whole::read(&core, &asker.tenant, &source, limit).await?;
            let citations = Val::list(whole.context.citations.iter().map(search::Citation::cell));
            Ok(Val::list([Val::from(whole.context.text.as_str()), citations, Val::from(whole.digest.as_str())]))
        },
    )
}

/// `[asker, whole, source, instruct, question, top_k, min_score]`.
pub(crate) fn answer(call: Call<Shared>) -> Work {
    serve(
        call,
        |args| {
            takes(args, 7)?;
            let ask = Ask {
                whole: args.bool(1)?,
                source: args.text(2)?.to_owned(),
                instruct: args.text(3)?.to_owned(),
                question: args.text(4)?.to_owned(),
                top_k: args.int(5)?,
                min_score: args.float(6)?,
            };
            Ok((asker(args)?, ask))
        },
        async |core, asker, ask| answer::answer(&core, &asker, ask).await,
    )
}

#[cfg(test)]
mod tests {
    use v2_sdk::Val;

    #[test]
    fn the_sources_are_given_by_name_and_only_to_modules() {
        let given = super::names(&["manuals".to_owned(), "faq".to_owned()]);
        assert_eq!(given, Val::list([Val::from("manuals"), Val::from("faq")]));
        let manifest = include_str!("../module.toml");
        let private = manifest.lines().find(|line| line.starts_with("private"));
        assert!(private.is_some_and(|line| line.contains("rag.sources/1")));
    }
}
