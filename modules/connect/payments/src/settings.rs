//! The `[payments]` section. The price, the receiver, the network and the token
//! come from here only, never from what a client sends.

use v2_sdk::settings::{int, pairs, text, unknown};
use v2_sdk::{Args, Error, Settings};

use crate::errors::invalid;

const KEYS: [&str; 14] = [
    "database", "network", "asset", "pay_to", "token_name", "token_version", "decimals", "facilitator",
    "facilitator_token", "max_seconds", "timeout", "work_seconds", "ap2_key", "keep_days",
];
/// Main networks (CAIP-2) that `release` takes. Every other one, so every test
/// network and every unknown one, is refused there.
pub(crate) const MAIN_NETWORKS: [&str; 7] =
    ["eip155:1", "eip155:10", "eip155:56", "eip155:137", "eip155:8453", "eip155:42161", "eip155:43114"];

#[derive(Clone, Default)]
pub struct PaySettings {
    pub(crate) database: String,
    /// `eip155:<chain id>`; only the `exact` scheme with EIP-3009.
    pub(crate) network: String,
    /// The token contract.
    pub(crate) asset: String,
    /// The address that receives the money. No key of it is ever needed.
    pub(crate) pay_to: String,
    /// The EIP-712 domain of the token, which the client needs to sign.
    pub(crate) token_name: String,
    pub(crate) token_version: String,
    pub(crate) decimals: u32,
    pub(crate) facilitator: String,
    pub(crate) facilitator_token: String,
    /// `maxTimeoutSeconds` of the terms.
    pub(crate) max_seconds: i64,
    /// Seconds for one call of the facilitator.
    pub(crate) timeout: u64,
    /// Seconds for the paid method.
    pub(crate) work_seconds: i64,
    /// A PEM public key (P-256). With it every call also needs an AP2 mandate.
    pub(crate) ap2_key: String,
    pub(crate) flavor: String,
    /// Days that a payment keeps who paid, once an erase asked. None: for ever.
    pub(crate) keep_days: Option<i64>,
}

/// `0x` and 40 hex digits.
pub(crate) fn address(value: &str) -> bool {
    value.len() == 42 && value.starts_with("0x") && value[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

impl PaySettings {
    /// True when the app set anything at all: without it the module is off.
    pub(crate) fn on(&self) -> bool {
        !self.network.is_empty()
    }

    /// Seconds that an authorization must still be good for when it is taken:
    /// verify, the method and settle all come before the money moves.
    pub(crate) fn margin(&self) -> i64 {
        2 * self.timeout as i64 + self.work_seconds + 6
    }

    pub(crate) fn from_pairs(found: Vec<(String, v2_sdk::Val)>) -> Result<Self, Error> {
        let mut made = Self { decimals: 6, max_seconds: 60, timeout: 10, work_seconds: 20, ..Self::default() };
        for (key, value) in found {
            let k = key.as_str();
            match k {
                "folder" => {}
                "flavor" => made.flavor = text("payments", k, value)?,
                "database" => made.database = text("payments", k, value)?,
                "network" => made.network = text("payments", k, value)?,
                "asset" => made.asset = text("payments", k, value)?,
                "pay_to" => made.pay_to = text("payments", k, value)?,
                "token_name" => made.token_name = text("payments", k, value)?,
                "token_version" => made.token_version = text("payments", k, value)?,
                "facilitator" => made.facilitator = text("payments", k, value)?,
                "facilitator_token" => made.facilitator_token = text("payments", k, value)?,
                "ap2_key" => made.ap2_key = text("payments", k, value)?,
                "decimals" => made.decimals = int("payments", k, &value, 0..=18)? as u32,
                "max_seconds" => made.max_seconds = int("payments", k, &value, 10..=3600)?,
                "timeout" => made.timeout = int("payments", k, &value, 1..=30)? as u64,
                "work_seconds" => made.work_seconds = int("payments", k, &value, 1..=600)?,
                "keep_days" => made.keep_days = Some(int("payments", k, &value, 1..=36_500)?),
                _ => return Err(unknown("payments", k, &KEYS)),
            }
        }
        made.check()?;
        Ok(made)
    }

    fn check(&self) -> Result<(), Error> {
        let any = [&self.network, &self.asset, &self.pay_to, &self.facilitator].iter().any(|v| !v.is_empty());
        if !any {
            return Ok(());
        }
        if self.max_seconds < self.margin() + 10 {
            return Err(invalid(format!(
                "set [payments] max_seconds to {} or more, or lower timeout or work_seconds: a payment must outlive them",
                self.margin() + 10
            )));
        }
        let needed = [
            ("network", &self.network),
            ("asset", &self.asset),
            ("pay_to", &self.pay_to),
            ("token_name", &self.token_name),
            ("token_version", &self.token_version),
            ("facilitator", &self.facilitator),
        ];
        if let Some((key, _)) = needed.iter().find(|(_, value)| value.is_empty()) {
            return Err(invalid(format!("set [payments] {key}: paid calls need it")));
        }
        let chain = self.network.strip_prefix("eip155:").filter(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit()));
        if chain.is_none() {
            return Err(invalid("set [payments] network to eip155:<chain id>; only that kind is served"));
        }
        // A flavor that is not known is the strict one.
        let release = !matches!(self.flavor.as_str(), "dev" | "uat");
        if release && !MAIN_NETWORKS.contains(&self.network.as_str()) {
            return Err(invalid(format!(
                "set [payments] network to a main network in release, one of: {}. {} is a test or unknown network",
                MAIN_NETWORKS.join(", "),
                self.network
            )));
        }
        if !address(&self.asset) || !address(&self.pay_to) {
            return Err(invalid("set [payments] asset and pay_to to 0x and 40 hex digits"));
        }
        let secure = self.facilitator.starts_with("https://");
        let local = ["http://127.0.0.1", "http://localhost", "http://[::1]"].iter().any(|start| {
            self.facilitator.strip_prefix(start).is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
        });
        if !(secure || (local && !release)) {
            return Err(invalid("set [payments] facilitator to an https address (http only on this computer, not in release)"));
        }
        Ok(())
    }
}

impl Settings for PaySettings {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::from_pairs(pairs("payments", args)?)
    }
}
