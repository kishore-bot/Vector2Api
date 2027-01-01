//! `db.command/1`. A command reads migration files and talks to the database, so
//! it runs on its own thread with its own runtime. The thread that answers calls
//! is never blocked, and no connection of a pool is taken or waited for.

use std::sync::Arc;
use std::time::UNIX_EPOCH;

use v2_sdk::{Error, Level, Reply, Val};

use crate::backend::{Backend, CommandError};
use crate::cells::{list, parts, text};
use crate::glue::{Glue, Load};
use crate::look;

const AT: &str = "db.command";

impl<B: Backend> Glue<B> {
    /// `db.command/1`: `[entry, folder, words, flavor]`. Answers `[exit, text]`.
    ///
    /// # Errors
    /// The command refuses, or the database failed. The database text goes to the
    /// host log; the client gets the shown text only.
    pub async fn command(&self, items: &[Val]) -> Result<Reply, Error> {
        let f = parts(items, 4, AT)?;
        let entry = text(&f[0], AT)?.to_owned();
        let folder = text(&f[1], AT)?.to_owned();
        let words = list(&f[2], AT)?
            .iter()
            .map(|word| text(word, AT).map(str::to_owned))
            .collect::<Result<Vec<String>, crate::error::Error>>()?;
        let flavor = text(&f[3], AT)?.to_owned();
        // The same for every database, so the core runs it itself.
        if words.first().is_some_and(|word| word == "turn-key") {
            return self.turn_keys(&entry).await;
        }
        // Asked by the served app, for the rows of `once` of every tenant.
        if let [word, hours] = words.as_slice()
            && word == "sweep-once"
        {
            return self.sweep_once(&entry, hours).await;
        }
        // What Vector Studio shows of the tables, the same for every database.
        if words.first().is_some_and(|word| word == "rows") {
            return self.look(&entry, &words[1..], &flavor).await;
        }
        let catalog = self.catalog_of(&entry);
        let ddl = self.ddl_of(&entry);
        let caches = self.caches_of(&entry);
        let settings = Arc::clone(&self.inner.settings);
        let host = self.inner.host;
        // The words that apply revisions: the rows that were there get their keys.
        let applies = matches!(words.first().map(String::as_str), Some("migrate" | "apply"))
            && !words.iter().any(|word| word == "--plan");
        let filled = entry.clone();
        let job = tokio::task::spawn_blocking(move || {
            // A command may change anything. Inside the job, which outlives a
            // cancelled call: the answers go when the command is really over.
            let _writes: Vec<_> = caches.iter().map(|cache| cache.writing_all()).collect();
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            match runtime {
                Ok(runtime) => runtime.block_on(B::command_with_ddl(
                    &settings, &entry, &catalog, &ddl, &folder, words, &flavor,
                )),
                Err(_) => Err(CommandError::shown("the command could not start its runtime")),
            }
        })
        .await;
        let outcome = job.map_err(|_| Error::failed("E_INTERNAL", "the database command stopped unexpectedly"))?;
        match outcome {
            Ok((mut exit, mut out)) => {
                if applies && exit == 0 && !self.fill_sorted(&filled, &mut out).await {
                    exit = 1;
                }
                Ok(Reply::Value(Val::list([Val::Int(exit), Val::Text(out)])))
            }
            Err(error) => {
                if let Some(detail) = &error.detail {
                    host.log(Level::Error, detail);
                }
                let code = if error.detail.is_some() { "E_UNAVAILABLE" } else { "E_VALIDATION" };
                Err(Error::refused(code, &error.shown))
            }
        }
    }

    /// `vector2 db rows`: the models of the app only, not the tables of modules.
    async fn look(&self, entry: &str, words: &[String], flavor: &str) -> Result<Reply, Error> {
        let app = |load: &&Load<B::Driver>| load.entry == entry && load.owner.is_empty() && !load.fixed;
        let found = self.lock().loads.iter().find(app).map(|load| {
            let marked = load.person.as_ref().map(|person| person.marked.clone()).unwrap_or_default();
            (Arc::clone(&load.db), marked)
        });
        let Some((db, marked)) = found else {
            let why = "the app has no @db functions on this database, so there is no table to show";
            return Err(Error::refused("E_VALIDATION", why));
        };
        let host = self.inner.host;
        let log = move |text: &str| host.log(Level::Error, text);
        let out = look::rows(&*db.driver, &db.catalog, &marked, words, flavor, &log).await;
        let out = out.map_err(|why| Error::refused("E_VALIDATION", why))?;
        Ok(Reply::Value(Val::list([Val::Int(0), Val::Text(out + "\n")])))
    }

    async fn sweep_once(&self, entry: &str, hours: &str) -> Result<Reply, Error> {
        let hours: i64 = hours.parse().map_err(|_| Error::refused("E_VALIDATION", "sweep-once takes the hours"))?;
        let databases: Vec<_> =
            self.lock().loads.iter().filter(|load| load.entry == entry && !load.fixed).map(|load| Arc::clone(&load.db)).collect();
        let now = v2_sdk::test::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |since| i64::try_from(since.as_micros()).unwrap_or(i64::MAX));
        let before = now.saturating_sub(hours.saturating_mul(3_600_000_000));
        let mut removed = 0;
        for db in databases {
            removed += db.sweep_once(now, before).await?;
        }
        let out = format!("{removed} old idempotency keys removed\n");
        Ok(Reply::Value(Val::list([Val::Int(0), Val::Text(out)])))
    }

    /// The sort keys of `Sorted()` texts, after the steps of a migration. Those are
    /// done, so a failure here is a line under them and never takes their place.
    async fn fill_sorted(&self, entry: &str, out: &mut String) -> bool {
        let databases: Vec<_> =
            self.lock().loads.iter().filter(|load| load.entry == entry && !load.fixed).map(|load| Arc::clone(&load.db)).collect();
        let note = |out: &mut String, text: &str| {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(text);
        };
        for db in databases {
            match db.fill_sorted().await {
                Ok(left) => {
                    for table in left {
                        note(out, &format!(
                            "{table}: row security hides the rows of the tenants, so the order of old rows is not filled\n"
                        ));
                    }
                }
                Err(failure) => {
                    let why = Error::from(failure);
                    note(out, &format!(
                        "the order of Sorted() texts is not filled: {}. The log says more. Run vector2 migrate again\n",
                        why.message()
                    ));
                    return false;
                }
            }
        }
        true
    }

    /// `vector2 db turn-key`: every owner of the entry seals its values again.
    async fn turn_keys(&self, entry: &str) -> Result<Reply, Error> {
        let databases: Vec<_> =
            self.lock().loads.iter().filter(|load| load.entry == entry && !load.fixed).map(|load| Arc::clone(&load.db)).collect();
        let mut written = 0;
        for db in databases {
            db.has_keys().map_err(|text| Error::refused("E_VALIDATION", text))?;
            written += db.turn_key().await?;
        }
        let out = format!("{written} values sealed again with the current key\n");
        Ok(Reply::Value(Val::list([Val::Int(0), Val::Text(out)])))
    }
}
