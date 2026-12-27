//! The connection to the server: one for commands and one that waits in
//! XREADGROUP, so that a wait does not hold up a send.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use redis::aio::MultiplexedConnection;
use redis::streams::{
    StreamAutoClaimOptions, StreamAutoClaimReply, StreamId, StreamMaxlen, StreamReadOptions, StreamReadReply,
};
use redis::{
    AsyncCommands, AsyncConnectionConfig, Client, ConnectionAddr, IntoConnectionInfo, RedisConnectionInfo,
    RedisError, TlsCertificates,
};
use v2_brokers::{Config, Fault, Link, Outgoing, Received, headers, unique_name};

/// The longest one `receive` waits for messages.
const BLOCK: usize = 1000;
/// A message that is pending this long belongs to a member that does not finish it.
const IDLE_MS: usize = 60_000;
const CLAIM_EVERY: Duration = Duration::from_secs(10);
/// The field that holds the CloudEvent.
const DATA: &str = "data";

const NOT_CONNECTED: Fault = Fault::Down("the server does not answer. Check servers, tls and the login");

pub struct Token {
    stream: String,
    id: String,
}

pub struct RedisLink {
    commands: MultiplexedConnection,
    waiting: MultiplexedConnection,
    group: String,
    member: String,
    streams: Vec<String>,
    maxlen: Option<usize>,
    /// When messages of others were last looked for.
    claimed: Cell<Option<Instant>>,
    /// Where the next look for them goes on, for each stream.
    cursors: RefCell<Vec<String>>,
}

fn fault(error: &RedisError) -> Fault {
    let server_down = matches!(error.code(), Some("OOM" | "READONLY" | "LOADING" | "MASTERDOWN"));
    if server_down || error.is_io_error() || error.is_timeout() || error.is_connection_dropped() {
        NOT_CONNECTED
    } else {
        Fault::Refused("the server refused the command. Is the name of the stream used for another type?")
    }
}

fn client(config: &Config, server: &str) -> Option<Client> {
    let (host, port) = server.rsplit_once(':')?;
    let host = host.trim_start_matches('[').trim_end_matches(']').to_owned();
    let port = port.parse().ok()?;
    let address = if config.tls {
        ConnectionAddr::TcpTls { host, port, insecure: false, tls_params: None }
    } else {
        ConnectionAddr::Tcp(host, port)
    };
    let mut login = RedisConnectionInfo::default();
    if let (Some(user), Some(password)) = (&config.user, &config.password) {
        login = login.set_username(user).set_password(password.expose());
    }
    let info = address.into_connection_info().ok()?.set_redis_settings(login);
    match &config.ca_file {
        Some(path) if config.tls => {
            let root_cert = Some(std::fs::read(path).ok()?);
            Client::build_with_tls(info, TlsCertificates { client_tls: None, root_cert }).ok()
        }
        _ => Client::open(info).ok(),
    }
}

pub(crate) async fn connect(config: &Config) -> Result<RedisLink, Fault> {
    let timing = AsyncConnectionConfig::new()
        .set_connection_timeout(Some(Duration::from_secs(8)))
        // Longer than one blocking read.
        .set_response_timeout(Some(Duration::from_secs(5)));
    for server in &config.servers {
        let bad = Fault::Down("servers or ca_file cannot be used");
        let client = client(config, server).ok_or(bad)?;
        // The library's error text is left out: it may hold the address.
        let Ok(mut commands) = client.get_multiplexed_async_connection_with_config(&timing).await else { continue };
        let Ok(waiting) = client.get_multiplexed_async_connection_with_config(&timing).await else { continue };
        let group = config.extra("group", "vector2").to_owned();
        for stream in &config.receive {
            // From the start of the stream; a group that is there stays.
            let made: Result<(), RedisError> = commands.xgroup_create_mkstream(stream, &group, "0").await;
            if let Err(error) = made
                && error.code() != Some("BUSYGROUP")
            {
                return Err(fault(&error));
            }
        }
        return Ok(RedisLink {
            commands,
            waiting,
            group,
            member: unique_name("vector2"),
            streams: config.receive.clone(),
            maxlen: config.extra("maxlen", "").parse().ok(),
            claimed: Cell::new(None),
            cursors: RefCell::new(vec!["0-0".to_owned(); config.receive.len()]),
        });
    }
    Err(NOT_CONNECTED)
}

