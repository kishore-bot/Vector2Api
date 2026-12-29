//! The request to the model and its answer, for each provider, with a time limit
//! and one retry.

use std::time::Duration;

use v2_config::AdvisorSettings;
use v2_llm::kind::Kind;
use v2_llm::plan::{Item, Plan, Role};
use v2_llm::{Built, Endpoint, build_chat, read_chat};

use crate::hosted;
use crate::http::{Failure, Piece, Response, post, stream};
use crate::reader::Reader;

/// What is sent: the address and the body. The key is in the headers only.
pub(crate) struct Request {
    pub url: String,
    pub body: Vec<u8>,
    pub headers: Vec<(&'static str, String)>,
    pub kind: Kind,
    pub time: Duration,
    /// It goes to Vector2 AI in its own form.
    pub hosted: bool,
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

fn kind_of(settings: &AdvisorSettings) -> Result<Kind, String> {
    Kind::parse(&settings.provider).ok_or_else(|| "the provider is not known".to_owned())
}

/// The messages as `(role, text)`, the system first. `form`: the schema that the
/// answer must have. `key` empty: only for showing, or a server on this computer.
pub(crate) fn build(
    settings: &AdvisorSettings,
    key: Option<&str>,
    messages: Vec<(Role, String)>,
    form: Option<String>,
    streamed: bool,
) -> Result<Request, String> {
    let kind = kind_of(settings)?;
    // Servers other than the first of that form know only its basic words.
    let plain = kind == Kind::OpenAi && !settings.base_url.starts_with("https://api.openai.com/");
    let text = |(role, text)| Item::Text { role, text, cache: false };
    let plan = Plan {
        items: messages.into_iter().map(text).collect(),
        // The third takes no schema here; the form is in the words and is checked here.
        schema: form.filter(|_| kind != Kind::Anthropic),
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
        build_chat(&endpoint, &plan, settings.max_answer, streamed).map_err(|error| error.message().to_owned())?;
    Ok(Request {
        url: format!("{}{path}", settings.base_url),
        body,
        headers: auth,
        kind,
        time: Duration::from_secs(settings.timeout),
        hosted: false,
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

fn failed(failure: Failure) -> Refused {
    match failure {
        Failure::Connect(why) => Refused { text: format!("the AI cannot be asked: {why}"), charge: false },
        Failure::Timeout => Refused { text: "the AI did not answer in time. Raise timeout in [advisor]".into(), charge: true },
        Failure::Broken => Refused { text: "the connection to the AI broke".into(), charge: true },
    }
}

/// Again only when the server did nothing: it was busy, or nothing went out.
fn twice<T>(once: &mut dyn FnMut() -> Result<T, Failure>, status: fn(&T) -> u16) -> Result<T, Failure> {
    let result = once();
    let again = match &result {
        Ok(answer) => matches!(status(answer), 429 | 503),
        Err(failure) => matches!(failure, Failure::Connect(_)),
    };
    if !again {
        return result;
    }
    std::thread::sleep(Duration::from_millis(500));
    once()
}

fn whole(kind: Kind, body: &[u8]) -> Result<Answered, Refused> {
    let reply = read_chat(kind, body)
        .map_err(|_| Refused { text: "the answer of the AI cannot be read".into(), charge: true })?;
    if cut(&reply.stop) {
        return Err(Refused { text: CUT.into(), charge: true });
    }
    let used = reply.usage.input.saturating_add(reply.usage.output);
    Ok(Answered { text: reply.text, used })
}

const CUT: &str = "the answer was cut at its limit. Raise max_answer in [advisor], or set effort = \"low\"";

fn cut(stop: &str) -> bool {
    ["length", "max_tokens", "MAX_TOKENS"].contains(&stop)
}

pub(crate) fn send(request: &Request) -> Result<Answered, Refused> {
    if request.hosted {
        return hosted::send(request, &mut |_| {});
    }
    let mut once = || post(&request.url, &request.headers, &request.body, request.time);
    let response: Response = twice(&mut once, |answer| answer.status).map_err(failed)?;
    if response.status != 200 {
        return Err(Refused { text: refusal(response.status), charge: false });
    }
    whole(request.kind, &response.body)
}

/// As `send`, but each part of the text goes to `told` as it comes. A server that
/// does not stream answers in one part.
pub(crate) fn send_streamed(request: &Request, told: &mut dyn FnMut(&str)) -> Result<Answered, Refused> {
    if request.hosted {
        return hosted::send(request, told);
    }
    let mut reader = Reader::new(request.kind);
    let mut raw = Vec::new();
    let mut once = || {
        let piece: &mut Piece<'_> = &mut |bytes| {
            if raw.len() < 1 << 20 {
                raw.extend_from_slice(bytes);
            }
            reader.feed(bytes, told)
        };
        stream(&request.url, &request.headers, &request.body, request.time, piece)
    };
    let (status, events) = twice(&mut once, |answer| answer.0).map_err(failed)?;
    if status != 200 {
        return Err(Refused { text: refusal(status), charge: false });
    }
    if !events {
        let answered = whole(request.kind, &raw)?;
        told(&answered.text);
        return Ok(answered);
    }
    reader.end()
}
