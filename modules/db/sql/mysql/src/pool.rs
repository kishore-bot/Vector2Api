//! The pool of one entry: the connections come from `mysql_async`, which keeps
//! the limit. This wrapper adds the wait limit: a request that cannot get a
//! connection in time gets a clear fault, not an endless queue.

use std::time::Duration;

use mysql_async::{Opts, Pool as Server};
use tokio::time::timeout;
use v2_db::driver::Fault;

use crate::conn::Conn;
use crate::fault::from_error;
use crate::opts::options;
use crate::settings::Settings;

#[derive(Clone)]
pub struct Pool {
    server: Server,
    opts: Opts,
    wait: Duration,
    statement: Duration,
}

impl Pool {
    /// Makes the pool. It connects on the first lease, so this answers at once.
    ///
    /// # Errors
    /// The options cannot be made.
    pub fn new(settings: &Settings) -> Result<Self, String> {
        let opts = options(settings)?;
        Ok(Self {
            server: Server::new(opts.clone()),
            opts,
            wait: settings.wait,
            statement: settings.statement,
        })
    }

    /// A connection for one request or transaction. The statement limit is the
    /// entry's. The wait covers the connect too.
    ///
    /// # Errors
    /// No connection in time, or the server cannot be reached.
    pub async fn lease(&self) -> Result<Conn, Fault> {
        match timeout(self.wait, self.server.get_conn()).await {
            Err(_) => Err(Fault::Unavailable("no free connection in time".into())),
            Ok(Err(error)) => Err(from_error(&error)),
            Ok(Ok(inner)) => Ok(Conn::new(inner, self.opts.clone(), self.statement)),
        }
    }
}
