//! "Connect an AI": the makers to choose from, and what a choice writes into
//! `vector.toml`. Only `[advisor]` changes; its limits and files stay. The key is
//! never written here.

use std::ops::Range;

use serde::Serialize;
use toml::{Table, Value};

/// The words that belong to a maker. The others in `[advisor]` are the developer's.
const WORDS: [&str; 5] = ["provider", "model", "base_url", "key", "effort"];
/// These too would be refused with Vector2 AI: it sees no files.
const NOT_BUILT_IN: [&str; 2] = ["files", "max_answer"];

#[derive(Debug, Serialize)]
pub struct Maker {
    pub id: &'static str,
    pub label: &'static str,
    /// What to know before the first question goes out.
    pub detail: &'static str,
    /// A model to begin with. Empty: the developer names one.
    pub model: &'static str,
    /// Where a key is made. Empty: no key is needed.
    pub keys: &'static str,
    /// Nothing more to ask.
    pub ready: bool,
    #[serde(skip)]
    provider: &'static str,
    #[serde(skip)]
    base_url: &'static str,
    #[serde(skip)]
    effort: &'static str,
}

impl Maker {
    /// Where its questions go: `base_url`, else the default of `[advisor]`. Empty: it
    /// takes no key. A wrong one here only makes `vector2` refuse to send the key.
    pub fn address(&self) -> &'static str {
        match (self.base_url, self.provider) {
            ("", "gemini") => "https://generativelanguage.googleapis.com/v1beta",
            ("", "anthropic") => "https://api.anthropic.com/v1",
            ("", "openai") => "https://api.openai.com/v1",
            (url, _) => url,
        }
    }
}

/// Needs no key and no name of a model, only a yes. Offered when it is open.
pub const BUILT_IN: Maker = Maker {
    id: "vector2",
    label: "Vector2 AI",
    detail: "Built in and free, no key. It knows the guides. You are asked before anything is sent.",
    model: "",
    keys: "",
    ready: true,
    provider: "vector2",
    base_url: "",
    effort: "",
};

pub const MAKERS: [Maker; 5] = [
    Maker {
        id: "gemini",
        label: "Google Gemini",
        detail: "Has a free tier. There, Google may read what is sent and use it for its products.",
        model: "gemini-3.8-flash",
        keys: "https://aistudio.google.com/apikey",
        ready: false,
        provider: "gemini",
        base_url: "",
        effort: "low",
    },
    Maker {
        id: "nvidia",
        label: "NVIDIA Nemotron",
        detail: "Has a free trial, for tests only. NVIDIA may use what is sent for its products.",
        model: "nvidia/nemotron-3.5-lightning-30b-a3b",
        keys: "https://build.nvidia.com/settings/api-keys",
        ready: false,
        provider: "openai",
        base_url: "https://integrate.api.nvidia.com/v1",
        effort: "low",
    },
    Maker {
        id: "anthropic",
        label: "Anthropic Claude",
        detail: "Paid by use.",
        model: "claude-sonnet-5-6",
        keys: "https://platform.claude.com/settings/keys",
        ready: false,
        provider: "anthropic",
        base_url: "",
        effort: "",
    },
    Maker {
        id: "openai",
        label: "OpenAI",
        detail: "Paid by use.",
        model: "",
        keys: "https://platform.openai.com/api-keys",
        ready: false,
        provider: "openai",
        base_url: "",
        effort: "",
    },
    Maker {
        id: "local",
        label: "A model on this computer",
        detail: "Ollama at port 11434. No key, and nothing leaves the computer.",
        model: "",
        keys: "",
        ready: false,
        provider: "openai",
        base_url: "http://127.0.0.1:11434/v1",
        effort: "",
    },
];

/// One replacement in `vector.toml`: bytes of the old text, and the new text there.
pub type Change = (Range<usize>, String);

const OTHER_FORM: &str = "[advisor] in vector.toml has a form that cannot be changed here. Change it by hand.";

/// The name before `=` of a line, when it is one of `WORDS`.
fn ours(line: &str) -> bool {
    line.split_once('=').is_some_and(|(name, _)| WORDS.contains(&name.trim()))
}

fn is_header(line: &str) -> bool {
    line.split('#').next().unwrap_or_default().trim() == "[advisor]"
}

