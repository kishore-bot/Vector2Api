//! `db.first/1`: the first statement of a command begins its transaction in the same
//! call. The caller chooses the number of the transaction before it asks, so it can
//! end it also when its answer never arrives (a cancelled request).

use v2_sdk::{Error, Reply, Val};

use crate::backend::Backend;
use crate::glue::Glue;
use crate::cells::{int, option, text};
use crate::lock::lock_key;

/// Numbers from here on are chosen by the caller. The module counts its own from 1.
pub(crate) const CHOSEN: u64 = 1 << 62;
const AT: &str = "db.first/1";

impl<B: Backend> Glue<B> {
    /// `[entry, transaction of the caller or NULL, lock name or NULL]`, then the
    /// items of `db.run/1` with the number of the transaction. Begins it under this
    /// number when it is not open, then runs the plan in it. Answers the bytes `w`
    /// when the database has one writer and the caller's transaction holds it.
    pub async fn first(&self, items: &[Val]) -> Result<Reply, Error> {
        let Some((head, run)) = items.split_at_checked(3).filter(|(_, run)| run.len() >= 6) else {
            return Err(Error::failed("E_INTERNAL", "db.first/1 needs the entry, the caller, the lock and a run"));
        };
        let wrong = || Error::failed("E_INTERNAL", "a wrong transaction");
        let number = u64::try_from(int(&run[1], AT)?).ok().filter(|number| *number >= CHOSEN).ok_or_else(wrong)?;
        let open = self.lock().txs.contains_key(&number);
        if !open {
            let parent = match option(&head[1]) {
                Some(value) => Some(u64::try_from(int(value, AT)?).map_err(|_| wrong())?),
                None => None,
            };
            let key = match option(&head[2]) {
                Some(name) => {
                    let tenant = option(&run[2]).map(|value| text(value, AT)).transpose()?;
                    Some(lock_key(text(name, AT)?, tenant))
                }
                None => None,
            };
            if self.open_tx(text(&head[0], AT)?, true, parent, key, Some(number)).await?.is_none() {
                return Ok(Reply::Bytes(b"w".to_vec()));
            }
        }
        self.run_with(run, None, |_| {}).await
    }
}
