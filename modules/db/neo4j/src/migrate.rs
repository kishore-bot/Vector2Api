//! The `db` command of Neo4j: `create` in `command`, everything else is the
//! migrations of `v2-migrate`. Migrations change unique rules and indexes; the
//! properties of nodes and links need no change.

mod links;
mod sql;

use std::path::PathBuf;
use std::time::Duration;

use v2_db::backend::CommandError;
use v2_db::model::Catalog;
use v2_migrate::{Action, CommandCall, Database, Error, NAMED, Options, Snapshot, WARNS};

use crate::backend::Neo4jSettings;
use crate::cypher::schema::{Rule, RuleKind, wanted};
use crate::server::connect::graph;
use crate::server::settings::Secret;

/// An index of a large table takes long to fill.
const LONG: Duration = Duration::from_secs(60 * 60);
const UNREACHED: &str = "Neo4j cannot be reached or refused the command; check host, port, user, password and \
    TLS. The log has the reason";
const WITH_HISTORY: &str = "this database has migrations: create would change it behind their back. \
    Use vector2 migrate";

/// The rules that the models need, as the migrations compare them.
fn snapshot(rules: &[Rule]) -> Result<Snapshot, CommandError> {
    let mut out = Snapshot::new();
    for rule in rules {
        let kind = match rule.kind {
            RuleKind::Unique => "UNIQUE",
            RuleKind::Index => "INDEX",
            RuleKind::Search => "SEARCH",
        };
        if rule.name.contains(NAMED) {
            return Err(CommandError::shown(format!("invalid rule name of {}", rule.label)));
        }
        let (unique, fields, text) = v2_migrate::neo4j_rule(kind, &rule.name, &rule.properties);
        let table = out.entry(rule.label.clone()).or_default();
        if unique { &mut table.rules } else { &mut table.indexes }.insert(fields, text);
    }
    Ok(out)
}

pub(crate) async fn run(
    settings: &Neo4jSettings,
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
    let wrong = || CommandError::shown(format!("the settings of the database entry \"{entry}\" are wrong or missing"));
    let pairs = settings.pairs(entry).ok_or_else(wrong)?;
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
    let mut server = settings.entry(entry).map_err(|_| wrong())?;
    let login = v2_migrate::migrate_user(pairs, entry, server.is_local(), changes, flavor);
    if let Some((user, password)) = login.map_err(CommandError::shown)? {
        server.user = user;
        server.password = password.as_deref().map(Secret::new);
    }
    let rules = wanted(catalog).map_err(CommandError::shown)?;
    // A client of its own: the pool of the requests belongs to another runtime.
    let graph = graph(&server, 2, LONG).map_err(CommandError::shown)?;
    let mut sql = sql::CommandSql::new(graph);
    // The client connects with its first statement.
    if let Err(detail) = v2_migrate::Sql::rows(&mut sql, "RETURN 'true' AS c0", &[]).await {
        return if looks_only {
            Ok((WARNS, "warning: the database cannot be reached, so it was not checked".into()))
        } else {
            Err(CommandError { shown: UNREACHED.into(), detail: Some(detail) })
        };
    }
    let database = v2_migrate::neo4j(snapshot(&rules)?);
    if creates {
        if !database.history(&mut sql).await.map_err(shown)?.is_empty() {
            return Err(CommandError::shown(WITH_HISTORY));
        }
        return crate::command::create(sql.graph(), &rules).await;
    }
    let at = format!("--flavor {flavor}{}{entry}", if entry.is_empty() { "" } else { " --database " });
    let Some(parsed) = &parsed else { return Err(CommandError::shown("no command")) };
    let migrations = |mut sql: sql::CommandSql, words| {
        let call = CommandCall { folder: PathBuf::from(folder), entry: entry.to_owned(), words, flavor: flavor.to_owned() };
        let (database, options) = (&database, &options);
        // On the heap: inside the work of the links it is too large for the stack of
        // a module's thread in a build without optimization.
        Box::pin(async move { v2_migrate::run_command(&mut sql, database, catalog, call, options).await })
    };
    Box::pin(links::command(&mut sql, catalog, parsed, words, &at, migrations)).await.map_err(shown)
}

/// The database text is for the log only; it can hold values of nodes.
fn shown(error: Error) -> CommandError {
    match error {
        Error::Database(detail) => CommandError { shown: UNREACHED.into(), detail: Some(detail) },
        Error::Busy => CommandError {
            shown: "another migration still runs. If none does, one stopped: its lock ends after five minutes, or \
                    delete the node Vector2MigrationLock"
                .into(),
            detail: None,
        },
        other => CommandError { shown: other.to_string(), detail: None },
    }
}
