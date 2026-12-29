//! `rag.load/1` and `rag.ready/1`, which the engine calls at the start.

use v2_db_use::{Reason, reason};
use v2_sdk::{Call, Error, Reply, Work};

use crate::core::{Core, Shared};
use crate::queue;
use crate::store::functions::{CLAIM_SPACE, SPACE_OF};
use crate::store::sql;
use crate::store::tables::{DIMENSIONS, MODEL};

/// The one row of the space table.
const SPACE_NAME: &str = "vectors";

async fn loaded(core: &Core) -> Result<(), Error> {
    core.store.load().await?;
    core.fixed.load().await
}

/// `prepare`: the tables and schema steps reach the database module. It runs
/// before `vector2 migrate`, so it reads nothing.
pub(crate) fn load(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        loaded(&core).await?;
        Ok(Reply::Nothing)
    })
}

fn not_ready(error: &Error) -> Error {
    let what = match reason(error) {
        Reason::Busy => "the database cannot be reached; check that it runs and the [db] settings",
        _ => "the tables cannot be read; run `vector2 migrate` to make them, with pgvector 0.8 or newer installed",
    };
    Error::failed("not_ready", format!("rag: {what} ({})", error.code()))
}

/// The stored vectors must be of the model and the size of the settings: two
/// kinds of vectors are never mixed.
pub(crate) fn same_space(column: &str, model: &str, dimensions: usize, wanted: (&str, usize)) -> Result<(), String> {
    let size = column.split(['(', ')']).nth(1).and_then(|size| size.parse::<usize>().ok());
    if size != Some(wanted.1) {
        return Err(format!(
            "rag: the database holds vectors of the type {column}, but [rag] dimensions is {}. Set it back; or: empty the \
             tables v2_rag_documents, v2_rag_chunks, v2_rag_pending and v2_rag_space; run `ALTER TABLE v2_rag_chunks \
             DROP COLUMN embedding`; delete the rows with owner 'rag' from vector2_module_steps; run `vector2 migrate` \
             and put the documents again",
            wanted.1
        ));
    }
    if model != wanted.0 || dimensions != wanted.1 {
        return Err(format!(
            "rag: the stored vectors are of the model {model}, but [rag] model is {}. Set it back; or delete the rows \
             of v2_rag_space, v2_rag_chunks and v2_rag_documents and put the documents again",
            wanted.0
        ));
    }
    Ok(())
}

/// The text search configuration and the column of its words.
async fn words_ready(core: &Core) -> Result<(), Error> {
    let language = core.settings.language.as_str();
    let asked = |sql, value: String| async move {
        let found = core.fixed_run(sql, None, "rag:start", &[value.into()]).await.map_err(|error| not_ready(&error))?;
        Ok::<_, Error>(!found.rows().is_empty())
    };
    if !asked(sql::LANGUAGE, language.to_owned()).await? {
        return Err(Error::failed(
            "not_ready",
            format!(
                "rag: the database has no text search configuration \"{language}\"; set [rag] language to one of \
                 `SELECT cfgname FROM pg_ts_config`, such as \"simple\""
            ),
        ));
    }
    if !asked(sql::WORDS_COLUMN, format!("words_{language}")).await? {
        return Err(Error::failed(
            "not_ready",
            format!(
                "rag: the column of the words is missing; run `vector2 migrate`. If it was dropped by hand, first delete \
                 the rows words_{language} and words_index_{language} of owner 'rag' from vector2_module_steps"
            ),
        ));
    }
    Ok(())
}

async fn checked(core: &Core) -> Result<(), Error> {
    loaded(core).await.map_err(|error| not_ready(&error))?;
    // The text reads the schema only; its tenant is a name of the module itself.
    let column = core.fixed_run(sql::COLUMN, None, "rag:start", &[]).await.map_err(|error| not_ready(&error))?;
    let Some(row) = column.rows().first() else {
        return Err(Error::failed("not_ready", "rag: the column of the vectors is missing; run `vector2 migrate`"));
    };
    let column: String = row.get(0)?;
    let settings = &core.settings;
    let wanted = (settings.model.as_str(), settings.dimensions);
    // The size first, so that a wrong one never writes its row.
    same_space(&column, wanted.0, wanted.1, wanted).map_err(|why| Error::failed("not_ready", why))?;
    words_ready(core).await?;
    let row = [SPACE_NAME.into(), wanted.0.into(), (wanted.1 as i64).into()];
    core.store.run(CLAIM_SPACE, None, None, &row).await.map_err(|error| not_ready(&error))?;
    let found = core.store.run(SPACE_OF, None, None, &[SPACE_NAME.into()]).await.map_err(|error| not_ready(&error))?;
    let rows = found.rows()?;
    let Some(space) = rows.first() else {
        return Err(Error::failed("not_ready", "rag: the row of the vector space is missing"));
    };
    let model: String = space.get(MODEL)?;
    let dimensions = usize::try_from(space.get::<i64>(DIMENSIONS)?).unwrap_or(0);
    same_space(&column, &model, dimensions, wanted).map_err(|why| Error::failed("not_ready", why))
}

/// `ready`: before the port is open.
pub(crate) fn ready(call: Call<Shared>) -> Work {
    Box::pin(async move {
        let core = call.instance().clone();
        checked(&core).await?;
        if let Some(jobs) = core.jobs
            && core.started.set(()).is_ok()
        {
            let (core, host) = (core.clone(), call.host().clone());
            call.background(async move { queue::serve(core, jobs, host.stopping()).await })?;
        }
        Ok(Reply::Nothing)
    })
}

#[cfg(test)]
mod tests {
    use super::same_space;

    #[test]
    fn another_model_or_size_is_refused_with_what_to_do() {
        assert!(same_space("halfvec(768)", "m", 768, ("m", 768)).is_ok());
        for wrong in [("halfvec(1536)", "m", 768), ("halfvec(768)", "other", 768), ("halfvec", "m", 768)] {
            let why = same_space(wrong.0, wrong.1, wrong.2, ("m", 768)).unwrap_err();
            assert!(why.contains("put the documents again"), "{why}");
        }
    }
}
