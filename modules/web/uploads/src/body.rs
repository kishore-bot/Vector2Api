//! The body of a request as it arrives, piece by piece (`engine.body/1`). The
//! client is read only when a piece is asked for.

use v2_sdk::{Ask, Error, Reply, Val};

/// The next piece of a body; `None` at its end. An error means that the body
/// cannot be read to its end.
pub(crate) trait Body {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, Error>;
}

/// The body that the engine reads, by the number the route got.
pub(crate) struct Pieces {
    pub ask: Ask,
    pub number: Option<i64>,
}

impl Body for Pieces {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, Error> {
        let Some(number) = self.number else { return Ok(None) };
        match self.ask.ask(Val::list([Val::Int(number)])).await? {
            Reply::Bytes(piece) | Reply::Value(Val::Bytes(piece)) => Ok(Some(piece)),
            Reply::Nothing => Ok(None),
            _ => Err(Error::failed("engine", "engine.body/1 gave an answer of an unknown form. Update vector2api")),
        }
    }
}
