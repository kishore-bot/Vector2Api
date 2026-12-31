//! The connection to the broker: one channel that publishes with confirms and one
//! that consumes.

use std::cell::Cell;
use std::future::ready;
use std::time::Duration;

use futures_util::stream::{self, LocalBoxStream, SelectAll};
use futures_util::{FutureExt, Stream, StreamExt};
use lapin::message::Delivery;
use lapin::options::{
    BasicAckOptions, BasicConsumeOptions, BasicNackOptions, BasicPublishOptions, BasicQosOptions,
    BasicRejectOptions, ConfirmSelectOptions, QueueDeclareOptions,
};
use lapin::tcp::OwnedTLSConfig;
use lapin::types::{AMQPValue, FieldTable, ShortString};
use lapin::uri::{AMQPAuthority, AMQPScheme, AMQPUri, AMQPUserInfo};
use lapin::{BasicProperties, Channel, Confirmation, Connection, ConnectionProperties};
use tokio::sync::Mutex;
use tokio::time::timeout;
use v2_brokers::{Config, Fault, Link, Outgoing, Received, headers};

/// The longest one `receive` waits for a first message.
const WAIT: Duration = Duration::from_secs(1);
/// Kept on disk by the broker.
const PERSISTENT: u8 = 2;

const NOT_CONNECTED: Fault = Fault::Down("the broker does not answer. Check servers, tls, vhost and the login");
const CHANNEL: Fault = Fault::Down("the channel was closed. Check exchange and the queues of receive");

/// Each message with the queue it came from. `None`: the consumer of that queue
/// has ended, as when the broker cancelled it.
type Watched<T> = (String, Option<T>);
type Queues = SelectAll<LocalBoxStream<'static, Watched<Result<Delivery, lapin::Error>>>>;

/// One consumer of `queue`, which says when it ends: [`SelectAll`] alone drops
/// an ended one without a word.
fn watched<S>(queue: String, consumer: S) -> LocalBoxStream<'static, Watched<S::Item>>
where
    S: Stream + 'static,
{
    let ended = (queue.clone(), None);
    consumer.map(move |item| (queue.clone(), Some(item))).chain(stream::once(ready(ended))).boxed_local()
}

/// What is there now: at most `most` items, after a wait for the first. `lost`
/// is set when a consumer ended or failed; what came before it is still given.
async fn gather<T, E>(
    queues: &mut SelectAll<LocalBoxStream<'static, Watched<Result<T, E>>>>,
    most: usize,
    lost: &Cell<bool>,
) -> Result<Vec<(String, T)>, Fault> {
    if lost.get() {
        return Err(CHANNEL);
    }
    let mut found = Vec::new();
    let Ok(first) = timeout(WAIT, queues.next()).await else { return Ok(found) };
    let mut next = first;
    loop {
        match next {
            Some((source, Some(Ok(item)))) => found.push((source, item)),
            _ => {
                lost.set(true);
                break;
            }
        }
        if found.len() >= most {
            break;
        }
        // Only what is there already.
        match queues.next().now_or_never() {
            Some(more) => next = more,
            None => break,
        }
    }
    if found.is_empty() && lost.get() { Err(CHANNEL) } else { Ok(found) }
}

pub struct RabbitLink {
    connection: Connection,
    publishing: Channel,
    consuming: Channel,
    exchange: String,
    queues: Mutex<Queues>,
    /// A consumer is gone: nothing more is received, so the connection is made again.
    lost: Cell<bool>,
}

/// Host and port of `host:port`.
pub(crate) fn address(server: &str) -> Option<(String, u16)> {
    let (host, port) = server.rsplit_once(':')?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    (!host.is_empty()).then_some((host.to_owned(), port.parse().ok()?))
}

async fn open(config: &Config) -> Result<Connection, Fault> {
    let bad = Fault::Down("ca_file cannot be read");
    let tls = match &config.ca_file {
        Some(path) => {
            let cert_chain = Some(std::fs::read_to_string(path).map_err(|_| bad)?);
            OwnedTLSConfig { identity: None, cert_chain }
        }
        None => OwnedTLSConfig::default(),
    };
    let userinfo = match (&config.user, &config.password) {
        (Some(username), Some(password)) => {
            AMQPUserInfo { username: username.clone(), password: password.expose().to_owned() }
        }
        _ => AMQPUserInfo::default(),
    };
    // The servers of one cluster, in the order of the settings.
    for server in &config.servers {
        let Some((host, port)) = address(server) else { continue };
        let uri = AMQPUri {
            scheme: if config.tls { AMQPScheme::AMQPS } else { AMQPScheme::AMQP },
            authority: AMQPAuthority { userinfo: userinfo.clone(), host, port },
            vhost: config.extra("vhost", "/").to_owned(),
            query: Default::default(),
        };
        let runtime = lapin::runtime::default_runtime().map_err(|_| NOT_CONNECTED)?;
        let properties = ConnectionProperties::default();
        // The library's error text is left out: it may hold the address and login.
        let tried = Connection::connect_uri_with_config(uri, properties, tls.clone(), runtime);
        if let Ok(Ok(connection)) = timeout(Duration::from_secs(8), tried).await {
            return Ok(connection);
        }
    }
    Err(NOT_CONNECTED)
}

