//! The connection to the cluster: one producer and, with `receive`, one consumer.
//! librdkafka runs threads of its own; calls that block go to the blocking pool, so
//! the thread of the module never waits for the cluster.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;
use rdkafka::config::ClientConfig;
use rdkafka::consumer::{CommitMode, Consumer, StreamConsumer};
use rdkafka::error::{KafkaError, RDKafkaErrorCode as Code};
use rdkafka::message::{BorrowedMessage, Header, Headers, Message, OwnedHeaders};
use rdkafka::producer::{FutureProducer, FutureRecord, Producer};
use rdkafka::util::Timeout;
use rdkafka::{Offset, TopicPartitionList};
use v2_brokers::{Config, Fault, Link, Outgoing, Received, headers};

/// The longest one `receive` waits for the first record.
const WAIT: Duration = Duration::from_secs(1);
/// The longest wait for one answer of the cluster outside of sending.
const ASK: Duration = Duration::from_secs(5);

const NOT_CONNECTED: Fault = Fault::Down("the cluster does not answer. Check servers, tls and the login");
const NO_TOPIC: Fault = Fault::Refused("the topic is not there. Make it, or change send");
const REFUSED: Fault = Fault::Refused("the cluster refused the record. Check the topic, its limits and the rights");

/// Where a record stands in its partition.
pub struct Token {
    topic: Arc<str>,
    partition: i32,
    offset: i64,
}

pub struct KafkaLink {
    producer: FutureProducer,
    consumer: Option<Arc<StreamConsumer>>,
    /// How long one record may take.
    limit: Duration,
    /// The next offset of each partition that is not committed yet.
    done: RefCell<HashMap<(Arc<str>, i32), i64>>,
}

/// The settings that the producer and the consumer share.
fn common(config: &Config) -> ClientConfig {
    let mut made = ClientConfig::new();
    made.set("bootstrap.servers", config.servers.join(",")).set("client.id", "vector2");
    let login = config.user.as_ref().zip(config.password.as_ref());
    let protocol = match (config.tls, login.is_some()) {
        (true, true) => "sasl_ssl",
        (true, false) => "ssl",
        (false, true) => "sasl_plaintext",
        (false, false) => "plaintext",
    };
    made.set("security.protocol", protocol);
    if config.tls {
        // `probe` looks for the certificates of the system: the OpenSSL that is
        // linked in does not know where they are.
        let place = config.ca_file.as_ref().map_or_else(|| "probe".into(), |path| path.to_string_lossy());
        made.set("ssl.ca.location", place).set("ssl.endpoint.identification.algorithm", "https");
    }
    if let Some((user, password)) = login {
        made.set("sasl.mechanisms", config.extra("sasl", "plain").to_ascii_uppercase())
            .set("sasl.username", user)
            .set("sasl.password", password.expose());
    }
    made
}

fn for_producer(config: &Config) -> ClientConfig {
    let mut made = common(config);
    // Less than `send_timeout`, so that the library says what failed.
    let limit = Duration::from_secs(config.send_timeout.saturating_sub(1));
    made.set("message.timeout.ms", limit.as_millis().to_string())
        // `acks=all`, and a record that is sent again is not stored twice.
        .set("enable.idempotence", "true")
        // Without this a topic that is missing looks like a cluster that is down.
        .set("topic.metadata.propagation.max.ms", "1000")
        .set("linger.ms", "2");
    made
}

fn for_consumer(config: &Config) -> ClientConfig {
    let mut made = common(config);
    made.set("group.id", config.extra("group", "vector2"))
        .set("enable.auto.commit", "false")
        .set("auto.offset.reset", "earliest")
        // What the library reads ahead, in memory.
        .set("queued.max.messages.kbytes", "16384");
    made
}

/// Runs a call that waits for the cluster outside of the module's thread.
async fn blocking<T: Send + 'static>(call: impl FnOnce() -> Result<T, KafkaError> + Send + 'static) -> Result<T, Fault> {
    // The library's error text is left out: it may name an address or a login.
    tokio::task::spawn_blocking(call).await.map_err(|_| NOT_CONNECTED)?.map_err(|_| NOT_CONNECTED)
}

