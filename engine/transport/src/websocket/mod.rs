//! WebSocket over HTTP/1.1, for the session routes of the app. The handshake and
//! the frames are here; who may open a session is decided by the app.

mod close;
mod drive;
mod handshake;
mod open;

#[cfg(test)]
mod tests;

pub(crate) use open::{Opening, open, serve};
