//! `db.cache/1`: the server of `[cache]` for every entry of this module.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use v2_sdk::{Error, Level, Reply, Val};
use v2_valkey::Settings;

use crate::backend::Backend;
use crate::cache::Shared;
use crate::cells::{fields, list, parts, text};
use crate::glue::Glue;

const AT: &str = "db.cache";

fn pairs(raw: &Val) -> Result<Vec<(String, String)>, Error> {
    let pair = |item: &Val| -> Result<(String, String), Error> {
        let item = fields(item, 2, AT)?;
        Ok((text(&item[0], AT)?.to_owned(), text(&item[1], AT)?.to_owned()))
    };
    list(raw, AT)?.iter().map(pair).collect()
}

impl<B: Backend> Glue<B> {
    /// `[hits, misses, fallbacks]` of the shared cache, or NULL without one.
    pub(crate) fn cache_counts(&self) -> Reply {
        let Some(shared) = self.inner.shared.get() else {
            return Reply::Value(Val::Null);
        };
        let counts = [&shared.counts.hits, &shared.counts.misses, &shared.counts.fallbacks];
        let number = |count: &std::sync::atomic::AtomicU64| {
            Val::Int(i64::try_from(count.load(Ordering::Relaxed)).unwrap_or(i64::MAX))
        };
        Reply::Value(Val::list(counts.map(number)))
    }

    /// Entries loaded before and after share the server.
    ///
    /// # Errors
    /// A setting of `[cache]` is wrong.
    pub(crate) fn cache_server(&self, items: &[Val]) -> Result<Reply, Error> {
        let f = parts(items, 3, AT)?;
        let settings = Settings::from_pairs(&pairs(&f[0])?).map_err(|why| Error::refused("bad_settings", why))?;
        let host = self.inner.host;
        let link = settings
            .link(Arc::new(move |line: &str| host.log(Level::Error, line)))
            .map_err(|why| Error::refused("bad_settings", why))?;
        let shared = Arc::new(Shared {
            link,
            prefix: settings.prefix.clone(),
            flavor: text(&f[1], AT)?.to_owned(),
            check: settings.check,
            max_value: settings.max_value,
            databases: pairs(&f[2])?.into_iter().collect(),
            counts: Default::default(),
        });
        let _loading = self.inner.loading.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let shared = Arc::clone(self.inner.shared.get_or_init(|| shared));
        for load in &self.lock().loads {
            load.db.cache.share_with(Arc::clone(&shared), &load.entry);
        }
        Ok(Reply::Nothing)
    }
}