/// What choosing `maker` with `model` changes in `text`. None: it is there already.
pub fn choose(text: &str, flavor: &str, maker: &Maker, model: &str) -> Result<Option<Change>, String> {
    let model = model.trim();
    if maker.ready != model.is_empty() || model.len() > 200 || model.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("The name of a model has 1 to 200 characters and no spaces.".into());
    }
    let before: Table = text.parse().map_err(|_| "vector.toml cannot be read. Correct it first.".to_owned())?;
    let own = before.get("flavors").and_then(|all| all.get(flavor)?.get("advisor"));
    if own.is_some() {
        return Err(format!("[flavors.{flavor}.advisor] in vector.toml counts for this flavor. Change it there."));
    }
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines = vec![format!("provider = \"{}\"", maker.provider)];
    if !maker.ready {
        lines.push(format!("model = {}", serde_json::Value::from(model)));
    }
    if !maker.base_url.is_empty() {
        lines.push(format!("base_url = \"{}\"", maker.base_url));
    }
    if !maker.keys.is_empty() {
        lines.push("key = \"advisor.key\"".into());
    }
    if !maker.effort.is_empty() {
        lines.push(format!("effort = \"{}\"", maker.effort));
    }
    let ours_now: String = lines.iter().flat_map(|line| [line.as_str(), end]).collect();

    let mut at = 0;
    let mut from = None;
    let mut to = text.len();
    for line in text.split_inclusive('\n') {
        let next = at + line.len();
        if from.is_some() && line.trim_start().starts_with('[') {
            to = at;
            break;
        }
        if from.is_none() && is_header(line) {
            from = Some(next);
        }
        at = next;
    }
    let (span, new) = match from {
        Some(from) => {
            let old = &text[from..to];
            let kept: String = old.split_inclusive('\n').filter(|line| !ours(line)).collect();
            let gap = if text[..from].ends_with('\n') { "" } else { end };
            (from..to, format!("{gap}{ours_now}{kept}"))
        }
        None if before.contains_key("advisor") => return Err(OTHER_FORM.into()),
        None => {
            let gap = if text.is_empty() || text.ends_with('\n') { "" } else { end };
            let space = if text.is_empty() { "" } else { end };
            (text.len()..text.len(), format!("{gap}{space}[advisor]{end}{ours_now}"))
        }
    };
    if maker.ready
        && let Some(Value::Table(own)) = before.get("advisor")
        && let Some(word) = NOT_BUILT_IN.iter().find(|word| own.contains_key(**word))
    {
        return Err(format!("Vector2 AI gets no source code. Take {word} out of [advisor] in vector.toml first."));
    }
    // The proof: only our words changed, and everything else says what it said.
    let after = format!("{}{new}{}", &text[..span.start], &text[span.end..]);
    let mut expected = before;
    let section = expected.entry("advisor").or_insert_with(|| Value::Table(Table::new()));
    let section = section.as_table_mut().ok_or(OTHER_FORM)?;
    section.retain(|word, _| !WORDS.contains(&word));
    section.extend(ours_now.parse::<Table>().map_err(|_| OTHER_FORM)?);
    if after.parse::<Table>().ok().as_ref() != Some(&expected) {
        return Err(OTHER_FORM.into());
    }
    Ok((after != text).then_some((span, new)))
}

#[cfg(test)]
mod tests {
    use super::{MAKERS, Maker, choose};

    fn maker(id: &str) -> &'static Maker {
        MAKERS.iter().find(|one| one.id == id).expect("a maker")
    }

    fn changed(text: &str, id: &str, model: &str) -> String {
        let (span, new) = choose(text, "dev", maker(id), model).expect("fits").expect("a change");
        format!("{}{new}{}", &text[..span.start], &text[span.end..])
    }

    #[test]
    fn gemini_is_added_at_the_end() {
        let text = changed("[app]\nname = \"x\"\n", "gemini", "gemini-3.8-flash");
        let want = "[app]\nname = \"x\"\n\n[advisor]\nprovider = \"gemini\"\nmodel = \"gemini-3.8-flash\"\nkey = \"advisor.key\"\neffort = \"low\"\n";
        assert_eq!(text, want);
        assert!(choose(&text, "dev", maker("gemini"), "gemini-3.8-flash").expect("fits").is_none(), "nothing twice");
    }

    #[test]
    fn another_maker_keeps_the_limits_and_the_rest() {
        let old = "[advisor] # the AI\r\nprovider = \"openai\"\r\nmodel = \"m\"\r\nbase_url = \"https://a.example/v1\"\r\n\
                   key = \"advisor.key\"\r\nday_limit = 5 # small\r\nfiles = [\r\n  \"features/**/*.py\",\r\n]\r\n\r\n[app]\r\nname = \"x\"\r\n";
        let text = changed(old, "gemini", "g");
        assert!(!text.contains("a.example"), "the old address must not get the new key: {text}");
        assert!(text.contains("day_limit = 5 # small\r\nfiles = [\r\n") && text.ends_with("[app]\r\nname = \"x\"\r\n"), "{text}");
        assert!(!text.replace("\r\n", "").contains('\n'));
        let local = changed(&text, "local", "qwen3");
        assert!(!local.contains("key =") && local.contains("127.0.0.1"), "{local}");
    }

    #[test]
    fn the_address_of_a_maker_is_the_one_the_engine_will_use() {
        for (id, address) in [
            ("gemini", "https://generativelanguage.googleapis.com/v1beta"),
            ("nvidia", "https://integrate.api.nvidia.com/v1"),
            ("anthropic", "https://api.anthropic.com/v1"),
            ("openai", "https://api.openai.com/v1"),
            ("local", "http://127.0.0.1:11434/v1"),
        ] {
            assert_eq!(maker(id).address(), address);
        }
    }

    #[test]
    fn vector2_ai_needs_nothing_and_takes_no_files() {
        let from = "[advisor]\nprovider = \"gemini\"\nmodel = \"g\"\nkey = \"advisor.key\"\nday_limit = 7\n";
        let (span, new) = choose(from, "dev", &super::BUILT_IN, "").expect("fits").expect("a change");
        assert_eq!(format!("{}{new}{}", &from[..span.start], &from[span.end..]), "[advisor]\nprovider = \"vector2\"\nday_limit = 7\n");
        assert!(choose(from, "dev", &super::BUILT_IN, "m").is_err());
        assert!(choose("[advisor]\nfiles = [\"*.py\"]\n", "dev", &super::BUILT_IN, "").unwrap_err().contains("files"));
    }

    #[test]
    fn what_cannot_be_changed_safely_is_left_alone() {
        for (text, model) in [
            ("advisor = { provider = \"gemini\" }\n", "m"),
            ("[flavors.dev.advisor]\nprovider = \"gemini\"\n", "m"),
            ("[app\n", "m"),
            ("", "a b"),
            ("", "a\nkey"),
            ("", ""),
            ("x = \"\"\"\n[advisor]\n\"\"\"\n", "m"),
        ] {
            assert!(choose(text, "dev", maker("gemini"), model).is_err(), "{text:?} {model:?}");
        }
        let quoted = changed("", "gemini", "a\"b");
        assert!(quoted.parse::<toml::Table>().is_ok(), "{quoted}");
    }
}
