//! Kafka for events: the module `kafka`, on `krafka` (Rust, no librdkafka).
//!
//! An event goes to the topic of `send` with `acks=all` and counts as sent only
//! after that answer. Messages are read by a consumer group without auto commit:
//! an offset is committed only when everything before it was stored.
//!
//! `[kafka]`: `group` (the consumer group, "vector2") and `sasl` ("plain",
//! "scram-sha-256" or "scram-sha-512") beside the settings of all brokers.

mod link;

use v2_brokers::{BrokerModule, Config, Driver, Fault};
use v2_sdk::Error;

pub struct Kafka;

impl Driver for Kafka {
    const NAME: &'static str = "kafka";
    const LOAD: &'static str = "kafka.load/1";
    const READY: &'static str = "kafka.ready/1";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const INBOX: &'static str = "v2_kafka_inbox";
    const KEYS: &'static [&'static str] = &["group", "sasl"];
    type Link = link::KafkaLink;

    fn check(config: &Config) -> Result<(), Error> {
        if !["plain", "scram-sha-256", "scram-sha-512"].contains(&config.extra("sasl", "plain")) {
            return Err(config.wrong("sasl is \"plain\", \"scram-sha-256\" or \"scram-sha-512\""));
        }
        // Room for the request (5 s) and the wait (2 s) of the producer.
        if config.send_timeout < 9 {
            return Err(config.wrong("send_timeout is at least 9 seconds for Kafka"));
        }
        Ok(())
    }

    async fn connect(config: &Config) -> Result<Self::Link, Fault> {
        // Two providers in one process would make rustls refuse to choose.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        link::connect(config).await
    }
}

v2_sdk::export_module!(BrokerModule<Kafka>);

#[cfg(test)]
mod tests {
    use super::*;
    use v2_sdk::Val;

    fn config(key: &str, value: Val) -> Config {
        let servers = ("servers".to_owned(), Val::list([Val::from("broker.example:5000")]));
        Config::from_pairs(Kafka::NAME, Kafka::KEYS, vec![servers, (key.to_owned(), value)]).expect("good")
    }

    #[test]
    fn only_known_ways_to_log_in() {
        assert!(Kafka::check(&config("sasl", Val::from("scram-sha-512"))).is_ok());
        assert!(Kafka::check(&config("sasl", Val::from("gssapi"))).is_err());
    }
}
