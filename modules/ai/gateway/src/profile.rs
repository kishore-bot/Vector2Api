//! One `[ai]` or `[ai.NAME]` profile: its keys, their ranges, and the checks of 1.0.0
//! `ai/settings.py`. A key this module does not enforce is refused at start, with
//! the reason, so that no limit is silently missing.

use std::net::IpAddr;
use std::time::Duration;

use crate::kind::Kind;
use crate::pairs::Pairs;
use crate::secret::Secret;

/// The keys this module reads.
const KNOWN: &[&str] = &[
    "provider", "model", "api_key", "base_url", "max_input", "max_output", "input_price", "output_price",
    "cached_input_price", "cache_write_price", "embedding_provider", "embedding_model", "embedding_api_key",
    "embedding_base_url", "embedding_max_input", "embedding_price", "timeout", "retries",
    "requests_per_minute", "tokens", "parallel", "daily_cost", "monthly_cost", "redact", "redact_key",
];

/// Keys of 1.0.0 that this module does not enforce yet.
const LATER: &[(&str, &str)] = &[
    ("budget_warning", "spend warnings are not in this module yet; remove budget_warning"),
    ("spike_factor", "spend warnings are not in this module yet; remove spike_factor"),
    ("sources", "RAG sources belong to the module rag, see [rag] sources; remove sources"),
    ("embedding_dimensions", "dimensions belong to the RAG and memory modules; remove embedding_dimensions"),
];

/// One model, with its address, key and prices (micro-units per token).
#[derive(Clone)]
pub(crate) struct Route {
    pub(crate) kind: Kind,
    pub(crate) base: String,
    pub(crate) key: Option<Secret>,
    pub(crate) model: String,
    pub(crate) max_input: u64,
    pub(crate) max_output: u64,
    pub(crate) input_price: u64,
    pub(crate) output_price: u64,
    pub(crate) cached_price: Option<u64>,
    pub(crate) write_price: Option<u64>,
}

/// The limits of one tenant and of one user. Each group gets these.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub(crate) per_minute: u64,
    pub(crate) tokens: u64,
    pub(crate) parallel: u64,
    pub(crate) daily_cost: u64,
    pub(crate) monthly_cost: u64,
}

/// One profile: a chat model, an optional embedding model, and their limits.
#[derive(Clone)]
pub(crate) struct Profile {
    pub(crate) chat: Route,
    pub(crate) embed: Option<Route>,
    pub(crate) limits: Limits,
    pub(crate) timeout: Duration,
    pub(crate) retries: u32,
    pub(crate) redact_email: bool,
    pub(crate) redact_phone: bool,
    pub(crate) redact_key: Option<Secret>,
}

impl Profile {
    /// Checks one entry. `entry` is `""` for `[ai]`, else the name of `[ai.NAME]`.
    pub(crate) fn parse(entry: &str, items: &[(String, String)]) -> Result<Self, String> {
        let p = Pairs::new(entry, items);
        p.check_keys(KNOWN, LATER)?;
        let chat = chat_route(&p)?;
        let embed = embed_route(&p, &chat)?;
        let limits = limits(&p)?;
        let (redact_email, redact_phone) = redact_kinds(&p)?;
        let redact_key = redact_key(&p, redact_email || redact_phone)?;
        let tokens = chat.max_input + chat.max_output;
        if limits.tokens < tokens {
            return Err(format!("{}: tokens must cover max_input plus max_output, because each call reserves both", p.here));
        }
        if let Some(route) = &embed
            && limits.tokens < route.max_input
        {
            return Err(format!("{}: tokens must cover embedding_max_input, because each embedding batch reserves it", p.here));
        }
        Ok(Self {
            chat,
            embed,
            limits,
            timeout: timeout(&p)?,
            retries: u32::try_from(p.int("retries", 1, 0, 3)?).unwrap_or(0),
            redact_email,
            redact_phone,
            redact_key,
        })
    }
}

