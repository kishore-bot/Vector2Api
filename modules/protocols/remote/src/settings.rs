//! The section `[remote]`. Every limit stands before any work.

use v2_sdk::{Args, Error, Settings, Val, settings};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The folder of the app, from the engine.
    pub folder: String,
    pub flavor: String,
    /// Where `ca.crt` and the pair of this service are, from the app's folder.
    pub certs: Option<String>,
    /// The address that the listener for services binds. The port is in `url`.
    pub host: String,
    /// The most bytes of one call and of one answer.
    pub max_message: usize,
    /// The most calls in flight for each peer, in and out.
    pub max_inflight: usize,
    /// The most open flows for each peer, in and out.
    pub max_flows: usize,
    /// Seconds that a flow may give no item after its first one.
    pub flow_idle: u64,
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let mut config = Self {
            folder: ".".into(),
            flavor: "release".into(),
            certs: None,
            host: "0.0.0.0".into(),
            max_message: 1 << 20,
            max_inflight: 64,
            max_flows: 32,
            flow_idle: 60,
        };
        for (key, value) in settings::pairs("remote", args)? {
            match (key.as_str(), value) {
                ("folder", Val::Text(folder)) => config.folder = folder,
                ("flavor", Val::Text(flavor)) => config.flavor = flavor,
                ("certs", Val::Text(folder)) => config.certs = Some(folder),
                ("host", Val::Text(host)) => config.host = host,
                ("max_message", value) => {
                    config.max_message = settings::int("remote", &key, &value, 1024..=16 << 20)? as usize;
                }
                ("max_inflight", value) => {
                    config.max_inflight = settings::int("remote", &key, &value, 1..=1024)? as usize;
                }
                ("max_flows", value) => {
                    config.max_flows = settings::int("remote", &key, &value, 1..=256)? as usize;
                }
                ("flow_idle", value) => {
                    config.flow_idle = settings::int("remote", &key, &value, 1..=3600)? as u64;
                }
                _ => {
                    let known = ["certs", "host", "max_message", "max_inflight", "max_flows", "flow_idle"];
                    return Err(settings::unknown("remote", &key, &known));
                }
            }
        }
        Ok(config)
    }
}