pub(crate) async fn connect(config: &Config) -> Result<KafkaLink, Fault> {
    let producer: FutureProducer = for_producer(config).create().map_err(|_| NOT_CONNECTED)?;
    // A client is made without a connection, so the cluster is asked once.
    let asked = producer.clone();
    blocking(move || asked.client().fetch_metadata(None, ASK).map(drop)).await?;
    let consumer = if config.receive.is_empty() {
        None
    } else {
        let consumer: StreamConsumer = for_consumer(config).create().map_err(|_| NOT_CONNECTED)?;
        let topics: Vec<&str> = config.receive.iter().map(String::as_str).collect();
        consumer.subscribe(&topics).map_err(|_| NOT_CONNECTED)?;
        Some(Arc::new(consumer))
    };
    Ok(KafkaLink { producer, consumer, limit: Duration::from_secs(config.send_timeout), done: RefCell::default() })
}

/// What a code says about one record. Only what surely is the cluster or the way
/// to it is `Down`, which uses no try: anything unknown counts, so that no record
/// is tried for ever.
fn fault_of(code: Code) -> Fault {
    match code {
        Code::UnknownTopic | Code::UnknownPartition | Code::UnknownTopicOrPartition => NO_TOPIC,
        Code::MessageTimedOut
        | Code::OperationTimedOut
        | Code::RequestTimedOut
        | Code::BrokerTransportFailure
        | Code::AllBrokersDown
        | Code::Resolve
        | Code::QueueFull
        | Code::Authentication
        | Code::SaslAuthenticationFailed
        | Code::BrokerNotAvailable
        | Code::LeaderNotAvailable
        | Code::NotLeaderForPartition
        | Code::NetworkException
        | Code::NotEnoughReplicas
        | Code::NotEnoughReplicasAfterAppend => NOT_CONNECTED,
        _ => REFUSED,
    }
}

fn received(message: &BorrowedMessage<'_>) -> Received<Token> {
    let header = |name: &str| {
        let found = message.headers()?.iter().find(|header| header.key == name)?.value?;
        std::str::from_utf8(found).ok().map(str::to_owned)
    };
    Received {
        source: message.topic().to_owned(),
        tenant: header(headers::TENANT),
        key: header(headers::KEY),
        signature: header(headers::SIGNATURE),
        // A record without a value is found to be no CloudEvent.
        body: message.payload().map(<[u8]>::to_vec).unwrap_or_default(),
        token: Token { topic: message.topic().into(), partition: message.partition(), offset: message.offset() },
    }
}

impl Link for KafkaLink {
    type Token = Token;

    async fn send(&self, message: &Outgoing<'_>) -> Result<(), Fault> {
        let mut carried =
            OwnedHeaders::new().insert(Header { key: "content-type", value: Some(message.content_type) });
        for (name, value) in message.headers() {
            carried = carried.insert(Header { key: name, value: Some(value) });
        }
        // One key of one tenant goes to one partition, so it stays in order.
        let key = format!("{}\0{}", message.tenant, message.key);
        let mut record = FutureRecord::to(message.destination).payload(message.body).headers(carried);
        if !message.key.is_empty() {
            record = record.key(&key);
        }
        match self.producer.send(record, Timeout::After(self.limit)).await {
            Ok(_) => Ok(()),
            Err((error, _)) => Err(error.rdkafka_error_code().map_or(REFUSED, fault_of)),
        }
    }

    async fn receive(&self, most: usize) -> Result<Vec<Received<Token>>, Fault> {
        let Some(consumer) = &self.consumer else { return Ok(Vec::new()) };
        // The only wait is for the first one, so a dropped call loses nothing.
        let Ok(first) = tokio::time::timeout(WAIT, consumer.recv()).await else { return Ok(Vec::new()) };
        let mut found = vec![received(&first.map_err(|_| NOT_CONNECTED)?)];
        while found.len() < most {
            match consumer.recv().now_or_never() {
                Some(Ok(message)) => found.push(received(&message)),
                // An error comes again at the next call; these are stored first.
                Some(Err(_)) | None => break,
            }
        }
        Ok(found)
    }

