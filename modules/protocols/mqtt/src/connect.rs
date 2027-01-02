//! The connection to the broker, on `rumqttc-v5-next`: TLS unless `tls = false`,
//! acknowledgements by hand, and a session that the broker keeps.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use rumqttc::{
    AckMode, AsyncClient, Event, EventLoop, Incoming, MqttOptions, PersistedAckMode, PersistedSession, SessionStore,
    SessionStoreError, SessionStoreKey, Transport,
};
use v2_brokers::{Config, Fault};

use crate::identity;
use crate::link::MqttLink;

const NOT_CONNECTED: Fault = Fault::Down("the broker is not connected. Check servers, tls and the login");
const KEEP_ALIVE: u16 = 30;
const EACH: Duration = Duration::from_secs(5);
/// Larger messages are not delivered by the broker: the most data of an event
/// and room for the rest.
const MOST_PACKET: u32 = 96 * 1024;

type Stored<'a, T> = Pin<Box<dyn Future<Output = Result<T, SessionStoreError>> + Send + 'a>>;

/// The library refuses a session that the broker kept unless it has one itself,
/// and then refuses to send or subscribe. What must survive is elsewhere: the
/// broker keeps what was not acknowledged, and unsent events stay in the
/// database. So the session of the client is empty, which this store says.
#[derive(Debug)]
struct Empty {
    expiry: u32,
}

impl SessionStore for Empty {
    fn load<'a>(&'a self, key: &'a SessionStoreKey) -> Stored<'a, Option<PersistedSession>> {
        let session = PersistedSession {
            format_version: 1,
            client_id: key.client_id().to_owned(),
            clean_start: false,
            session_expiry_interval: Some(self.expiry),
            outgoing_inflight_upper_limit: None,
            ack_mode: PersistedAckMode::Manual,
            last_pkid: 0,
            last_puback: 0,
            replay: Vec::new(),
            incoming_qos2: Vec::new(),
        };
        Box::pin(async move { Ok(Some(session)) })
    }

    fn save<'a>(&'a self, _: &'a SessionStoreKey, _: &'a PersistedSession) -> Stored<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn clear<'a>(&'a self, _: &'a SessionStoreKey) -> Stored<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn address(server: &str) -> Option<(&str, u16)> {
    let (host, port) = server.rsplit_once(':')?;
    Some((host.trim_start_matches('[').trim_end_matches(']'), port.parse().ok()?))
}

fn transport(config: &Config) -> Result<Transport, Fault> {
    if !config.tls {
        return Ok(Transport::tcp());
    }
    match &config.ca_file {
        Some(path) => {
            let ca = std::fs::read(path).map_err(|_| Fault::Down("ca_file cannot be read"))?;
            Ok(Transport::tls(ca, None, None))
        }
        None => Transport::try_tls_with_default_config()
            .map_err(|_| Fault::Down("the certificates of the system cannot be read. Set ca_file")),
    }
}

/// With the largest packet that the broker takes.
async fn one(config: &Config, host: &str, port: u16) -> Result<(AsyncClient, EventLoop, Option<u32>), Fault> {
    let expiry: u32 = config.extra("session_expiry", "86400").parse().unwrap_or(86_400);
    let most = config.max_open as u16;
    let id = identity::client_id(&config.folder, &config.reader("client_id"));
    let mut options = MqttOptions::new(id, (host.to_owned(), port));
    options.set_keep_alive(KEEP_ALIVE);
    options.set_clean_start(false);
    options.set_session_expiry_interval(Some(expiry));
    // The broker sends no more than this before an acknowledgement.
    options.set_receive_maximum(Some(most));
    options.set_max_packet_size(Some(MOST_PACKET));
    options.set_ack_mode(AckMode::Manual);
    options.set_connect_timeout(EACH);
    options.set_session_store(Empty { expiry });
    options.set_transport(transport(config)?);
    if let (Some(user), Some(password)) = (&config.user, &config.password) {
        options.set_credentials(user.clone(), password.expose().to_owned());
    }
    // The library's error text is left out: it may name the address and login.
    let (client, mut events) = AsyncClient::builder(options)
        .capacity(config.max_open * 2 + 16)
        .try_build()
        .map_err(|_| Fault::Down("these settings make no connection. Check servers and client_id"))?;
    loop {
        match events.poll().await {
            Ok(Event::Incoming(Incoming::ConnAck(ack))) => {
                let most = ack.properties.and_then(|properties| properties.max_packet_size);
                return Ok((client, events, most));
            }
            Ok(_) => {}
            Err(_) => return Err(NOT_CONNECTED),
        }
    }
}

/// The first of `servers` that answers.
pub(crate) async fn connect(config: &Config) -> Result<MqttLink, Fault> {
    let mut last = Fault::Down("servers holds a text that is not host:port");
    for server in &config.servers {
        let Some((host, port)) = address(server) else { continue };
        match one(config, host, port).await {
            Ok((client, events, largest)) => return Ok(MqttLink::new(client, events, largest, config)),
            Err(fault) => last = fault,
        }
    }
    Err(last)
}
