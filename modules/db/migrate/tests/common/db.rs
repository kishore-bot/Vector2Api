//! A fake database that remembers its history, its open indexes and what was run,
//! and that can be told to refuse a lock or to fail a statement.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use v2_db::model::Catalog;
use v2_migrate::{CommandCall, Error, Options, Revision, Snapshot, Sql, append, run_command};
use v2_sql::Postgres;

#[derive(Default)]
pub struct Db {
    /// `(version, checksum)` of the applied revisions.
    pub history: Vec<(String, String)>,
    /// `(version, table, index)` still to be built.
    pub open: Vec<[String; 3]>,
    /// Indexes that exist, and whether they are complete.
    pub built: BTreeMap<String, bool>,
    /// `[owner, name, digest, added]` of the applied module steps.
    pub steps: Vec<[String; 4]>,
    /// The schema that the catalog query shows.
    pub schema: Snapshot,
    /// The schema after a statement that contains the text ran.
    pub changes: Vec<(String, Snapshot)>,
    /// How often the migration lock is refused before it is given.
    pub busy: u32,
    /// `(table, name)` that a takeover kept.
    pub kept: Vec<(String, String)>,
    /// `(needle, error, times)`: statements that fail.
    pub faults: Vec<(String, String, u32)>,
    pub seen: Vec<String>,
    pub pauses: Vec<Duration>,
}

impl Db {
    pub fn ran(&self, needle: &str) -> usize {
        self.seen.iter().filter(|sql| sql.contains(needle)).count()
    }

    pub fn place(&self, needle: &str) -> usize {
        self.seen.iter().position(|sql| sql.contains(needle)).expect(needle)
    }

    fn answer(&mut self, sql: &str, args: &[String]) -> Result<Vec<Vec<String>>, String> {
        self.seen.push(sql.to_owned());
        for (needle, error, times) in &mut self.faults {
            if *times > 0 && sql.contains(needle.as_str()) {
                *times -= 1;
                return Err(error.clone());
            }
        }
        if let Some((_, after)) = self.changes.iter().find(|(needle, _)| sql.contains(needle.as_str())) {
            self.schema = after.clone();
        }
        let flag = |yes: bool| vec![vec![yes.to_string()]];
        Ok(if sql.contains("pg_try_advisory_lock") {
            let free = self.busy == 0;
            self.busy = self.busy.saturating_sub(1);
            flag(free)
        } else if sql.contains("to_regclass('public.vector2_migrations')") {
            flag(!self.history.is_empty())
        } else if sql.contains("to_regclass('public.vector2_kept')") {
            flag(!self.kept.is_empty())
        } else if sql.starts_with("SELECT table_name, name FROM public.vector2_kept") {
            self.kept.iter().map(|(table, name)| vec![table.clone(), name.clone()]).collect()
        } else if sql.starts_with("DELETE FROM public.vector2_kept") {
            self.kept.retain(|(table, name)| (table, name) != (&args[0], &args[1]));
            Vec::new()
        } else if sql.starts_with("INSERT INTO public.vector2_kept") {
            self.kept.push((args[0].clone(), args[1].clone()));
            Vec::new()
        } else if sql.contains("to_regclass('public.vector2_open_indexes')") {
            flag(!self.open.is_empty())
        } else if sql.contains("to_regclass('public.vector2_module_steps')") {
            flag(!self.steps.is_empty())
        } else if sql.starts_with("SELECT owner, name, digest, added") {
            self.steps.iter().map(|row| row.to_vec()).collect()
        } else if sql.starts_with("INSERT INTO public.vector2_module_steps") {
            self.steps.push([args[0].clone(), args[1].clone(), args[2].clone(), args[3].clone()]);
            Vec::new()
        } else if sql.starts_with("SELECT tablename") {
            self.schema.keys().map(|table| vec![table.clone()]).collect()
        } else if sql.starts_with("SELECT version::text, checksum") {
            self.history.iter().map(|(v, c)| vec![v.clone(), c.clone()]).collect()
        } else if sql.starts_with("SELECT version::text, table_name") {
            self.open.iter().map(|row| row.to_vec()).collect()
        } else if sql.starts_with("INSERT INTO public.vector2_migrations") {
            self.history.push((args[0].clone(), args[1].clone()));
            Vec::new()
        } else if sql.starts_with("INSERT INTO public.vector2_open_indexes") {
            self.open.push([args[0].clone(), args[1].clone(), args[2].clone()]);
            Vec::new()
        } else if sql.starts_with("DELETE FROM public.vector2_open_indexes") {
            self.open.retain(|row| row[2] != args[0]);
            Vec::new()
        } else if sql.starts_with("SELECT x.indisvalid") {
            self.built.get(&args[0]).map(|valid| flag(*valid)).unwrap_or_default()
        } else if sql.trim_start().starts_with("WITH owned") {
            self.rows_of(args)
        } else {
            Vec::new()
        })
    }

    /// The schema as the catalog query gives it: an index that is not built is left out.
    fn rows_of(&self, names: &[String]) -> Vec<Vec<String>> {
        let row = |t: &str, kind: &str, name: &str, value: &str| {
            vec![t.to_owned(), kind.to_owned(), name.to_owned(), value.to_owned()]
        };
        let mut out = Vec::new();
        for (table, spec) in self.schema.iter().filter(|(table, _)| names.contains(table)) {
            out.push(row(table, "table", "", "rp"));
            out.extend(spec.columns.iter().map(|(n, v)| row(table, "columns", n, v)));
            out.extend(spec.rules.iter().map(|(n, v)| row(table, "rules", n, v)));
            out.extend(spec.indexes.iter().map(|(n, v)| row(table, "indexes", n, v)));
        }
        out
    }
}

impl Sql for Db {
    fn rows(
        &mut self,
        sql: &str,
        args: &[String],
    ) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send {
        std::future::ready(self.answer(sql, args))
    }

    fn pause(&mut self, time: Duration) -> impl Future<Output = ()> + Send {
        self.pauses.push(time);
        std::future::ready(())
    }
}

/// A folder of its own for one test, with the revision files.
pub struct App {
    pub folder: PathBuf,
}

impl App {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("v2-migrate-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let folder = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&folder);
        Self { folder }
    }

    /// Writes the next revision file for `schema`.
    pub fn revision(&self, before: &[Revision], schema: &Snapshot) -> Revision {
        append(&self.folder.join("migrations"), before, "step", schema.clone(), BTreeMap::new())
            .expect("a revision is written")
    }

    pub fn run(
        &self,
        db: &mut Db,
        catalog: &Catalog,
        words: &[&str],
        flavor: &str,
        options: &Options,
    ) -> Result<(i64, String), Error> {
        let call = CommandCall {
            folder: self.folder.clone(),
            entry: String::new(),
            words: words.iter().map(|word| (*word).to_owned()).collect(),
            flavor: flavor.to_owned(),
        };
        super::block_on(run_command(db, &Postgres, catalog, call, options))
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}
