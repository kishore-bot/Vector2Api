//! `graphql.session/1`: one socket of `graphql-transport-ws`. It runs as long as
//! the socket and answers with the close code. The arguments are those of a
//! session: `[path values, headers, asker or NULL, session, protocol]`.
//!
//! One future does it all: it reads the client, and beside that it runs the
//! operations. A slow client holds the handlers, as nothing is queued here.

mod book;
mod message;
mod operation;
#[cfg(test)]
mod tests;

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{AbortHandle, Abortable, Either, select};
use futures_util::stream::{FuturesUnordered, StreamExt};
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use self::book::{Act, Book};
use self::operation::{Done, Last};
use crate::state::{Ready, State};

/// The path of the socket. The HTTP path is the setting `[graphql] path`.
pub(crate) const PATH: &str = "/graphql/ws";

/// Close codes. A module may close with 1000 or 3000 to 4999 only.
const NORMAL: u16 = 1000;
const BAD_MESSAGE: u16 = 4400;
const FORBIDDEN: u16 = 4403;
const INIT_TIMEOUT: u16 = 4408;
const INTERNAL: u16 = 4500;

/// The engine sends no close reason for a module, so this goes before the close.
const TOKEN_IN_INIT: &str = "a token in connection_init is not taken. Open the socket with \
    new WebSocket(url, [\"graphql-transport-ws\", \"bearer.TOKEN\"]), or with the header Authorization";

/// One socket: what its operations work with.
struct Link<'a> {
    state: &'a State,
    ready: &'a Arc<Ready>,
    session: i64,
    /// The handle of the caller for the engine. NULL without one. Never logged.
    handle: Val,
}

/// Why a message was not sent.
enum Unsent {
    /// Larger than `[limits] session_send_bytes`. The socket stays.
    TooLarge,
    /// The socket is over.
    Gone,
}

impl Link<'_> {
    /// Waits while the client is slow.
    async fn send(&self, text: Vec<u8>) -> Result<(), Unsent> {
        let args = Val::list([Val::Int(self.session), Val::Bool(true), Val::from(text)]);
        match self.state.send.ask(args).await {
            Ok(_) => Ok(()),
            Err(error) if error.code() == "E_TOO_LARGE" => Err(Unsent::TooLarge),
            Err(_) => Err(Unsent::Gone),
        }
    }

    /// The last messages of an operation. An error means the socket is over.
    async fn finish(&self, id: &str, last: Last) -> Result<(), Unsent> {
        let sent = match last {
            Last::Result(body) => match self.send(message::next(id, &body)).await {
                Ok(()) => self.send(message::complete(id)).await,
                Err(unsent) => Err(unsent),
            },
            Last::Complete => self.send(message::complete(id)).await,
            Last::Error(errors) => self.send(message::error(id, &errors)).await,
            Last::Gone => Err(Unsent::Gone),
        };
        match sent {
            Err(Unsent::TooLarge) => self.send(message::error(id, &operation::too_large_to_send())).await,
            other => other,
        }
    }
}

/// The next message of the client. Never dropped while it waits: a message that
/// was taken would be lost.
async fn read(state: &State, session: i64) -> Result<Reply, Error> {
    state.next.ask(Val::list([Val::Int(session)])).await
}

enum Happened {
    Read(Result<Reply, Error>),
    Done(Done),
    Stopped,
}

/// Runs the socket and gives the close code. Leaving drops every operation, which
/// ends its handler.
async fn serve(link: &Link<'_>) -> u16 {
    let config = &link.state.config;
    let mut book: Book<AbortHandle> = Book::new(config.max_subscriptions);
    let mut running = FuturesUnordered::new();
    let mut reading = pin!(read(link.state, link.session));
    let mut late = pin!(tokio::time::sleep(Duration::from_secs(config.init_timeout)));
    loop {
        let happened = if !book.acked() {
            match select(reading.as_mut(), late.as_mut()).await {
                Either::Left((read, _)) => Happened::Read(read),
                Either::Right(_) => return INIT_TIMEOUT,
            }
        } else if running.is_empty() {
            Happened::Read(reading.as_mut().await)
        } else {
            // The operations first, so one that was stopped is dropped at once.
            match select(running.next(), reading.as_mut()).await {
                Either::Left((Some(Ok(done)), _)) => Happened::Done(done),
                Either::Left(_) => Happened::Stopped,
                Either::Right((read, _)) => Happened::Read(read),
            }
        };
        let read_now = match happened {
            Happened::Stopped => continue,
            Happened::Done(Done { id, seq, last }) => {
                // The id is free before the client hears that it is.
                if book.done(&id, seq) && link.finish(&id, last).await.is_err() {
                    return NORMAL;
                }
                continue;
            }
            Happened::Read(read_now) => read_now,
        };
        // NULL or an error: the client left, or the app stops.
        let Ok(Reply::Value(Val::List(items))) = read_now else { return NORMAL };
        reading.set(read(link.state, link.session));
        let Ok([Val::Bool(true), Val::Bytes(body)]) = <[Val; 2]>::try_from(items) else { return BAD_MESSAGE };
        if body.len() > config.max_message {
            return BAD_MESSAGE;
        }
        let Some(incoming) = message::parse(&body) else { return BAD_MESSAGE };
        let answer = match book.on(incoming) {
            Act::Nothing => continue,
            Act::Ack => message::ack(),
            Act::Pong => message::pong(None),
            Act::Close(code) => return code,
            Act::RefuseToken => {
                let _ = link.send(message::pong(Some(TOKEN_IN_INIT))).await;
                return FORBIDDEN;
            }
            Act::Full(id) => message::error(&id, &operation::full(config.max_subscriptions)),
            Act::Stop(handle) => {
                handle.abort();
                continue;
            }
            Act::Start { id, seq, payload } => {
                let (handle, registration) = AbortHandle::new_pair();
                book.hold(&id, handle);
                running.push(Abortable::new(operation::run(link, id, seq, payload), registration));
                continue;
            }
        };
        if matches!(link.send(answer).await, Err(Unsent::Gone)) {
            return NORMAL;
        }
    }
}

fn handle_of(args: &Args<'_>) -> Result<Val, Error> {
    match args.is_null(2) {
        true => Ok(Val::Null),
        false => Ok(Val::Int(args.list(2)?.int(0)?)),
    }
}

/// `graphql.session/1`.
pub(crate) fn session(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let args = call.args()?;
        let (handle, session) = (handle_of(&args)?, args.int(3)?);
        let code = match state.ready.get() {
            Some(Ok(ready)) => serve(&Link { state, ready, session, handle }).await,
            _ => INTERNAL,
        };
        Ok(Reply::Value(Val::Int(i64::from(code))))
    })
}
