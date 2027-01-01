//! The `db` command of MongoDB: `create` in `command`, everything else is the
//! migrations of `v2-migrate`. Migrations change indexes and unique rules; the
//! fields of documents need no change.

mod sql;

use std::path::PathBuf;

use mongodb::Client;
use v2_db::backend::CommandError;
use v2_db::model::Catalog;
use v2_migrate::{Action, CommandCall, Database, Error, NAMED, Options, Snapshot, Table, WARNS};

use crate::backend::MongoSettings;
use crate::driver::STANDALONE;
use crate::schema::{self, Index};
use crate::settings::Secret;

const WITH_HISTORY: &str = "this database has migrations: create would change it behind their back. \
    Use vector2 migrate";
const UNREACHED: &str = "MongoDB refused the command or cannot be reached; check host, port, user, password \
    and TLS. The log has the reason";

/// The indexes that the models need, as the migrations compare them.
fn snapshot(wanted: &[(&v2_db::model::Model, Vec<Index>)]) -> Result<Snapshot, CommandError> {
    let mut out = Snapshot::new();
    for (model, indexes) in wanted {
        let mut table = Table::default();
        for index in indexes {
            let fields = match &index.words {
                Some(words) => format!("{words}:text"),
                None => index.keys.keys().map(|field| format!("{field}:1")).collect::<Vec<_>>().join(","),
            };
            let partial = match &index.partial {
                Some(partial) => serde_json::to_string(partial)
                    .map_err(|_| CommandError::shown("an index rule cannot be written"))?,
                None => String::new(),
            };
            if index.name.contains(NAMED) {
                return Err(CommandError::shown(format!("invalid index name of the model {}", model.name)));
            }
            let (unique, fields, text) =
                v2_migrate::mongo_index(&index.name, &fields, index.unique, &partial, index.words.is_some());
            if unique { &mut table.rules } else { &mut table.indexes }.insert(fields, text);
        }
        out.insert(model.table.to_string(), table);
    }
    Ok(out)
}

pub(crate) async fn run(
    settings: &MongoSettings,
    entry: &str,
    catalog: &Catalog,
    folder: &str,
    words: Vec<String>,
    flavor: &str,
) -> Result<(i64, String), CommandError> {
    let creates = words.len() == 1 && words[0] == "create";
    if !creates && let Some(help) = v2_migrate::precheck(&words).map_err(shown)? {
        return Ok((0, help.into()));
    }
    let pairs = settings
        .pairs(entry)
        .ok_or_else(|| CommandError::shown(format!("no database entry named \"{entry}\" in the settings")))?;
    let here = if entry.is_empty() { "[db]".to_owned() } else { format!("[db.{entry}]") };
    let options = Options::read(&here, pairs).map_err(shown)?;
    let parsed = if creates { None } else { Some(v2_migrate::parse_words(&words).map_err(shown)?) };
    if let Some(parsed) = &parsed
        && let Some(answer) = v2_migrate::quiet_start(parsed, flavor, &options)
    {
        return Ok(answer);
    }
    let applies = options.at_start || parsed.as_ref().is_some_and(|parsed| parsed.apply);
    let looks_only = parsed.as_ref().is_some_and(|parsed| parsed.action == Action::Start && !applies);
    let changes = parsed.as_ref().is_none_or(|parsed| {
        !(parsed.plan || matches!(parsed.action, Action::Status | Action::Inspect) || looks_only)
    });
    let mut config = settings.entry(entry).map_err(CommandError::shown)?;
    let login = v2_migrate::migrate_user(pairs, entry, config.is_local(), changes, flavor);
    if let Some((user, password)) = login.map_err(CommandError::shown)? {
        config.user = user;
        config.password = password.as_deref().map(Secret::new);
    }
    // Made first, so a model that cannot be stored says what to change.
    let wanted = catalog
        .models
        .iter()
        .map(|model| schema::indexes(model).map(|indexes| (model, indexes)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(CommandError::shown)?;
    let client: Client = crate::client::client(&config).map_err(CommandError::shown)?;
    let db = client.database(&config.database);
    let answer = async {
        let hello = match db.run_command(crate::prepare::hello()).await {
            Ok(hello) => hello,
            // As for a database that is down at a start: the app starts, and says so.
            Err(_) if looks_only => {
                return Ok((WARNS, "warning: the database cannot be reached, so it was not checked".into()));
            }
            Err(error) => {
                return Err(CommandError { shown: UNREACHED.into(), detail: Some(error.to_string()) });
            }
        };
        let note = if crate::prepare::takes_transactions(&hello) {
            String::new()
        } else {
            format!("warning: {STANDALONE}\n")
        };
        let mut sql = sql::CommandSql::new(db.clone(), client.database("admin"));
        let database = v2_migrate::mongo(snapshot(&wanted)?);
        if creates {
            if !database.history(&mut sql).await.map_err(shown)?.is_empty() {
                return Err(CommandError::shown(WITH_HISTORY));
            }
            return crate::command::create(&db, &wanted).await;
        }
        let call = CommandCall {
            folder: PathBuf::from(folder),
            entry: entry.to_owned(),
            words,
            flavor: flavor.to_owned(),
        };
        let (code, text) = v2_migrate::run_command(&mut sql, &database, catalog, call, &options).await.map_err(shown)?;
        // A start that has nothing to say stays quiet.
        Ok((code, if text.is_empty() { text } else { note + &text }))
    }
    .await;
    client.shutdown().immediate(true).await;
    answer
}

/// The database text is for the log only; it can hold values of documents.
fn shown(error: Error) -> CommandError {
    match error {
        Error::Database(detail) => CommandError { shown: UNREACHED.into(), detail: Some(detail) },
        Error::Busy => CommandError {
            shown: "another migration still runs. If none does, one stopped: its lock ends after five minutes, or \
                    delete the document of the collection vector2_migration_lock"
                .into(),
            detail: None,
        },
        other => CommandError { shown: other.to_string(), detail: None },
    }
}
