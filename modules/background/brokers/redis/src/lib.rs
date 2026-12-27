//! Redis streams for events: the module `redis`.
//!
//! An event is added with XADD and counts as sent when Redis answered with its
//! id. (How long Redis keeps it is its own setting, such as AOF.) `receive` names
//! streams, read by a consumer group: a message is acknowledged after it was
//! stored, and one of a process that died is claimed by another after a minute.
//!
//! `[redis]`: `group` ("vector2") and `maxlen` (the rough most entries of a
//! stream that is sent to; none without it) beside the settings of all brokers.

mod link;

use v2_brokers::{BrokerModule, Config, Driver, Fault};
use v2_sdk::Error;

pub struct Redis;

impl Driver for Redis {
    const NAME: &'static str = "redis";
    const LOAD: &'static str = "redis.load/1";
    const READY: &'static str = "redis.ready/1";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const INBOX: &'static str = "v2_redis_inbox";
    const KEYS: &'static [&'static str] = &["group", "maxlen"];
    type Link = link::RedisLink;

    fn check(config: &Config) -> Result<(), Error> {
        let maxlen = config.extra("maxlen", "1");
        if maxlen.parse::<usize>().is_ok_and(|most| most > 0) {
            return Ok(());
        }
        Err(config.wrong("maxlen is a number in quotes, such as maxlen = \"100000\""))
    }

    async fn connect(config: &Config) -> Result<Self::Link, Fault> {
        // Two providers in one process would make rustls refuse to choose.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        link::connect(config).await
    }
}

v2_sdk::export_module!(BrokerModule<Redis>);

#[cfg(test)]
mod tests {
    use super::*;
    use v2_sdk::Val;

    fn config(key: &str, value: Val) -> Config {
        let servers = ("servers".to_owned(), Val::list([Val::from("broker.example:5000")]));
        Config::from_pairs(Redis::NAME, Redis::KEYS, vec![servers, (key.to_owned(), value)]).expect("good")
    }

    #[test]
    fn maxlen_is_a_number_above_zero() {
        assert!(Redis::check(&config("maxlen", Val::from("1000"))).is_ok());
        assert!(Redis::check(&config("maxlen", Val::from("0"))).is_err());
    }
}