fn chat_route(p: &Pairs<'_>) -> Result<Route, String> {
    let kind_text = p.get("provider").ok_or_else(|| format!("{} needs provider, such as provider = \"openai\"", p.here))?;
    let kind = Kind::parse(kind_text).ok_or_else(|| format!("{}: provider must be openai, anthropic or gemini", p.here))?;
    let model = model_name(p, "model")?;
    let base_url = p.get("base_url").unwrap_or("");
    if !base_url.is_empty() && !kind.takes_base_url() {
        return Err(format!("{}: base_url is only for provider = \"openai\" (an OpenAI-compatible server)", p.here));
    }
    let key = secret_key(p.get("api_key"));
    if key.is_none() && (base_url.is_empty() || !kind.takes_base_url()) {
        return Err(format!(
            "{} needs the secret api_key. Use `vector2 secrets set {}.api_key --flavor FLAVOR`",
            p.here,
            p.here.trim_matches(['[', ']'])
        ));
    }
    Ok(Route {
        kind,
        base: base_address(kind, base_url).map_err(|text| format!("{}: {text}", p.here))?,
        key,
        model,
        max_input: p.int("max_input", 8192, 1, 262_144)?,
        max_output: p.int("max_output", 512, 1, 16_384)?,
        input_price: p.int("input_price", 0, 0, 1_000_000)?,
        output_price: p.int("output_price", 0, 0, 1_000_000)?,
        cached_price: p.optional_int("cached_input_price", 0, 1_000_000)?,
        write_price: p.optional_int("cache_write_price", 0, 1_000_000)?,
    })
}

/// The embedding route, or none when `embedding_model` is not set. The key falls back
/// to `api_key` only for the same provider at the same address: a key is never sent to another one.
fn embed_route(p: &Pairs<'_>, chat: &Route) -> Result<Option<Route>, String> {
    let model = p.get("embedding_model").unwrap_or("");
    if model.is_empty() {
        return Ok(None);
    }
    let kind_text = p.get("embedding_provider").unwrap_or("openai");
    let kind = Kind::parse(kind_text).ok_or_else(|| format!("{}: embedding_provider must be openai or gemini", p.here))?;
    if !kind.embeds() {
        return Err(format!("{}: embedding_provider must be openai or gemini; anthropic has no embeddings", p.here));
    }
    let base_url = p.get("embedding_base_url").unwrap_or("");
    if !base_url.is_empty() && !kind.takes_base_url() {
        return Err(format!("{}: embedding_base_url is only for embedding_provider = \"openai\"", p.here));
    }
    let base = base_address(kind, base_url).map_err(|text| format!("{}: {text}", p.here))?;
    let own = secret_key(p.get("embedding_api_key"));
    let same_service = kind == chat.kind && base == chat.base;
    let key = match own {
        Some(key) => Some(key),
        None if same_service => chat.key.clone(),
        None => None,
    };
    if key.is_none() && !(kind == Kind::OpenAi && !base_url.is_empty()) {
        return Err(format!(
            "{} needs the secret embedding_api_key for {}, because api_key is not used for another provider",
            p.here,
            kind.name()
        ));
    }
    Ok(Some(Route {
        kind,
        base,
        key,
        model: model_name(p, "embedding_model")?,
        max_input: p.int("embedding_max_input", 8192, 1, 262_144)?,
        max_output: 1,
        input_price: p.int("embedding_price", 0, 0, 1_000_000)?,
        output_price: 0,
        cached_price: None,
        write_price: None,
    }))
}

fn limits(p: &Pairs<'_>) -> Result<Limits, String> {
    Ok(Limits {
        per_minute: p.int("requests_per_minute", 60, 1, 10_000)?,
        tokens: p.int("tokens", 32_768, 1, 1_000_000_000)?,
        parallel: p.int("parallel", 4, 1, 1024)?,
        daily_cost: p.int("daily_cost", 1_000_000, 0, 1_000_000_000_000_000)?,
        monthly_cost: p.int("monthly_cost", 10_000_000, 0, 1_000_000_000_000_000)?,
    })
}

