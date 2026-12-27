//! `db.command/1`. A command reads migration files and talks to the database, so
//! it runs on its own thread with its own runtime. The thread that answers calls
//! is never blocked, and no connection of a pool is taken or waited for.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use v2_sdk::{Error, Level, Reply, Val};

use crate::backend::{Backend, CommandError};
use crate::cells::{list, parts, text};
use crate::glue::Glue;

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
        let catalog = self.catalog_of(&entry);
        let ddl = self.ddl_of(&entry);
        let caches = self.caches_of(&entry);
        let settings = Arc::clone(&self.inner.settings);
        let host = self.inner.host;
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
            Ok((exit, out)) => Ok(Reply::Value(Val::list([Val::Int(exit), Val::Text(out)]))),
            Err(error) => {
                if let Some(detail) = &error.detail {
                    host.log(Level::Error, detail);
                }
                let code = if error.detail.is_some() { "E_UNAVAILABLE" } else { "E_VALIDATION" };
                Err(Error::refused(code, &error.shown))
            }
        }
    }

    async fn sweep_once(&self, entry: &str, hours: &str) -> Result<Reply, Error> {
        let hours: i64 = hours.parse().map_err(|_| Error::refused("E_VALIDATION", "sweep-once takes the hours"))?;
        let databases: Vec<_> =
            self.lock().loads.iter().filter(|load| load.entry == entry && !load.fixed).map(|load| Arc::clone(&load.db)).collect();
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |since| i64::try_from(since.as_micros()).unwrap_or(i64::MAX));
        let before = now.saturating_sub(hours.saturating_mul(3_600_000_000));
        let mut removed = 0;
        for db in databases {
            removed += db.sweep_once(now, before).await?;
        }
        let out = format!("{removed} old idempotency keys removed");
        Ok(Reply::Value(Val::list([Val::Int(0), Val::Text(out)])))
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
        let out = format!("{written} values sealed again with the current key");
        Ok(Reply::Value(Val::list([Val::Int(0), Val::Text(out)])))
    }
}