fn received(stream: &str, entry: StreamId) -> Received<Token> {
    let text = |name: &str| entry.get::<String>(name);
    Received {
        source: stream.to_owned(),
        // An entry without the field is found to be no CloudEvent.
        body: entry.get::<Vec<u8>>(DATA).unwrap_or_default(),
        tenant: text(headers::TENANT),
        key: text(headers::KEY),
        signature: text(headers::SIGNATURE),
        token: Token { stream: stream.to_owned(), id: entry.id },
    }
}

impl RedisLink {
    /// Takes over messages that another member left pending.
    async fn claim(&self, most: usize) -> Result<Vec<Received<Token>>, Fault> {
        let mut connection = self.commands.clone();
        let mut found = Vec::new();
        for (at, stream) in self.streams.iter().enumerate() {
            let free = most - found.len();
            if free == 0 {
                break;
            }
            let cursor = self.cursors.borrow()[at].clone();
            let options = StreamAutoClaimOptions::default().count(free);
            let reply: StreamAutoClaimReply = connection
                .xautoclaim_options(stream, &self.group, &self.member, IDLE_MS, cursor, options)
                .await
                .map_err(|error| fault(&error))?;
            self.cursors.borrow_mut()[at] = reply.next_stream_id;
            found.extend(reply.claimed.into_iter().map(|entry| received(stream, entry)));
        }
        Ok(found)
    }
}

impl Link for RedisLink {
    type Token = Token;

    async fn send(&self, message: &Outgoing<'_>) -> Result<(), Fault> {
        let mut fields: Vec<(&str, &[u8])> =
            vec![(DATA, message.body), ("content-type", message.content_type.as_bytes())];
        fields.extend(message.headers().into_iter().map(|(name, value)| (name, value.as_bytes())));
        let mut connection = self.commands.clone();
        let added: Result<String, RedisError> = match self.maxlen {
            Some(most) => {
                connection.xadd_maxlen(message.destination, StreamMaxlen::Approx(most), "*", &fields).await
            }
            None => connection.xadd(message.destination, "*", &fields).await,
        };
        added.map(drop).map_err(|error| fault(&error))
    }

    async fn receive(&self, most: usize) -> Result<Vec<Received<Token>>, Fault> {
        if self.claimed.get().is_none_or(|at| at.elapsed() >= CLAIM_EVERY) {
            self.claimed.set(Some(Instant::now()));
            let found = self.claim(most).await?;
            if !found.is_empty() {
                return Ok(found);
            }
        }
        // COUNT is for each stream.
        let each = (most / self.streams.len().max(1)).max(1);
        let options = StreamReadOptions::default().group(&self.group, &self.member).count(each).block(BLOCK);
        let new = vec![">"; self.streams.len()];
        let mut connection = self.waiting.clone();
        let reply: Option<StreamReadReply> = connection
            .xread_options(&self.streams, &new, &options)
            .await
            .map_err(|error| fault(&error))?;
        let keys = reply.map(|reply| reply.keys).unwrap_or_default();
        Ok(keys
            .into_iter()
            .flat_map(|key| {
                let stream = key.key;
                key.ids.into_iter().map(move |entry| received(&stream, entry))
            })
            .collect())
    }

    /// A poison one is acknowledged too: it stays in the stream, not in the group.
    async fn ack(&self, token: Token, _poison: bool) -> Result<(), Fault> {
        let mut connection = self.commands.clone();
        let done: Result<usize, RedisError> = connection.xack(token.stream, &self.group, &[token.id]).await;
        done.map(drop).map_err(|error| fault(&error))
    }

    /// Left pending: a member claims them again after a minute.
    async fn later(&self, _tokens: Vec<Token>) -> Result<(), Fault> {
        Ok(())
    }

    /// The member is not removed from the group: XGROUP DELCONSUMER drops what
    /// is pending under it, also what a read that was cut off had just got.
    async fn close(self) {}
}
