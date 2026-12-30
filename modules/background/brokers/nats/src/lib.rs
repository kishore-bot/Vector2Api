//! NATS JetStream for events: the module `nats`.
//!
//! An event is published to the subject of `send` and counts as sent only after
//! the stream answered with its receipt. Messages are read by one durable pull
//! consumer with explicit acks. The stream itself is made by whoever runs NATS.
//!
//! `[nats]`: `stream` (the stream of `receive`) and `consumer` (the durable name:
//! "vector2" in dev, else to be set) beside the settings of all brokers.

mod link;

use v2_brokers::{BrokerModule, Config, Driver, Fault};
use v2_sdk::Error;

pub struct Nats;

impl Driver for Nats {
    const NAME: &'static str = "nats";
    const LOAD: &'static str = "nats.load/1";
    const READY: &'static str = "nats.ready/1";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const INBOX: &'static str = "v2_nats_inbox";
    const KEYS: &'static [&'static str] = &["stream", "consumer"];
    const GROUP: Option<&'static str> = Some("consumer");
    type Link = link::NatsLink;

    fn check(config: &Config) -> Result<(), Error> {
        if !config.receive.is_empty() && config.extra("stream", "").is_empty() {
            return Err(config.wrong("with receive, set stream to the JetStream stream that holds the subjects"));
        }
        let durable = config.extra("consumer", "vector2");
        if durable.contains(['.', '*', '>', ' ', '/']) {
            return Err(config.wrong("consumer is a name without spaces, dots, slashes and wildcards"));
        }
        Ok(())
    }

    async fn connect(config: &Config) -> Result<Self::Link, Fault> {
        // Two providers in one process would make rustls refuse to choose.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        link::connect(config).await
    }
}

v2_sdk::export_module!(BrokerModule<Nats>);

#[cfg(test)]
mod tests {
    use super::*;
    use v2_sdk::Val;

    fn config(key: &str, value: Val) -> Config {
        let servers = ("servers".to_owned(), Val::list([Val::from("broker.example:5000")]));
        Config::from_pairs(Nats::NAME, Nats::KEYS, vec![servers, (key.to_owned(), value)]).expect("good")
    }

    #[test]
    fn the_durable_name_has_no_wildcard() {
        assert!(Nats::check(&config("consumer", Val::from("orders"))).is_ok());
        assert!(Nats::check(&config("consumer", Val::from("orders.*"))).is_err());
    }
}
