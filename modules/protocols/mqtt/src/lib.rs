//! MQTT 5: the module `mqtt`.
//!
//! Out: stored events are published with QoS 1 and count as sent after the
//! broker's PUBACK. In: a message of a method marked `@on_message` is checked,
//! stored together with its job in one transaction, and only then acknowledged;
//! `receive` takes stored events as every broker does.
//!
//! Who may send, and for which tenant, is decided here from the sender class and
//! the settings. The topic selects an entry of a fixed map, or is covered by a
//! signature; it is never read as a tenant.

mod app;
mod connect;
mod declare;
mod identity;
mod intake;
mod link;
mod plan;
mod run;
mod runner;
mod settings;
mod shape;
mod topics;

#[cfg(test)]
mod tests;

use v2_brokers::{Config, Driver, Fault};
use v2_sdk::Error;

pub struct Mqtt;

impl Driver for Mqtt {
    const NAME: &'static str = "mqtt";
    const LOAD: &'static str = "mqtt.load/1";
    const READY: &'static str = "mqtt.ready/1";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const INBOX: &'static str = "v2_mqtt_inbox";
    const KEYS: &'static [&'static str] = &["client_id", "group", "session_expiry"];
    type Link = link::MqttLink;

    fn check(config: &Config) -> Result<(), Error> {
        settings::check(config)
    }

    async fn connect(config: &Config) -> Result<Self::Link, Fault> {
        // Two providers in one process would make rustls refuse to choose.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        connect::connect(config).await
    }

    fn tenant_of<'a>(config: &'a Config, source: &str) -> Option<&'a str> {
        topics::tenant_of(&config.tenants, source)
    }
}

v2_sdk::export_module!(app::MqttModule);
