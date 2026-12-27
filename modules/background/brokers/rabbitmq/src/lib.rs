//! RabbitMQ for events: the module `rabbitmq`, on `lapin`.
//!
//! An event is published persistent, `mandatory` and with publisher confirms:
//! it counts as sent only when a queue has it. A message that no queue takes is
//! a fault, not a success. `receive` names durable queues.
//!
//! `[rabbitmq]`: `vhost` ("/") and `exchange` (for `send`; "" is the default
//! exchange, whose routing key is the queue) beside the settings of all brokers.

mod link;

use v2_brokers::{BrokerModule, Config, Driver, Fault};
use v2_sdk::Error;

pub struct RabbitMq;

impl Driver for RabbitMq {
    const NAME: &'static str = "rabbitmq";
    const LOAD: &'static str = "rabbitmq.load/1";
    const READY: &'static str = "rabbitmq.ready/1";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const INBOX: &'static str = "v2_rabbitmq_inbox";
    const KEYS: &'static [&'static str] = &["vhost", "exchange"];
    type Link = link::RabbitLink;

    fn check(config: &Config) -> Result<(), Error> {
        if config.servers.iter().all(|server| link::address(server).is_some()) {
            return Ok(());
        }
        Err(config.wrong("servers holds host:port, such as \"rabbit.example:5671\""))
    }

    async fn connect(config: &Config) -> Result<Self::Link, Fault> {
        // Two providers in one process would make rustls refuse to choose.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        link::connect(config).await
    }
}

v2_sdk::export_module!(BrokerModule<RabbitMq>);

#[cfg(test)]
mod tests {
    use super::*;
    use v2_sdk::Val;

    fn config(key: &str, value: Val) -> Config {
        let servers = ("servers".to_owned(), Val::list([Val::from("broker.example:5000")]));
        Config::from_pairs(RabbitMq::NAME, RabbitMq::KEYS, vec![servers, (key.to_owned(), value)]).expect("good")
    }

    #[test]
    fn a_server_has_a_port() {
        assert!(RabbitMq::check(&config("vhost", Val::from("/"))).is_ok());
        assert_eq!(link::address("[::1]:5672"), Some(("::1".to_owned(), 5672)));
        assert_eq!(link::address("rabbit:amqp"), None);
    }
}
