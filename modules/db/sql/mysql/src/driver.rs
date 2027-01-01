//! `Driver` for one entry: its pool, and the statements and transactions on it.

use std::path::Path;
use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::driver::{Begin, Driver, Fault};
use v2_db::model::Catalog;
use v2_db::op::Op;

use crate::conn::lost;
use crate::pool::Pool;
use crate::prepare::{Prepared, prepare};
use crate::rows::MyRows;
use crate::run::run_steps;
use crate::settings::Settings;
use crate::tx::MyTx;

/// The MySQL and MariaDB driver of one `[db]` entry.
pub struct MyDriver {
    pub(crate) pool: Pool,
    /// How long a transaction may stay open.
    pub(crate) transaction: Duration,
    pub(crate) statement: Duration,
}

impl MyDriver {
    /// The driver of one entry, from its pairs. The glue calls this once per entry.
    ///
    /// # Errors
    /// The entry is wrong. The text says what to change.
    pub fn open(entry: &str, pairs: &[(String, String)], folder: &Path, flavor: &str) -> Result<Self, String> {
        let settings = Settings::parse(entry, pairs, folder, flavor)?;
        Ok(Self {
            pool: Pool::new(&settings)?,
            transaction: settings.transaction,
            statement: settings.statement,
        })
    }
}

impl Driver for MyDriver {
    type Prepared = Prepared;
    type Rows = MyRows;
    type Tx = MyTx;

    fn browses(&self) -> bool {
        true
    }

    fn statement(&self) -> Duration {
        self.statement
    }

    async fn alive(&self) -> Result<(), Fault> {
        let mut conn = self.pool.lease().await?;
        let answer = conn.batch("SELECT 1").await;
        if answer.as_ref().is_err_and(lost) {
            conn.poison();
        }
        answer
    }

    fn locks_while_reading(&self) -> bool {
        // The transactions are READ COMMITTED.
        true
    }

    fn loose_links(&self) -> bool {
        true
    }

    fn prepare(&self, catalog: &Catalog, op: &Op) -> Result<Prepared, String> {
        prepare(catalog, op)
    }

    /// One read in its own autocommit. A write must use a transaction, so that its
    /// checks and its change see the same rows.
    async fn once(&self, begin: Begin, op: &Prepared, values: &[Datum]) -> Result<MyRows, Fault> {
        if begin.writes {
            return Err(Fault::Broken("a write runs in a transaction: use begin, not once".into()));
        }
        let mut conn = self.pool.lease().await?;
        conn.cap_limit(begin.limit);
        let answer = run_steps(&mut conn, op, values).await;
        if answer.as_ref().is_err_and(lost) {
            conn.poison();
        }
        answer
    }

    async fn begin(&self, begin: Begin) -> Result<MyTx, Fault> {
        let conn = self.pool.lease().await?;
        MyTx::start(conn, begin, self.transaction).await
    }

    async fn run(&self, tx: &mut MyTx, op: &Prepared, values: &[Datum]) -> Result<MyRows, Fault> {
        tx.run(op, values).await
    }

    async fn run_all(
        &self,
        tx: &mut MyTx,
        ops: &[(&Prepared, &[Datum])],
    ) -> Result<Vec<MyRows>, (usize, Fault)> {
        tx.run_all(ops).await
    }

    async fn commit(&self, tx: MyTx) -> Result<(), Fault> {
        tx.commit().await
    }

    async fn rollback(&self, tx: MyTx) -> Result<(), Fault> {
        tx.rollback().await
    }
}
