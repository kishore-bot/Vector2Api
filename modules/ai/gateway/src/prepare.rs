//! Checks one call before anything is sent: the profile, the options against the
//! model, redaction, the size estimate, the provider slot and the quota reservation.
//! Nothing leaves the process here. A refusal here charges nothing.

use std::sync::Arc;

use serde_json::Value;
use v2_sdk::Error;

use crate::cells::Asker;
use crate::error::{not_found, refused};
use crate::kind::Kind;
use crate::plan::{Answered, Call, Item, Plan};
use crate::profile::Profile;
use crate::provider::Usage;
use crate::provider::anthropic::NO_TEMPERATURE;
use crate::quota::{Key, Ledger, Seat};
use crate::redact::Redaction;
use crate::upstream::{Probe, Upstreams};

/// A call that may run: its checked, redacted request, and its reservations.
pub(crate) struct Prepared {
    pub(crate) profile: Arc<Profile>,
    pub(crate) plan: Plan,
    pub(crate) max_output: u64,
    pub(crate) redaction: Option<Redaction>,
    pub(crate) probe: Probe,
    pub(crate) seat: Seat,
    pub(crate) texts: Vec<String>,
    /// What a chat call counts as when its provider reports no usage: the estimate
    /// of its input and the whole output it may use.
    pub(crate) unreported: Usage,
}

/// The estimate of one token per byte plus an allowance per part, as in 1.0.0.
fn estimate<'a>(texts: impl Iterator<Item = &'a str>) -> u64 {
    32 + texts.map(|text| text.len() as u64 + 16).sum::<u64>()
}

/// Admits one chat call: checks, redacts, reserves, and enters the provider slot.
pub(crate) fn chat(
    profiles: &crate::settings::GatewaySettings,
    ledger: &Arc<Ledger>,
    upstreams: &Arc<Upstreams>,
    asker: Option<&Asker>,
    profile_name: &str,
    plan: Plan,
) -> Result<Prepared, Error> {
    let profile = profiles
        .profile(profile_name)
        .ok_or_else(|| not_found("no AI profile has this name; check the [ai] sections in vector.toml"))?;
    let route = &profile.chat;
    check_temperature(route.kind, plan.temperature)?;
    let max_output = plan.max_output.map_or(route.max_output, |wanted| wanted.min(route.max_output));
    let mut redaction = make_redaction(&profile, asker)?;
    let sent = redact_plan(plan, &mut redaction)?;
    let input = input_estimate(&sent);
    if input > route.max_input {
        return Err(refused("E_VALIDATION", "reduce the input to its token budget"));
    }
    let tokens = route.max_input + max_output;
    let cost = route.input_price.saturating_mul(route.max_input).saturating_add(route.output_price.saturating_mul(max_output));
    let probe = upstreams.enter(route.kind, &route.base)?;
    let seat = ledger.admit(Key::of(asker), profile_name, profile.limits, tokens, cost)?;
    let unreported = Usage { input, output: max_output, ..Usage::default() };
    Ok(Prepared { profile: Arc::clone(&profile), plan: sent, max_output, redaction, probe, seat, texts: Vec::new(), unreported })
}

/// Admits one embedding call. The texts are redacted, then checked against the embedding model.
pub(crate) fn embed(
    profiles: &crate::settings::GatewaySettings,
    ledger: &Arc<Ledger>,
    upstreams: &Arc<Upstreams>,
    asker: Option<&Asker>,
    profile_name: &str,
    texts: &[String],
) -> Result<Prepared, Error> {
    let profile = profiles
        .profile(profile_name)
        .ok_or_else(|| not_found("no AI profile has this name; check the [ai] sections in vector.toml"))?;
    let route = profile.embed.as_ref().ok_or_else(|| refused("E_VALIDATION", "this profile has no embedding_model; set one"))?;
    let mut redaction = make_redaction(&profile, asker)?;
    let sent = texts
        .iter()
        .map(|text| match redaction.as_mut() {
            Some(redaction) => redaction.redact(text),
            None => Ok(text.clone()),
        })
        .collect::<Result<Vec<_>, Error>>()?;
    if estimate(sent.iter().map(String::as_str)) > route.max_input {
        return Err(refused("E_VALIDATION", "reduce the texts to the embedding model's token budget"));
    }
    let tokens = route.max_input;
    let cost = route.input_price.saturating_mul(route.max_input);
    let probe = upstreams.enter(route.kind, &route.base)?;
    let seat = ledger.admit(Key::of(asker), profile_name, profile.limits, tokens, cost)?;
    let empty = Plan::default();
    let unreported = Usage::default();
    Ok(Prepared { profile: Arc::clone(&profile), plan: empty, max_output: 0, redaction, probe, seat, texts: sent, unreported })
}