pub(crate) async fn connect(config: &Config) -> Result<RabbitLink, Fault> {
    let connection = open(config).await?;
    let publishing = connection.create_channel().await.map_err(|_| CHANNEL)?;
    publishing.confirm_select(ConfirmSelectOptions::default()).await.map_err(|_| CHANNEL)?;
    let consuming = connection.create_channel().await.map_err(|_| CHANNEL)?;
    let mut queues = Queues::new();
    if !config.receive.is_empty() {
        let most = u16::try_from(config.max_open).unwrap_or(u16::MAX);
        consuming.basic_qos(most, BasicQosOptions::default()).await.map_err(|_| CHANNEL)?;
    }
    for queue in &config.receive {
        let durable = QueueDeclareOptions { durable: true, ..QueueDeclareOptions::default() };
        let name = ShortString::from(queue.as_str());
        consuming.queue_declare(name.clone(), durable, FieldTable::default()).await.map_err(|_| CHANNEL)?;
        let consumer = consuming
            .basic_consume(name, "".into(), BasicConsumeOptions::default(), FieldTable::default())
            .await
            .map_err(|_| CHANNEL)?;
        queues.push(watched(queue.clone(), consumer));
    }
    let exchange = config.extra("exchange", "").to_owned();
    let lost = Cell::new(false);
    Ok(RabbitLink { connection, publishing, consuming, exchange, queues: Mutex::new(queues), lost })
}

fn received(source: String, delivery: Delivery) -> Received<Delivery> {
    let header = |name: &str| {
        let found = delivery.properties.headers().as_ref()?.inner().get(name)?;
        match found {
            AMQPValue::LongString(text) => String::from_utf8(text.as_bytes().to_vec()).ok(),
            _ => None,
        }
    };
    Received {
        source,
        tenant: header(headers::TENANT),
        key: header(headers::KEY),
        signature: header(headers::SIGNATURE),
        body: delivery.data.clone(),
        token: delivery,
    }
}

impl Link for RabbitLink {
    type Token = Delivery;

    async fn send(&self, message: &Outgoing<'_>) -> Result<(), Fault> {
        let mut head = FieldTable::default();
        for (name, value) in message.headers() {
            head.insert(name.into(), AMQPValue::LongString(value.into()));
        }
        let properties = BasicProperties::default()
            .with_delivery_mode(PERSISTENT)
            .with_message_id(message.id.into())
            .with_content_type(message.content_type.into())
            .with_headers(head);
        // Without `mandatory` a message that no queue takes is still confirmed.
        let options = BasicPublishOptions { mandatory: true, ..BasicPublishOptions::default() };
        let exchange = self.exchange.as_str().into();
        let key = message.destination.into();
        let confirm = self.publishing.basic_publish(exchange, key, options, message.body, properties).await;
        match confirm.map_err(|_| CHANNEL)?.await.map_err(|_| CHANNEL)? {
            Confirmation::Ack(None) => Ok(()),
            Confirmation::Ack(Some(_)) => Err(Fault::Refused("no queue takes this routing key. Bind one")),
            _ => Err(Fault::Refused("the broker did not accept the message")),
        }
    }

    async fn receive(&self, most: usize) -> Result<Vec<Received<Delivery>>, Fault> {
        if !self.connection.status().connected() || !self.consuming.status().connected() {
            return Err(NOT_CONNECTED);
        }
        let mut queues = self.queues.lock().await;
        let found = gather(&mut queues, most, &self.lost).await?;
        Ok(found.into_iter().map(|(source, delivery)| received(source, delivery)).collect())
    }

    async fn ack(&self, token: Delivery, poison: bool) -> Result<(), Fault> {
        // A rejected one goes to the dead-letter exchange of the queue, if it has one.
        let done = if poison {
            token.acker.reject(BasicRejectOptions { requeue: false }).await
        } else {
            token.acker.ack(BasicAckOptions::default()).await
        };
        done.map(drop).map_err(|_| CHANNEL)
    }

    async fn later(&self, tokens: Vec<Delivery>) -> Result<(), Fault> {
        for token in tokens {
            let again = BasicNackOptions { requeue: true, ..BasicNackOptions::default() };
            token.acker.nack(again).await.map_err(|_| CHANNEL)?;
        }
        Ok(())
    }

    async fn close(self) {
        let _ = self.connection.close(200, "the app stops".into()).await;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use futures_util::stream;

    use super::{SelectAll, gather, watched};

    #[tokio::test]
    async fn a_consumer_that_ends_is_noticed_beside_one_that_goes_on() {
        let mut queues = SelectAll::new();
        // The broker cancelled this one after a message; the other one is quiet.
        queues.push(watched("gone".to_owned(), stream::iter([Ok::<_, ()>(1)])));
        queues.push(watched("quiet".to_owned(), stream::pending::<Result<i32, ()>>()));
        let lost = Cell::new(false);
        let found = gather(&mut queues, 10, &lost).await.expect("what came first");
        assert_eq!(found, [("gone".to_owned(), 1)]);
        assert!(gather(&mut queues, 10, &lost).await.is_err());
    }
}
