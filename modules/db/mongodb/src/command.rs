//! The `db` command of MongoDB. `create` makes the missing collections and
//! indexes and never changes what exists; it says what differs. `dev` is the
//! same, and runs before each start of `vector2 dev`. `status` changes nothing.
//! `migrate` (`vector2 migrate`) is `create` and also says what was not looked at,
//! as `start --migrate` (`vector2 run --migrate`). Migration files are for PostgreSQL only.

use mongodb::bson::Document;
use mongodb::error::Error as MongoError;
use mongodb::options::IndexOptions;
use mongodb::{Client, Database, IndexModel};
use v2_db::backend::CommandError;
use v2_db::model::{Catalog, Model};

use crate::backend::MongoSettings;
use crate::driver::STANDALONE;
use crate::schema::{self, Index};

/// What the command found and did.
#[derive(Default)]
struct Report {
    lines: Vec<String>,
    differs: bool,
}

/// Whether the word makes what is missing.
fn makes(words: &[String]) -> Result<bool, CommandError> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    Ok(match words.as_slice() {
        ["create" | "dev" | "migrate"] | ["start", "--migrate"] => true,
        ["status"] | ["migrate", "--plan"] => false,
        ["generate" | "apply" | "migrate" | "rollback" | "inspect", ..] => {
            return Err(CommandError::shown(
                "MongoDB has no migration files yet, so --approve, --rename and the words of a plan are \
                 only for PostgreSQL. MongoDB takes: vector2 migrate, vector2 db create, status, dev",
            ));
        }
        _ => {
            return Err(CommandError::shown(
                "usage: vector2 db create | vector2 db status | vector2 db dev",
            ));
        }
    })
}

/// What `migrate` must not be read as having checked.
const NOT_LOOKED_AT: &str = "not looked at: the fields of the documents, which need no change here\n";

/// The database text goes to the log; the shown text says what to check.
fn failed(error: &MongoError) -> CommandError {
    let detail = error.to_string();
    let shown = if detail.contains("E11000") {
        "a unique index cannot be made: two rows have the same value. Change the data, then run create again"
    } else {
        "MongoDB refused the command or cannot be reached; check host, port, user, password and TLS. The log has the reason"
    };
    CommandError { shown: shown.into(), detail: Some(detail) }
}

pub(crate) async fn run(
    settings: &MongoSettings,
    entry: &str,
    catalog: &Catalog,
    words: &[String],
) -> Result<(i64, String), CommandError> {
    let make = makes(words)?;
    let config = settings.entry(entry).map_err(CommandError::shown)?;
    // Made first, so a model that cannot be stored says what to change.
    let wanted = catalog
        .models
        .iter()
        .map(|model| schema::indexes(model).map(|indexes| (model, indexes)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(CommandError::shown)?;
    let client: Client = crate::client::client(&config).map_err(CommandError::shown)?;
    let answer = report(&client.database(&config.database), &wanted, make).await;
    client.shutdown().immediate(true).await;
    let migrating = words.first().is_some_and(|word| word == "migrate" || word == "start") && make;
    answer.map(|(code, mut text)| {
        if migrating {
            text.push_str(NOT_LOOKED_AT);
        }
        (code, text)
    })
}

async fn report(db: &Database, wanted: &[(&Model, Vec<Index>)], make: bool) -> Result<(i64, String), CommandError> {
    let mut report = Report::default();
    let hello = db.run_command(crate::prepare::hello()).await.map_err(|e| failed(&e))?;
    if !crate::prepare::takes_transactions(&hello) {
        report.lines.push(format!("warning: {STANDALONE}"));
    }
    let existing = db.list_collection_names().await.map_err(|e| failed(&e))?;
    for (model, indexes) in wanted {
        let table = &*model.table;
        let exists = existing.iter().any(|name| name == table);
        if !exists {
            if make {
                db.create_collection(table).await.map_err(|e| failed(&e))?;
                report.lines.push(format!("{table}: collection created"));
            } else {
                report.lines.push(format!("{table}: missing"));
                continue;
            }
        }
        one_table(db, table, indexes, make, &mut report).await?;
    }
    if wanted.is_empty() {
        report.lines.push("no model is used by an @db function: nothing to check".into());
    }
    if report.differs && make {
        report.lines.push("an index differs: drop it by hand, then run create again".into());
    }
    Ok((i64::from(report.differs && make), report.lines.join("\n") + "\n"))
}

/// An index that does the work of the wanted one, whatever its name is: 1.0.0
/// used the default names.
fn matching<'a>(found: &'a [IndexModel], wanted: &Index) -> Option<&'a IndexModel> {
    found.iter().find(|index| match &wanted.words {
        Some(words) => index
            .options
            .as_ref()
            .and_then(|options| options.weights.as_ref())
            .is_some_and(|weights| weights.contains_key(&**words)),
        None => same_keys(&index.keys, &wanted.keys),
    })
}

