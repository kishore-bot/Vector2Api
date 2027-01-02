//! WebSocket over HTTP/1.1, for the session routes of the app. The handshake and
//! the frames are here; the session itself is in `live`.

mod handshake;
mod open;
mod token;
mod wire;

#[cfg(test)]
mod tests;

pub(crate) use handshake::has_token;
pub(crate) use open::{open, serve};
