//! The connection to the cluster: one producer and, with `receive`, one consumer.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use krafka::auth::{AuthConfig, TlsConfig};
use krafka::consumer::{AutoOffsetReset, Consumer, OffsetAndMetadata, TopicPartition};
use krafka::error::ErrorCode;
use krafka::producer::{Acks, Producer};
use krafka::{Kafka, KrafkaError, Record};
use v2_brokers::{Config, Fault, Link, Outgoing, Received, headers};

/// The longest one `receive` waits for records.
const WAIT: Duration = Duration::from_secs(1);
/// One request of the producer, and its wait for metadata or room. Together with
/// the delivery they stay below `send_timeout`, so the library says what failed.
const REQUEST: Duration = Duration::from_secs(5);
const BLOCK: Duration = Duration::from_secs(2);

const NOT_CONNECTED: Fault = Fault::Down("the cluster does not answer. Check servers, tls and the login");

/// Where a record stands in its partition.
pub struct Token {
    topic: Arc<str>,
    partition: i32,
    offset: i64,
}

pub struct KafkaLink {
    producer: Producer,
    consumer: Option<Consumer>,
    /// The next offset of each partition that is not committed yet.
    done: RefCell<HashMap<(Arc<str>, i32), i64>>,
}

fn security(config: &Config) -> Option<AuthConfig> {
    let tls = config.tls.then(|| match &config.ca_file {
        Some(path) => TlsConfig::new().with_ca_cert(path.to_string_lossy()),
        None => TlsConfig::new().with_native_roots(),
    });
    let login = match (&config.user, &config.password) {
        (Some(user), Some(password)) => {
            let (user, password) = (user.as_str(), password.expose());
            Some(match config.extra("sasl", "plain") {
                "scram-sha-256" => AuthConfig::sasl_scram_sha256(user, password),
                "scram-sha-512" => AuthConfig::sasl_scram_sha512(user, password),
                _ => AuthConfig::sasl_plain(user, password),
            })
        }
        _ => None,
    };
    match (login, tls) {
        (Some(login), Some(tls)) => Some(login.with_tls(tls)),
        (None, Some(tls)) => Some(AuthConfig::ssl(tls)),
        (login, None) => login,
    }
}

async fn cluster(config: &Config, request: Option<Duration>) -> Result<Kafka, Fault> {
    let mut builder = Kafka::builder(config.servers.join(",")).client_id("vector2");
    if let Some(security) = security(config) {
        builder = builder.security(security);
    }
    if let Some(request) = request {
        builder = builder.request_timeout(request);
    }
    // The library's error text is left out: it may name an address or a login.
    builder.connect().await.map_err(|_| NOT_CONNECTED)
}

pub(crate) async fn connect(config: &Config) -> Result<KafkaLink, Fault> {
    // A handle of its own: the consumer keeps the long requests of a group.
    let producer = cluster(config, Some(REQUEST))
        .await?
        .producer()
        .acks(Acks::All)
        .max_block(BLOCK)
        .delivery_timeout(Duration::from_secs(config.send_timeout.saturating_sub(3)))
        .build()
        .await
        .map_err(|_| NOT_CONNECTED)?;
    let consumer = if config.receive.is_empty() {
        None
    } else {
        let consumer = cluster(config, None)
            .await?
            .consumer(config.extra("group", "vector2"))
            .enable_auto_commit(false)
            .auto_offset_reset(AutoOffsetReset::Earliest)
            .max_poll_records(config.max_open)
            .build()
            .await
            .map_err(|_| NOT_CONNECTED)?;
        consumer.subscribe(&config.receive).await.map_err(|_| NOT_CONNECTED)?;
        Some(consumer)
    };
    Ok(KafkaLink { producer, consumer, done: RefCell::default() })
}

fn fault(error: &KrafkaError) -> Fault {
    // Retriable for Kafka, but it must not stop the other events.
    if let KrafkaError::Broker { code: ErrorCode::UnknownTopicOrPartition, .. } = error {
        return Fault::Refused("the topic is not there. Make it, or change send");
    }
    if error.is_retriable() || error.is_fatal() {
        NOT_CONNECTED
    } else {
        Fault::Refused("the cluster refused the record. Check the topic and its limits")
    }
}

impl Link for KafkaLink {
    type Token = Token;

    async fn send(&self, message: &Outgoing<'_>) -> Result<(), Fault> {
        let mut record = Record::new(message.destination, message.body.to_vec())
            .header("content-type", message.content_type.as_bytes().to_vec());
        for (name, value) in message.headers() {
            record = record.header(name, value.as_bytes().to_vec());
        }
        // One key of one tenant goes to one partition, so it stays in order.
        if !message.key.is_empty() {
            record = record.key(format!("{}\0{}", message.tenant, message.key).into_bytes());
        }
        self.producer.send(record).await.map(drop).map_err(|error| fault(&error))
    }

    async fn receive(&self, _most: usize) -> Result<Vec<Received<Token>>, Fault> {
        // `most` is `max_open`, which the consumer was built with.
        let Some(consumer) = &self.consumer else { return Ok(Vec::new()) };
        let records = consumer.poll(WAIT).await.map_err(|_| NOT_CONNECTED)?;
        let found = records.into_iter().map(|record| {
            let header = |name: &str| record.headers.get_str(name).map(str::to_owned);
            Received {
                source: record.topic.to_string(),
                tenant: header(headers::TENANT),
                key: header(headers::KEY),
                signature: header(headers::SIGNATURE),
                // A record without a value is found to be no CloudEvent.
                body: record.value.as_ref().map(|value| value.to_vec()).unwrap_or_default(),
                token: Token { topic: record.topic, partition: record.partition, offset: record.offset },
            }
        });
        Ok(found.collect())
    }

    /// Recorded here and committed by `flush`. A poison record is passed too.
    async fn ack(&self, token: Token, _poison: bool) -> Result<(), Fault> {
        self.done.borrow_mut().insert((token.topic, token.partition), token.offset + 1);
        Ok(())
    }

    /// Each partition goes back to its first record that was not stored.
    async fn later(&self, tokens: Vec<Token>) -> Result<(), Fault> {
        let Some(consumer) = &self.consumer else { return Ok(()) };
        let mut first: HashMap<(Arc<str>, i32), i64> = HashMap::new();
        for token in tokens {
            let at = first.entry((token.topic, token.partition)).or_insert(token.offset);
            *at = (*at).min(token.offset);
        }
        for ((topic, partition), offset) in first {
            // A partition that this member lost starts at its committed offset
            // on the new owner, which is not past this record.
            let _ = consumer.seek(&topic, partition, offset).await;
        }
        Ok(())
    }

    async fn flush(&self) -> Result<(), Fault> {
        let Some(consumer) = &self.consumer else { return Ok(()) };
        let done = self.done.take();
        if done.is_empty() {
            return Ok(());
        }
        let offsets: Vec<(TopicPartition, OffsetAndMetadata)> = done
            .iter()
            .map(|((topic, partition), offset)| {
                (TopicPartition::new(topic.to_string(), *partition), OffsetAndMetadata::new(*offset))
            })
            .collect();
        let committed = consumer.commit_offsets(offsets.iter().map(|(at, offset)| (at, offset))).await;
        if committed.is_err() {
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
        if let Some(consumer) = &self.consumer {
            let _ = consumer.close().await;
        }
        let _ = self.producer.close().await;
    }
}