/// `redact` arrives as its names with commas, from a list such as `["email", "phone"]`.
fn redact_kinds(p: &Pairs<'_>) -> Result<(bool, bool), String> {
    let Some(text) = p.get("redact") else { return Ok((false, false)) };
    let (mut email, mut phone) = (false, false);
    for kind in text.split(',').filter(|kind| !kind.is_empty()) {
        let slot = match kind {
            "email" => &mut email,
            "phone" => &mut phone,
            _ => return Err(format!("{}: redact takes email and phone at most once each", p.here)),
        };
        if *slot {
            return Err(format!("{}: redact takes email and phone at most once each", p.here));
        }
        *slot = true;
    }
    Ok((email, phone))
}

fn redact_key(p: &Pairs<'_>, redacting: bool) -> Result<Option<Secret>, String> {
    let key = p.get("redact_key").filter(|text| text.len() >= 32).map(Secret::text);
    if redacting && key.is_none() {
        return Err(format!(
            "{}: redact needs the secret redact_key (at least 32 characters). Use `vector2 secrets set {}.redact_key --flavor FLAVOR`",
            p.here,
            p.here.trim_matches(['[', ']'])
        ));
    }
    Ok(key)
}

fn timeout(p: &Pairs<'_>) -> Result<Duration, String> {
    let text = p.get("timeout").unwrap_or("20s");
    let (digits, unit) = match text.strip_suffix("ms") {
        Some(number) => (number, 0.001),
        None => match text.strip_suffix('s') {
            Some(number) => (number, 1.0),
            None => match text.strip_suffix('m') {
                Some(number) => (number, 60.0),
                None => (text, 1.0),
            },
        },
    };
    let seconds: f64 = digits.parse().map_err(|_| format!("{}: timeout must be like \"20s\"", p.here))?;
    let total = seconds * unit;
    if !(total > 0.0 && total <= 60.0) {
        return Err(format!("{}: timeout must be more than 0 and at most 60s", p.here));
    }
    Ok(Duration::from_secs_f64(total))
}

fn model_name(p: &Pairs<'_>, key: &str) -> Result<String, String> {
    let name = p.get(key).unwrap_or("");
    let valid = !name.is_empty()
        && name.len() <= 120
        && name.bytes().next().is_some_and(|byte| byte.is_ascii_alphanumeric())
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_.:/-".contains(&byte));
    if !valid {
        return Err(format!("{}: {key} must be a model name of letters, digits and . _ : / -", p.here));
    }
    Ok(name.to_owned())
}

fn secret_key(text: Option<&str>) -> Option<Secret> {
    text.and_then(Secret::key)
}

/// The address to call. A `base_url` is HTTPS, or plain HTTP to a loopback address.
pub(crate) fn base_address(kind: Kind, value: &str) -> Result<String, &'static str> {
    if value.is_empty() {
        return Ok(kind.default_base().to_owned());
    }
    let plain_bad = value.len() > 512
        || !value.is_ascii()
        || value.bytes().any(|byte| byte <= 32 || byte == 127 || b"@?#\\".contains(&byte));
    if plain_bad {
        return Err("base_url must be a plain URL: no spaces, no user name, no query");
    }
    if let Some(rest) = value.strip_prefix("https://") {
        return if rest.is_empty() { Err("base_url needs a host") } else { Ok(value.trim_end_matches('/').to_owned()) };
    }
    if let Some(rest) = value.strip_prefix("http://") {
        let authority = rest.split('/').next().unwrap_or("");
        let host = match authority.strip_prefix('[') {
            // An IPv6 address holds `:`; only a port may follow its bracket.
            Some(inside) => match inside.split_once(']') {
                Some((host, rest)) if rest.is_empty() || rest.starts_with(':') => host,
                _ => "",
            },
            None => authority.split(':').next().unwrap_or(""),
        };
        let loopback = host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        return if loopback { Ok(value.trim_end_matches('/').to_owned()) } else { Err("use HTTPS. Plain HTTP is allowed only for a loopback address") };
    }
    Err("use HTTPS. Plain HTTP is allowed only for a loopback address")
}
