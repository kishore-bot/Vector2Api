//! `db.alive/1`: one trip to the database of an entry, for `/readyz`.
//!
//! An entry may have no `@db` function, so nothing was loaded for it. It still
//! gets an answer: its driver is opened once, for this look only.

use std::sync::{Arc, PoisonError};

use v2_sdk::{Error, Reply, Val};

use crate::backend::Backend;
use crate::cells::{parts, text};
use crate::driver::Driver;
use crate::failure::Failure;
use crate::glue::Glue;

const AT: &str = "db.alive";

impl<B: Backend> Glue<B> {
    /// `db.alive/1`: `[entry]`. No reply value: an answer means it is alive.
    ///
    /// # Errors
    /// The database does not answer, or the settings of the entry are wrong.
    pub async fn alive(&self, items: &[Val]) -> Result<Reply, Error> {
        let f = parts(items, 1, AT)?;
        let driver = self.driver_of(text(&f[0], AT)?)?;
        driver.alive().await.map_err(Failure::Fault)?;
        Ok(Reply::Nothing)
    }

    /// The driver of the plans of the entry, else one that is kept for looks.
    fn driver_of(&self, entry: &str) -> Result<Arc<B::Driver>, Error> {
        {
            let state = self.lock();
            let loaded = state.loads.iter().find(|load| load.entry == entry).map(|load| load.db.driver());
            let probe = state.probes.iter().find(|(name, _)| name == entry).map(|(_, driver)| Arc::clone(driver));
            if let Some(driver) = loaded.or(probe) {
                return Ok(driver);
            }
        }
        let _one_at_a_time = self.inner.loading.lock().unwrap_or_else(PoisonError::into_inner);
        // Another call may have opened it while this one waited.
        if let Some((_, driver)) = self.lock().probes.iter().find(|(name, _)| name == entry) {
            return Ok(Arc::clone(driver));
        }
        let driver = Arc::new(B::open(&self.inner.settings, entry)?);
        self.lock().probes.push((entry.to_owned(), Arc::clone(&driver)));
        Ok(driver)
    }
}
