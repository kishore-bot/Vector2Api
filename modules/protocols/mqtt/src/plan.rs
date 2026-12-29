//! The marked methods with who may send to them. Made once, at the start.

use v2_brokers::Config;

use crate::declare::Declared;
use crate::settings::{MqttSettings, SenderSettings};
use crate::topics;

/// A day: a message that the broker held while the app was down still counts.
const TOLERANCE: i64 = 86_400;

/// Where the tenant of a signed message comes from.
pub(crate) enum Tenancy {
    /// "" for none.
    Fixed(String),
    Map(Vec<(String, String)>),
}

pub(crate) enum From {
    /// `public=True`: no signature, the tenant of `[mqtt] tenants`.
    Public,
    Signed { sender: String, secrets: Vec<String>, tenancy: Tenancy, tolerance: i64 },
}

pub(crate) struct Method {
    pub(crate) declared: Declared,
    pub(crate) from: From,
}

#[derive(Default)]
pub(crate) struct Plan {
    methods: Vec<Method>,
    filters: Vec<String>,
}

impl Plan {
    /// The one method of a topic: no two filters overlap.
    pub(crate) fn method(&self, topic: &str) -> Option<&Method> {
        self.methods.iter().find(|method| topics::matches(&method.declared.filter, topic))
    }

    pub(crate) fn numbered(&self, filter: &str) -> Option<&Method> {
        self.methods.iter().find(|method| method.declared.filter == filter)
    }

    /// What must be subscribed for the methods.
    pub(crate) fn filters(&self) -> &[String] {
        &self.filters
    }

    pub(crate) fn build(declared: Vec<Declared>, settings: &MqttSettings) -> Result<Self, String> {
        let mut plan = Self::default();
        for one in declared {
            // A broker may deliver one copy for each subscription that matches.
            let taken = |other: &str| topics::overlap(&one.filter, other);
            if let Some(first) = plan.methods.iter().find(|method| taken(&method.declared.filter)) {
                return Err(format!(
                    "mqtt: {} and {} can get the same topic. Make their filters apart",
                    one.name, first.declared.name
                ));
            }
            if let Some(filter) = settings.config.receive.iter().find(|filter| taken(filter)) {
                return Err(format!(
                    "mqtt: {} and receive = {filter} can get the same topic. Make them apart",
                    one.name
                ));
            }
            let from = from(&one, settings)?;
            plan.filters.push(one.filter.clone());
            plan.methods.push(Method { declared: one, from });
        }
        Ok(plan)
    }
}

/// A map must be able to name a tenant for the filter, and only real ones when
/// the method needs a caller.
fn mapped(declared: &Declared, map: &[(String, String)], place: &str) -> Result<(), String> {
    let mut near = map.iter().filter(|(filter, _)| topics::overlap(filter, &declared.filter)).peekable();
    if near.peek().is_none() {
        return Err(format!(
            "mqtt: no entry of {place} tenants matches {} of {}, so no message would run it. Add one such as \
             \"{}=acme\" (\"{}=\" is no tenant)",
            declared.filter, declared.name, declared.filter, declared.filter
        ));
    }
    if declared.needs_caller && near.any(|(_, tenant)| tenant.is_empty()) {
        return Err(no_tenant(declared, place));
    }
    Ok(())
}

fn no_tenant(declared: &Declared, place: &str) -> String {
    format!(
        "mqtt: {} gets an injected value that needs a caller, so its messages need a tenant. Set one in {place}",
        declared.name
    )
}

fn from(declared: &Declared, settings: &MqttSettings) -> Result<From, String> {
    let config: &Config = &settings.config;
    if declared.sender.is_empty() {
        mapped(declared, &config.tenants, "[mqtt]")?;
        return Ok(From::Public);
    }
    let name = &declared.sender;
    let place = format!("[mqtt.{name}]");
    let set = format!("vector2 secrets set mqtt.{name}.secret --flavor {}", settings.flavor);
    let Some(sender) = settings.sender(name) else {
        return Err(format!(
            "mqtt: {} has no secret. Add {place} with kind = \"mqtt\" to vector.toml, then run `{set}`",
            declared.name
        ));
    };
    let SenderSettings { secret, old_secret, tenant, tenants, tolerance, .. } = sender;
    let Some(secret) = secret else {
        return Err(format!("mqtt: {} has no secret. Run `{set}`", declared.name));
    };
    // The time may lie that far ahead or behind, and the id must be remembered
    // over both, or an old message passes again.
    let most = config.keep_days.saturating_mul(86_400) / 2;
    let tolerance = tolerance.unwrap_or(TOLERANCE.min(most));
    if tolerance > most {
        return Err(format!(
            "mqtt: {place} tolerance is over half of keep_days, so a message could run twice. Use {most} or less"
        ));
    }
    let tenancy = match tenant {
        Some(tenant) => {
            if declared.needs_caller && tenant.is_empty() {
                return Err(no_tenant(declared, &place));
            }
            Tenancy::Fixed(tenant.clone())
        }
        None if tenants.is_empty() => {
            return Err(format!("mqtt: {place} needs tenant = \"acme\", tenants = [...], or tenant = \"\" for none"));
        }
        None => {
            mapped(declared, tenants, &place)?;
            Tenancy::Map(tenants.clone())
        }
    };
    let secrets = std::iter::once(secret).chain(old_secret).cloned().collect();
    Ok(From::Signed { sender: name.clone(), secrets, tenancy, tolerance })
}