/// The same fields in the same order, all ascending; the number type is free.
fn same_keys(found: &Document, wanted: &Document) -> bool {
    found.len() == wanted.len()
        && found.iter().zip(wanted).all(|((name, direction), (other, _))| {
            let one = direction.as_i32() == Some(1) || direction.as_i64() == Some(1) || direction.as_f64() == Some(1.0);
            name == other && one
        })
}

fn unique(index: &IndexModel) -> bool {
    index.options.as_ref().and_then(|options| options.unique).unwrap_or(false)
}

/// The unique indexes that no rule of the model wants, such as a key of 1.0.0
/// without the tenant: they refuse rows that the model allows. The same fields
/// in another order are the same rule.
fn stricter(found: &[IndexModel], wanted: &[Index]) -> Vec<String> {
    let same = |a: &Document, b: &Document| a.len() == b.len() && a.keys().all(|name| b.contains_key(name));
    found
        .iter()
        .filter(|index| unique(index) && !(index.keys.len() == 1 && index.keys.contains_key("_id")))
        .filter(|index| !wanted.iter().any(|rule| rule.unique && same(&index.keys, &rule.keys)))
        .map(|index| {
            let name = index.options.as_ref().and_then(|options| options.name.as_deref()).unwrap_or("?");
            format!("unique index {name} is not a rule of the model and refuses rows that the model allows")
        })
        .collect()
}

async fn one_table(
    db: &Database,
    table: &str,
    indexes: &[Index],
    make: bool,
    report: &mut Report,
) -> Result<(), CommandError> {
    let collection = db.collection::<Document>(table);
    let mut cursor = collection.list_indexes().await.map_err(|e| failed(&e))?;
    let mut found = Vec::new();
    while cursor.advance().await.map_err(|e| failed(&e))? {
        found.push(cursor.deserialize_current().map_err(|e| failed(&e))?);
    }
    let mut ok = true;
    for line in stricter(&found, indexes) {
        ok = false;
        report.differs = true;
        report.lines.push(format!("{table}: {line}"));
    }
    for index in indexes {
        match matching(&found, index) {
            Some(there) => {
                if index.unique && !unique(there) {
                    ok = false;
                    report.differs = true;
                    report.lines.push(format!("{table}: an index with the keys of {} is not unique", index.name));
                }
                let whole = there.options.as_ref().is_none_or(|o| o.partial_filter_expression.is_none());
                if index.partial.is_some() && unique(there) && whole {
                    ok = false;
                    report.differs = true;
                    report.lines.push(format!(
                        "{table}: the unique index with the keys of {} holds empty values too, so a second empty value is taken",
                        index.name
                    ));
                }
            }
            None if make => {
                let options = IndexOptions::builder()
                    .name(index.name.clone())
                    .unique(index.unique.then_some(true))
                    .partial_filter_expression(index.partial.clone())
                    .default_language(index.words.as_ref().map(|_| "none".to_owned()))
                    .language_override(index.words.as_ref().map(|_| "vector2_language".to_owned()))
                    .build();
                let model = IndexModel::builder().keys(index.keys.clone()).options(options).build();
                collection.create_index(model).await.map_err(|e| failed(&e))?;
                report.lines.push(format!("{table}: index {} created", index.name));
            }
            None => {
                ok = false;
                report.lines.push(format!("{table}: index {} missing", index.name));
            }
        }
    }
    if ok {
        report.lines.push(format!("{table}: ok"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use mongodb::bson::doc;

    use super::*;

    #[test]
    fn only_the_three_words_are_taken() {
        let words = |w: &str| vec![w.to_owned()];
        assert_eq!(makes(&words("create")).ok(), Some(true));
        assert_eq!(makes(&words("status")).ok(), Some(false));
        assert_eq!(makes(&words("migrate")).ok(), Some(true));
        assert!(makes(&words("apply")).is_err());
        assert!(makes(&[]).is_err());
    }

    #[test]
    fn a_unique_key_without_the_tenant_is_named() {
        let options = IndexOptions::builder().name("a_1".to_owned()).unique(true).build();
        let found = [IndexModel::builder().keys(doc! { "a": 1 }).options(options).build()];
        let rule = Index {
            name: "rule".into(),
            keys: doc! { "tenant": 1, "a": 1 },
            unique: true,
            partial: None,
            words: None,
        };
        assert_eq!(stricter(&found, &[rule]).len(), 1);
    }

    #[test]
    fn keys_match_by_order_and_direction() {
        assert!(same_keys(&doc! { "a": 1, "b": 1_i64 }, &doc! { "a": 1, "b": 1 }));
        assert!(!same_keys(&doc! { "b": 1, "a": 1 }, &doc! { "a": 1, "b": 1 }));
        assert!(!same_keys(&doc! { "a": -1 }, &doc! { "a": 1 }));
    }
}
