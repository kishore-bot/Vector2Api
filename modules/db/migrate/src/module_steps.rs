//! The schema steps of modules (`db.fixed/1`): an extension, a special column, an
//! index, a table of their own. Each runs once, in a transaction, after the
//! revisions, and is recorded with the digest of its text. What a step added to a
//! table of the models is recorded too, and left out of what the database shows:
//! else every later look would call it drift.

use std::collections::{BTreeMap, BTreeSet};

use v2_db::fixed::DdlStep;
use v2_sql::Dialect;

use crate::ddl::table_ref;
use crate::error::Error;
use crate::introspect;
use crate::lock;
use crate::options::Options;
use crate::postgres as pg;
use crate::snapshot::{Snapshot, differs};
use crate::sql::Sql;
use crate::state::{exec, yes};

/// A column, rule or index that a step added to a table of the models.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Added {
    table: String,
    /// `columns`, `rules` or `indexes`.
    kind: String,
    name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Record {
    owner: String,
    name: String,
    digest: String,
    added: Vec<Added>,
}

/// One line for each object, its parts apart by tabs.
fn write(added: &[Added]) -> String {
    added.iter().map(|one| format!("{}\t{}\t{}", one.table, one.kind, one.name)).collect::<Vec<_>>().join("\n")
}

fn read(text: &str) -> Vec<Added> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t').map(str::to_owned);
            Some(Added { table: parts.next()?, kind: parts.next()?, name: parts.next()? })
        })
        .collect()
}

/// The applied steps. Only reads; no table yet means none.
pub(crate) async fn records<S: Sql>(sql: &mut S) -> Result<Vec<Record>, Error> {
    if !yes(&exec(sql, pg::STEPS_PRESENT, &[]).await?) {
        return Ok(Vec::new());
    }
    exec(sql, pg::READ_STEPS, &[])
        .await?
        .into_iter()
        .map(|row| {
            let [owner, name, digest, added] = <[String; 4]>::try_from(row)
                .map_err(|_| Error::History("the table vector2_module_steps has a row that is not ours".into()))?;
            Ok(Record { owner, name, digest, added: read(&added) })
        })
        .collect()
}

/// The snapshot without what the steps added.
pub(crate) fn hide(mut snapshot: Snapshot, records: &[Record]) -> Snapshot {
    for one in records.iter().flat_map(|record| &record.added) {
        let Some(table) = snapshot.get_mut(&one.table) else { continue };
        let part = match one.kind.as_str() {
            "columns" => &mut table.columns,
            "rules" => &mut table.rules,
            _ => &mut table.indexes,
        };
        part.remove(&one.name);
    }
    snapshot
}

/// The loaded steps that the database does not have yet, in the order of the loads.
///
/// # Errors
/// A step has another text than the one that was applied under its name.
pub(crate) async fn pending<'a, S: Sql>(sql: &mut S, steps: &'a [DdlStep]) -> Result<Vec<&'a DdlStep>, Error> {
    if steps.is_empty() {
        return Ok(Vec::new());
    }
    let done = if steps.iter().all(|step| step.check.is_some()) { Vec::new() } else { records(sql).await? };
    let mut out = Vec::new();
    for step in steps {
        if let Some(check) = &step.check {
            if !yes(&exec(sql, check, &[]).await?) {
                out.push(step);
            }
            continue;
        }
        match done.iter().find(|record| record.owner == step.owner && record.name == step.name) {
            None => out.push(step),
            Some(record) if record.digest == step.digest => {}
            Some(_) => {
                return Err(Error::Plan(format!(
                    "the schema step \"{}\" of the module {} has another text than the one that was applied to this \
                     database. An applied step is never changed: give the new text a new name",
                    step.name, step.owner
                )));
            }
        }
    }
    Ok(out)
}

