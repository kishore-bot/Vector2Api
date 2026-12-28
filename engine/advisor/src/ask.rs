//! The request to the model and its answer, for each provider, with a time limit
//! and one retry.

use std::time::Duration;

use v2_config::AdvisorSettings;
use v2_llm::kind::Kind;
use v2_llm::plan::{Item, Plan, Role};
use v2_llm::{Built, Endpoint, build_chat, read_chat};

use crate::http::{Failure, Response, post};
use crate::prompt;

/// What is sent: the address and the body. The key is in the headers only.
pub(crate) struct Request {
    pub url: String,
    pub body: Vec<u8>,
    headers: Vec<(&'static str, String)>,
    kind: Kind,
    time: Duration,
}

pub(crate) struct Answered {
    pub text: String,
    /// Tokens as the provider counted them; 0 when it did not say.
    pub used: u64,
}

/// `charge`: whether the tokens that were put aside may have been used.
pub(crate) struct Refused {
    pub text: String,
    pub charge: bool,
}

/// `key` empty: only for showing, or for a server on this computer.
pub(crate) fn build(settings: &AdvisorSettings, key: Option<&str>, question: String) -> Result<Request, String> {
    let kind = Kind::parse(&settings.provider).ok_or("the provider is not known")?;
    // Servers other than the first of that form know only its basic words.
    let plain = kind == Kind::OpenAi && !settings.base_url.starts_with("https://api.openai.com/");
    let form = prompt::schema().to_string();
    let system = format!("{}{form}", prompt::SYSTEM);
    let text = |role, text| Item::Text { role, text, cache: false };
    let plan = Plan {
        items: vec![text(Role::System, system), text(Role::User, question)],
        // The third takes no schema here; the form is in the words and is checked here.
        schema: (kind != Kind::Anthropic).then_some(form),
        temperature: None,
        ..Plan::default()
    };
    let endpoint = Endpoint {
        kind,
        base: &settings.base_url,
        key,
        model: &settings.model,
        plain,
        effort: settings.effort.as_deref(),
    };
    let Built { path, body, auth } =
        build_chat(&endpoint, &plan, settings.max_answer, false).map_err(|error| error.to_string())?;
    Ok(Request {
        url: format!("{}{path}", settings.base_url),
        body,
        headers: auth,
        kind,
        time: Duration::from_secs(settings.timeout),
    })
}

/// The status of an answer, in words. The body of a refusal is never shown.
fn refusal(status: u16) -> String {
    let why = match status {
        202 => "it is not ready yet. Ask again later",
        401 | 403 => "it refused the key. Store a new one with `vector2 secrets set advisor.key`",
        404 => "it has no such model or path. Check model and base_url in [advisor]",
        429 => "too many requests. Wait and ask again",
        400 | 413 | 422 => "it refused the request. Check the model, or allow fewer files",
        _ => "it failed. Ask again later",
    };
    format!("the AI answered with status {status}: {why}")
}

pub(crate) fn send(request: &Request) -> Result<Answered, Refused> {
    let once = || post(&request.url, &request.headers, &request.body, request.time);
    let mut result = once();
    // Again only when the server did nothing: it was busy, or nothing went out.
    let again = match &result {
        Ok(Response { status, .. }) => matches!(status, 429 | 503),
        Err(failure) => matches!(failure, Failure::Connect(_)),
    };
    if again {
        std::thread::sleep(Duration::from_millis(500));
        result = once();
    }
    let response = result.map_err(|failure| match failure {
        Failure::Connect(why) => Refused { text: format!("the AI cannot be asked: {why}"), charge: false },
        Failure::Timeout => Refused { text: "the AI did not answer in time. Raise timeout in [advisor]".into(), charge: true },
        Failure::Broken => Refused { text: "the connection to the AI broke".into(), charge: true },
    })?;
    if response.status != 200 {
        return Err(Refused { text: refusal(response.status), charge: false });
    }
    let reply = read_chat(request.kind, &response.body)
        .map_err(|_| Refused { text: "the answer of the AI cannot be read".into(), charge: true })?;
    if ["length", "max_tokens", "MAX_TOKENS"].contains(&reply.stop.as_str()) {
        return Err(Refused {
            text: "the answer was cut at its limit. Raise max_answer in [advisor], or set effort = \"low\"".into(),
            charge: true,
        });
    }
    let used = reply.usage.input.saturating_add(reply.usage.output);
    Ok(Answered { text: reply.text, used })
}
