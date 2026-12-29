//! The connection to the server, on `async-nats`.

use std::time::Duration;

use async_nats::jetstream::consumer::pull::Batch;
use async_nats::jetstream::consumer::{AckPolicy, PullConsumer, pull};
use async_nats::jetstream::context::PublishErrorKind;
use async_nats::jetstream::{self, AckKind, Context, Message};
use async_nats::{Client, ConnectOptions, HeaderMap, ServerAddr, connection::State};
use futures_util::StreamExt;
use v2_brokers::{Config, Fault, Link, Outgoing, Received, headers};

/// How long the server waits for an ack before it gives a message again.
const ACK_WAIT: Duration = Duration::from_secs(60);
/// The longest one `receive` waits for messages.
const EXPIRES: Duration = Duration::from_secs(1);
const LATER: Duration = Duration::from_secs(5);

const NOT_CONNECTED: Fault = Fault::Down("the server is not connected. Check servers, tls and the login");
const NO_CONSUMER: Fault = Fault::Down("the stream or consumer cannot be used. Check stream and receive");

pub struct NatsLink {
    client: Client,
    jetstream: Context,
    consumer: Option<PullConsumer>,
}

pub(crate) async fn connect(config: &Config) -> Result<NatsLink, Fault> {
    let mut options = ConnectOptions::new()
        .name("vector2")
        .require_tls(config.tls)
        .connection_timeout(Duration::from_secs(10));
    if let Some(path) = &config.ca_file {
        options = options.add_root_certificates(path.clone());
    }
    if let (Some(user), Some(password)) = (&config.user, &config.password) {
        options = options.user_and_password(user.clone(), password.expose().to_owned());
    }
    let scheme = if config.tls { "tls" } else { "nats" };
    let servers = config
        .servers
        .iter()
        .map(|server| format!("{scheme}://{server}").parse::<ServerAddr>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Fault::Down("servers holds a text that is not host:port"))?;
    // The library's error text is left out: it may name the address and login.
    let client = options.connect(servers).await.map_err(|_| NOT_CONNECTED)?;
    let jetstream = jetstream::new(client.clone());
    let consumer = if config.receive.is_empty() { None } else { Some(consumer(&jetstream, config).await?) };
    Ok(NatsLink { client, jetstream, consumer })
}

async fn consumer(jetstream: &Context, config: &Config) -> Result<PullConsumer, Fault> {
    let durable = config.extra("consumer", "vector2").to_owned();
    let wanted = pull::Config {
        durable_name: Some(durable),
        filter_subjects: config.receive.clone(),
        ack_policy: AckPolicy::Explicit,
        ack_wait: ACK_WAIT,
        // Over all processes that read with this name.
        max_ack_pending: (config.max_open * 8) as i64,
        ..pull::Config::default()
    };
    let stream = jetstream.get_stream(config.extra("stream", "")).await.map_err(|_| NO_CONSUMER)?;
    // Made, or updated to the settings of now.
    stream.create_consumer(wanted).await.map_err(|_| NO_CONSUMER)
}

impl NatsLink {
    fn connected(&self) -> Result<(), Fault> {
        if self.client.connection_state() == State::Connected { Ok(()) } else { Err(NOT_CONNECTED) }
    }
}

async fn collect(mut batch: Batch) -> Result<Vec<Received<Message>>, Fault> {
    let mut found = Vec::new();
    while let Some(next) = batch.next().await {
        // What came before an error is still handled.
        let message = match next {
            Ok(message) => message,
            Err(_) if !found.is_empty() => break,
            Err(_) => return Err(NO_CONSUMER),
        };
        let header = |name: &str| message.headers.as_ref().and_then(|all| all.get(name)).map(|v| v.to_string());
        found.push(Received {
            source: message.subject.to_string(),
            body: message.payload.to_vec(),
            tenant: header(headers::TENANT),
            key: header(headers::KEY),
            signature: header(headers::SIGNATURE),
            token: message,
        });
    }
    Ok(found)
}

impl Link for NatsLink {
    type Token = Message;

    async fn send(&self, message: &Outgoing<'_>) -> Result<(), Fault> {
        self.connected()?;
        if message.body.len() > self.client.server_info().max_payload {
            return Err(Fault::Invalid("the event is larger than max_payload of the server"));
        }
        let mut head = HeaderMap::new();
        // The server drops a second copy of one id inside its window.
        head.insert("Nats-Msg-Id", message.id);
        head.insert("content-type", message.content_type);
        for (name, value) in message.headers() {
            if value.contains(['\r', '\n']) {
                return Err(Fault::Invalid("a tenant or key with a line break cannot be a header"));
            }
            head.insert(name, value);
        }
        let subject = message.destination.to_owned();
        let fault = |kind: PublishErrorKind| match kind {
            PublishErrorKind::TimedOut | PublishErrorKind::BrokenPipe => {
                Fault::Down("the server did not confirm the message")
            }
            _ => Fault::Refused("the server refused the message. Is there a stream for the subject?"),
        };
        let receipt = self.jetstream.publish_with_headers(subject, head, message.body.to_vec().into()).await;
        // The second wait is for the receipt of the stream.
        receipt.map_err(|error| fault(error.kind()))?.await.map(drop).map_err(|error| fault(error.kind()))
    }

    async fn receive(&self, most: usize) -> Result<Vec<Received<Message>>, Fault> {
        self.connected()?;
        let Some(consumer) = &self.consumer else { return Ok(Vec::new()) };
        // `fetch` takes what is there and does not wait.
        let ready = consumer.fetch().max_messages(most).messages().await.map_err(|_| NO_CONSUMER)?;
        let found = collect(ready).await?;
        if !found.is_empty() {
            return Ok(found);
        }
        // `batch` waits for the first one, up to `EXPIRES`.
        let waiting = consumer.batch().max_messages(1).expires(EXPIRES).messages().await;
        collect(waiting.map_err(|_| NO_CONSUMER)?).await
    }

    async fn ack(&self, token: Message, poison: bool) -> Result<(), Fault> {
        let kind = if poison { AckKind::Term } else { AckKind::Ack };
        token.ack_with(kind).await.map_err(|_| NOT_CONNECTED)
    }

    async fn later(&self, tokens: Vec<Message>) -> Result<(), Fault> {
        for token in tokens {
            token.ack_with(AckKind::Nak(Some(LATER))).await.map_err(|_| NOT_CONNECTED)?;
        }
        Ok(())
    }

    async fn close(self) {
        // Acks that wait in the buffer reach the server.
        let _ = self.client.flush().await;
    }
}