    /// Recorded here and committed by `flush`. A poison record is passed too.
    async fn ack(&self, token: Token, _poison: bool) -> Result<(), Fault> {
        self.done.borrow_mut().insert((token.topic, token.partition), token.offset + 1);
        Ok(())
    }

    fn lane(&self, token: &Token) -> Option<(Arc<str>, i32)> {
        Some((Arc::clone(&token.topic), token.partition))
    }

    /// Each partition goes back to its first record that was not stored.
    async fn later(&self, tokens: Vec<Token>) -> Result<(), Fault> {
        let Some(consumer) = self.consumer.clone() else { return Ok(()) };
        let mut first: HashMap<(Arc<str>, i32), i64> = HashMap::new();
        for token in tokens {
            let at = first.entry((token.topic, token.partition)).or_insert(token.offset);
            *at = (*at).min(token.offset);
        }
        blocking(move || {
            for ((topic, partition), offset) in first {
                if consumer.seek(&topic, partition, Offset::Offset(offset), ASK).is_ok() {
                    continue;
                }
                // A partition that this member lost starts at its committed offset on
                // the new owner, which is not past this record. One that is still
                // here must not go on behind it.
                let mine = consumer.assignment()?.find_partition(&topic, partition).is_some();
                if mine {
                    return Err(KafkaError::Seek("a partition could not go back".into()));
                }
            }
            Ok(())
        })
        .await
    }

    async fn flush(&self) -> Result<(), Fault> {
        let Some(consumer) = self.consumer.clone() else { return Ok(()) };
        let done = self.done.take();
        if done.is_empty() {
            return Ok(());
        }
        let mut offsets = TopicPartitionList::new();
        for ((topic, partition), offset) in &done {
            // It refuses only an offset below zero.
            let _ = offsets.add_partition_offset(topic, *partition, Offset::Offset(*offset));
        }
        if blocking(move || consumer.commit(&offsets, CommitMode::Sync)).await.is_err() {
            // Kept for the next time; what was recorded since wins.
            let mut now = self.done.borrow_mut();
            for (at, offset) in done {
                now.entry(at).or_insert(offset);
            }
            return Err(Fault::Down("the offsets could not be committed; they are tried again"));
        }
        Ok(())
    }

    async fn close(self) {
        let Self { producer, consumer, .. } = self;
        // Leaving the group and the last sends wait for the cluster.
        let _ = blocking(move || {
            drop(consumer);
            producer.flush(ASK)
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use v2_sdk::Val;

    fn config(more: &[(&str, Val)]) -> Config {
        let mut pairs = vec![("servers".to_owned(), Val::list([Val::from("broker.example:9093")]))];
        pairs.extend(more.iter().map(|(key, value)| ((*key).to_owned(), value.clone())));
        Config::from_pairs("kafka", &["group", "sasl"], pairs).expect("good")
    }

    #[test]
    fn tls_is_on_and_the_name_of_the_server_is_checked() {
        let made = common(&config(&[]));
        assert_eq!(made.get("security.protocol"), Some("ssl"));
        assert_eq!(made.get("ssl.endpoint.identification.algorithm"), Some("https"));
        assert_eq!(made.get("ssl.ca.location"), Some("probe"));
        let login = [("user", Val::from("ann")), ("password", Val::from("p")), ("sasl", Val::from("scram-sha-512"))];
        let made = common(&config(&login));
        assert_eq!(made.get("security.protocol"), Some("sasl_ssl"));
        assert_eq!(made.get("sasl.mechanisms"), Some("SCRAM-SHA-512"));
    }

    #[test]
    fn librdkafka_knows_every_setting() {
        // Opens no connection: a wrong name or value is refused here.
        for_producer(&config(&[])).create_native_config().expect("the producer");
        for_consumer(&config(&[])).create_native_config().expect("the consumer");
    }

    #[test]
    fn only_a_cluster_that_is_away_uses_no_try() {
        assert!(matches!(fault_of(Code::AllBrokersDown), Fault::Down(_)));
        assert_eq!(fault_of(Code::UnknownTopicOrPartition), NO_TOPIC);
        assert_eq!(fault_of(Code::MessageSizeTooLarge), REFUSED);
        assert_eq!(fault_of(Code::TopicAuthorizationFailed), REFUSED);
    }
}