/// The steps as a person reviews them.
pub(crate) fn describe(steps: &[&DdlStep]) -> String {
    steps
        .iter()
        .map(|step| {
            let digest = step.digest.get(..12).unwrap_or(&step.digest);
            format!("module step {}/{} ({digest}):\n  {}", step.owner, step.name, step.sql)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Name and text of the columns, rules or indexes of a table.
type Objects = BTreeMap<String, String>;

/// What `after` has more than `before`.
///
/// # Errors
/// Something of a table of the models is gone or changed, or a table is new.
fn added_by(before: &Snapshot, after: &Snapshot) -> Result<Vec<Added>, String> {
    if let Some(table) = after.keys().find(|table| !before.contains_key(*table)) {
        return Err(format!("creates {table}, a table of the models"));
    }
    let mut out = Vec::new();
    for (table, old) in before {
        let Some(new) = after.get(table) else { return Err(format!("removes the table {table}")) };
        let parts: [(&str, &Objects, &Objects); 3] = [
            ("columns", &old.columns, &new.columns),
            ("rules", &old.rules, &new.rules),
            ("indexes", &old.indexes, &new.indexes),
        ];
        for (kind, old, new) in parts {
            if let Some((name, _)) = old.iter().find(|(name, text)| differs(Some(*text), new.get(*name))) {
                return Err(format!("changes or removes {table}.{name}, which belongs to the models"));
            }
            out.extend(new.keys().filter(|name| !old.contains_key(*name)).map(|name| Added {
                table: table.clone(),
                kind: kind.to_owned(),
                name: name.clone(),
            }));
        }
    }
    Ok(out)
}

async fn all_tables<S: Sql>(sql: &mut S) -> Result<BTreeSet<String>, Error> {
    Ok(exec(sql, pg::ALL_TABLES, &[]).await?.into_iter().filter_map(|mut row| row.pop()).collect())
}

/// Runs one step and records it, in one transaction. `names` are the tables of the
/// models.
pub(crate) async fn apply<S: Sql>(
    sql: &mut S,
    d: &dyn Dialect,
    names: &BTreeSet<String>,
    step: &DdlStep,
    options: &Options,
) -> Result<(), Error> {
    // The database checks these features directly, so nothing is recorded and
    // nothing of the models changes.
    if step.check.is_some() {
        return lock::transaction(sql, options, async |sql| {
            exec(sql, &step.sql, &[]).await?;
            if step.owner == v2_db::audit::OWNER && let Some(role) = &options.grant_to {
                exec(sql, &v2_db::audit::grant(&d.quote(role)), &[]).await?;
            }
            Ok(())
        })
        .await;
    }
    lock::transaction(sql, options, async |sql| {
        let tables = all_tables(sql).await?;
        let before = introspect::read_all(sql, names).await?;
        exec(sql, &step.sql, &[]).await?;
        let after = introspect::read_all(sql, names).await?;
        let added = added_by(&before, &after).map_err(|why| {
            Error::Plan(format!("the schema step \"{}\" of the module {} {why}; a step may only add", step.name, step.owner))
        })?;
        if let Some(role) = &options.grant_to {
            for table in all_tables(sql).await?.difference(&tables) {
                exec(sql, &pg::grant(&table_ref(d, table), &d.quote(role)), &[]).await?;
            }
        }
        let row = [step.owner.clone(), step.name.clone(), step.digest.clone(), write(&added)];
        exec(sql, pg::INSERT_STEP, &row).await.map(drop)
    })
    .await
}

/// Keeps the records true to a revision or a rollback: an added object moves with
/// its renamed table, and is forgotten with a dropped one. A record that loses all
/// its objects is removed, so its step runs again when the table comes back.
/// `schema` is the schema after the change. Call it inside its transaction.
pub(crate) async fn follow<S: Sql>(
    sql: &mut S,
    schema: &Snapshot,
    renames: &BTreeMap<String, String>,
) -> Result<(), Error> {
    for record in records(sql).await? {
        let added: Vec<Added> = record
            .added
            .iter()
            .filter_map(|one| {
                let table = renames.get(&one.table).unwrap_or(&one.table);
                schema.contains_key(table).then(|| Added { table: table.clone(), ..one.clone() })
            })
            .collect();
        if added == record.added {
            continue;
        }
        let (owner, name) = (record.owner.clone(), record.name.clone());
        if added.is_empty() {
            exec(sql, pg::DELETE_STEP, &[owner, name]).await?;
        } else {
            exec(sql, pg::UPDATE_STEP, &[owner, name, write(&added)]).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::snapshot::Table;

    /// One record of an added column of `old`, and the writes that were sent.
    #[derive(Default)]
    struct One {
        sent: Vec<(String, Vec<String>)>,
    }

    impl Sql for One {
        fn rows(&mut self, sql: &str, args: &[String]) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send {
            let row = |cells: &[&str]| vec![cells.iter().map(|cell| (*cell).to_owned()).collect()];
            let answer = if sql == pg::STEPS_PRESENT {
                row(&["t"])
            } else if sql == pg::READ_STEPS {
                row(&["rag", "a", "d", "old\tcolumns\tembedding"])
            } else {
                self.sent.push((sql.to_owned(), args.to_vec()));
                Vec::new()
            };
            std::future::ready(Ok(answer))
        }

        fn pause(&mut self, _time: Duration) -> impl Future<Output = ()> + Send {
            std::future::ready(())
        }
    }

    fn followed(table: &str, renames: &[(&str, &str)]) -> Vec<(String, Vec<String>)> {
        let mut sql = One::default();
        let schema = Snapshot::from([(table.to_owned(), Table::default())]);
        let renames = renames.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect();
        {
            let mut work = std::pin::pin!(follow(&mut sql, &schema, &renames));
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(work.as_mut().poll(&mut cx).is_ready());
        }
        sql.sent
    }

    #[test]
    fn a_renamed_table_keeps_its_record_and_a_dropped_one_removes_it() {
        assert!(followed("old", &[]).is_empty());
        let words = |cells: &[&str]| cells.iter().map(|cell| (*cell).to_owned()).collect::<Vec<_>>();
        let moved = words(&["rag", "a", "new\tcolumns\tembedding"]);
        assert_eq!(followed("new", &[("old", "new")]), [(pg::UPDATE_STEP.to_owned(), moved)]);
        assert_eq!(followed("other", &[]), [(pg::DELETE_STEP.to_owned(), words(&["rag", "a"]))]);
    }
}
