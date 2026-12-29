//! The declared webhooks with their secrets: what the paths are made from, and
//! what a call is checked against. Made once, at the start.

use std::collections::HashMap;

use crate::incoming::declare::Declared;
use crate::incoming::scheme::{Key, Keys, Scheme};
use crate::settings::{HookSettings, MAX_BODY, SenderSettings, TOLERANCE};
use crate::sign;

/// A shorter secret could be guessed.
const MIN_SECRET: usize = 16;

/// Where the secret of a webhook comes from.
pub(crate) enum Source {
    /// The vault, with the tenant of the settings ("" for none).
    Fixed { keys: Keys, tenant: String },
    /// The row that `?sender=ID` names.
    Stored,
}

pub(crate) struct Hook {
    pub(crate) declared: Declared,
    pub(crate) source: Source,
    pub(crate) tolerance: i64,
    pub(crate) max_body: usize,
}

/// The webhooks by their path.
#[derive(Default)]
pub(crate) struct Plan(HashMap<String, Hook>);

impl Plan {
    pub(crate) fn get(&self, path: &str) -> Option<&Hook> {
        self.0.get(path)
    }

    pub(crate) fn hooks(&self) -> impl Iterator<Item = &Hook> {
        self.0.values()
    }

    pub(crate) fn build(declared: Vec<Declared>, settings: &HookSettings) -> Result<Self, String> {
        let mut hooks = HashMap::with_capacity(declared.len());
        let mut senders = HashMap::with_capacity(declared.len());
        for one in declared {
            let hook = hook(one, settings)?;
            let path = hook.declared.path.clone();
            if let Some(first) = hooks.insert(path.clone(), hook) {
                let first: Hook = first;
                return Err(format!("webhooks: two methods have the path {path}, one is {}", first.declared.name));
            }
            let hook = &hooks[&path];
            // An event is taken once for each path, so a call that somebody caught
            // on one path would pass on the other with the same secret. A `Stored`
            // sender has a row, and so a secret, of its own.
            if matches!(hook.source, Source::Fixed { .. })
                && let Some(first) = senders.insert(hook.declared.sender.clone(), hook.declared.name.clone())
            {
                return Err(format!(
                    "webhooks: {first} and {} have the sender {}, so one signed call would count for both. Give \
                     each path a sender of its own, such as `class Second(Stripe): pass`, with its own secret",
                    hook.declared.name, hook.declared.sender
                ));
            }
        }
        Ok(Self(hooks))
    }
}

fn hook(declared: Declared, settings: &HookSettings) -> Result<Hook, String> {
    if matches!(declared.scheme, Scheme::Stored) {
        let (mut tolerance, mut max_body) = (TOLERANCE, MAX_BODY);
        if let Some(sender) = settings.sender(&declared.sender) {
            if sender.secret.is_some() || sender.old_secret.is_some() || !sender.tenant.is_empty() {
                return Err(format!(
                    "webhooks: remove secret, old_secret and tenant of [webhooks.{}]: each sender of {} has its own \
                     in the database",
                    declared.sender, declared.name
                ));
            }
            (tolerance, max_body) = (sender.tolerance, sender.max_bytes);
        }
        return Ok(Hook { declared, source: Source::Stored, tolerance, max_body });
    }
    let name = declared.sender.clone();
    let flavor = &settings.flavor;
    let set = |key: &str| format!("vector2 secrets set webhooks.{name}.{key} --flavor {flavor}");
    let Some(sender) = settings.sender(&name) else {
        return Err(format!(
            "webhooks: {} has no secret. Add [webhooks.{name}] with kind = \"webhooks\" to vector.toml, then run \
             `{}`",
            declared.name,
            set("secret")
        ));
    };
    let SenderSettings { secret, old_secret, tenant, tolerance, max_bytes, .. } = sender;
    let Some(secret) = secret else {
        return Err(format!("webhooks: {} has no secret. Run `{}`", declared.name, set("secret")));
    };
    let standard = matches!(declared.scheme, Scheme::Standard);
    // Standard Webhooks signs with the bytes inside `whsec_`; the others sign
    // with the text of the secret as it is.
    let key = |text: &str, which: &str| {
        let bytes = match standard {
            true => sign::key_of(text).map_err(|error| format!("{}: run `{}`", error.message(), set(which)))?,
            false => text.as_bytes().to_vec(),
        };
        if bytes.len() < MIN_SECRET {
            return Err(format!("webhooks: the secret is shorter than 16 bytes. Run `{}`", set(which)));
        }
        Ok(Key::of(bytes))
    };
    let new = key(secret, "secret")?;
    let old = match old_secret {
        Some(text) => key(text, "old_secret")?,
        None => Key::none(),
    };
    if declared.needs_caller && tenant.is_empty() {
        return Err(format!(
            "webhooks: {} gets an injected value that needs a caller, so its calls need a tenant. Set tenant in \
             [webhooks.{name}], or use the sender Stored",
            declared.name
        ));
    }
    let source = Source::Fixed { keys: [new, old], tenant: tenant.clone() };
    Ok(Hook { tolerance: *tolerance, max_body: *max_bytes, source, declared })
}