fn make_redaction(profile: &Profile, asker: Option<&Asker>) -> Result<Option<Redaction>, Error> {
    let tenant = asker.map_or("job", |asker| asker.tenant.as_str());
    Redaction::new(profile.redact_email, profile.redact_phone, profile.redact_key.as_ref(), tenant)
}

/// OpenAI and Gemini take 0 to 2, anthropic none. Said before a call takes a place in the limits.
fn check_temperature(kind: Kind, temperature: Option<f64>) -> Result<(), Error> {
    let Some(value) = temperature else { return Ok(()) };
    if kind == Kind::Anthropic {
        return Err(refused("E_VALIDATION", NO_TEMPERATURE));
    }
    if value.is_finite() && (0.0..=2.0).contains(&value) {
        Ok(())
    } else {
        Err(refused("E_VALIDATION", "temperature must be from 0 to 2 for this provider"))
    }
}

/// The input estimate of a whole plan: every text, call, result and tool description.
fn input_estimate(plan: &Plan) -> u64 {
    let mut total = 32u64;
    for item in &plan.items {
        total += match item {
            Item::Text { text, .. } => text.len() as u64 + 16,
            Item::Calls(calls) => calls.iter().map(|call| call.arguments.len() as u64 + 16).sum(),
            Item::Results(results) => results.iter().map(|answer| answer.text.len() as u64 + 16).sum(),
        };
    }
    total + plan.tools.iter().map(|tool| (tool.about.len() + tool.schema.len()) as u64 + 16).sum::<u64>()
}

/// The plan as it is sent: texts, tool results and the string leaves of replayed
/// arguments are redacted. Tool schemas and names are not.
fn redact_plan(plan: Plan, redaction: &mut Option<Redaction>) -> Result<Plan, Error> {
    let Some(redaction) = redaction.as_mut() else { return Ok(plan) };
    let mut items = Vec::with_capacity(plan.items.len());
    for item in plan.items {
        items.push(match item {
            Item::Text { role, text, cache } => Item::Text { role, text: redaction.redact(&text)?, cache },
            Item::Calls(calls) => Item::Calls(
                calls
                    .into_iter()
                    .map(|call| Ok(Call { arguments: redact_json(redaction, &call.arguments)?, ..call }))
                    .collect::<Result<Vec<_>, Error>>()?,
            ),
            Item::Results(results) => Item::Results(
                results
                    .into_iter()
                    .map(|answer| Ok(Answered { text: redaction.redact(&answer.text)?, ..answer }))
                    .collect::<Result<Vec<_>, Error>>()?,
            ),
        });
    }
    Ok(Plan { items, ..plan })
}

/// Redacts the string leaves of one JSON value. A bare number is left alone, so a
/// digit run inside an argument is never broken.
fn redact_json(redaction: &mut Redaction, text: &str) -> Result<String, Error> {
    let mut value: Value = serde_json::from_str(text).map_err(|_| refused("E_VALIDATION", "a tool call needs JSON arguments"))?;
    walk(redaction, &mut value)?;
    Ok(value.to_string())
}

fn walk(redaction: &mut Redaction, value: &mut Value) -> Result<(), Error> {
    match value {
        Value::String(text) => *text = redaction.redact(text)?,
        Value::Array(items) => {
            for item in items {
                walk(redaction, item)?;
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                walk(redaction, item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_takes_no_temperature_and_the_others_keep_their_range() {
        let refused = check_temperature(Kind::Anthropic, Some(0.5)).expect_err("refused");
        assert!(format!("{refused:?}").contains("leave temperature out"), "{refused:?}");
        assert!(check_temperature(Kind::Anthropic, None).is_ok());
        assert!(check_temperature(Kind::OpenAi, Some(2.0)).is_ok());
        assert!(check_temperature(Kind::Gemini, Some(2.5)).is_err());
    }
}
