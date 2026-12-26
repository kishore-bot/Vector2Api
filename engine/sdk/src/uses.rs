//! The services that module.toml names in `uses`, by their place in that list.
//! The engine found them before the module opened, so a call looks up no name.

use crate::error::Error;
use crate::ask::{self, AsyncHost};
use crate::flow::Reader;
use crate::host::Host;
use crate::module::Remote;
use crate::reply::Reply;
use crate::value::Val;

/// The `uses` of this instance. Ask it in `open` and keep what it gives.
#[derive(Clone, Copy, Debug)]
pub struct Uses {
    host: Host,
}

/// A service that gives one value.
#[derive(Clone, Copy, Debug)]
pub struct Ask {
    remote: Remote,
}

impl Ask {
    /// Asks and waits for the answer. An error answer of the other module comes
    /// back as `Err`. Dropping the future cancels the ask.
    ///
    /// # Errors
    /// The other module refuses or fails, or this is not the thread of the
    /// instance: ask from inside a service.
    pub async fn ask(&self, args: Val) -> Result<Reply, Error> {
        AsyncHost::new(ask::current()?).ask(self.remote, args).await
    }
}

impl Host {
    /// The services named in `uses` of module.toml.
    #[must_use]
    pub fn uses(&self) -> Uses {
        Uses { host: *self }
    }
}

impl Uses {
    /// The service at `place` in `uses`, which gives one value.
    ///
    /// # Errors
    /// There is no such place, it may be missing and is, or it gives a flow.
    pub fn ask(&self, place: usize) -> Result<Ask, Error> {
        self.maybe_ask(place)?.ok_or_else(|| missing(place))
    }

    /// Like [`Uses::ask`], and `None` for a service with `?` that no module gives.
    ///
    /// # Errors
    /// There is no such place, or it gives a flow.
    pub fn maybe_ask(&self, place: usize) -> Result<Option<Ask>, Error> {
        let found = self.find(place, v2_abi::service_kind::CALL)?;
        Ok(found.map(|remote| Ask { remote }))
    }

    /// The flow service at `place` in `uses`.
    ///
    /// # Errors
    /// There is no such place, it may be missing and is, or it gives one value.
    pub fn reader(&self, place: usize) -> Result<Reader, Error> {
        self.maybe_reader(place)?.ok_or_else(|| missing(place))
    }

    /// Like [`Uses::reader`], and `None` for a service with `?` that no module gives.
    ///
    /// # Errors
    /// There is no such place, or it gives one value.
    pub fn maybe_reader(&self, place: usize) -> Result<Option<Reader>, Error> {
        let Some(remote) = self.find(place, v2_abi::service_kind::FLOW)? else {
            return Ok(None);
        };
        let engine = |name: &str| {
            self.host
                .find(name, "")
                .ok_or_else(|| Error::failed("no_flows", "the engine gives no flows. Update vector2api"))
        };
        Ok(Some(Reader {
            host: self.host,
            remote,
            next: engine("engine.flow_next/1")?,
            close: engine("engine.flow_close/1")?,
        }))
    }

    fn find(&self, place: usize, kind: u32) -> Result<Option<Remote>, Error> {
        let Some(found) = self.host.used(place) else {
            let message = format!("uses in module.toml has no place {place}. Add the service there.");
            return Err(Error::failed("no_use", message));
        };
        if found.target == v2_abi::NOT_FOUND {
            return Ok(None);
        }
        if found.kind != kind {
            let message = format!(
                "the service at place {place} of uses is read the wrong way: a flow needs `reader`, one value `ask`"
            );
            return Err(Error::failed("wrong_kind", message));
        }
        Ok(Some(Remote(found.target)))
    }
}

fn missing(place: usize) -> Error {
    let message = format!("the service at place {place} of uses is missing. Ask with the maybe form for a `?` use.");
    Error::failed("no_use", message)
}
