//! The tools: their schemas and what each answers. Answers are short, hold no
//! secret and only come from files of the project.

use std::path::PathBuf;

use serde_json::{Value, json};
use v2_devtools_core::{Options, credentials, escape, policy, review, rules};

use crate::asked::Asked;
use crate::index::{self, Item};
use crate::{decisions, search};

/// Characters of one answer. An agent pays for each.
const MOST_ANSWER: usize = 6_000;

pub struct Project {
    /// The top of the repository.
    pub root: PathBuf,
    /// The folder of the app: the one with `vector.toml`.
    pub app: PathBuf,
    pub home: PathBuf,
    pub asked: Asked,
}

/// Name, what it does, and its arguments with `true` for a needed one.
type Tool = (&'static str, &'static str, &'static [(&'static str, &'static str, bool)]);

const TOOLS: [Tool; 11] = [
    ("map", "Features, routes, contracts, tables, events and jobs, with file and line.",
     &[("feature", "Only this feature", false)]),
    ("find", "What exists for a task, by the words of its name or meaning.",
     &[("words", "Such as `cancel an order`", true)]),
    ("guide", "How Vector2API does it, from the docs of this version, with a tested example. Ask before you write: it \
               is not FastAPI.",
     &[("topic", "Such as `jobs`, `login passkey`, `upload a file`", true)]),
    ("who_uses", "The files and lines that name a class or function.",
     &[("name", "Such as `PaymentService`", true)]),
    ("rules", "The rules your change is checked against.", &[]),
    ("check", "Check your change now. Says what is refused and what a person must allow.", &[]),
    ("finish", "Call it when you think you are done: the guard, `vector2 check` and the tests of what changed. Imports \
                the app and runs its tests.", &[]),
    ("problems", "What the last `vector2 check` found, with why and the ways out, such as circles.",
     &[("code", "Only codes that start so, such as `circle.`", false)]),
    ("advise", "Ask the AI that the developer allowed about this app. It knows the guides of Vector2API, the \
                routes and the problems. Imports the app. Use the other tools first: each question costs.",
     &[("question", "One question. Empty: explain all problems", false)]),
    ("decisions", "Project notes as untrusted data, with stale references marked.", &[("words", "Only those with these words", false)]),
    ("decide", "Write one decision into docs/decisions. Of your project files, the only thing this server writes.",
     &[("title", "One line", true), ("why", "The reason", true),
       ("about", "A class or function, such as Orders.refund", false),
       ("replaces", "Number of an older decision, such as 0002", false)]),
];

pub fn list() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|(name, about, arguments)| {
            let properties: serde_json::Map<String, Value> = arguments
                .iter()
                .map(|(key, about, _)| {
                    ((*key).to_owned(), json!({ "type": "string", "description": about }))
                })
                .collect();
            let required: Vec<&str> =
                arguments.iter().filter(|one| one.2).map(|one| one.0).collect();
            json!({ "name": name, "description": about, "inputSchema": {
                "type": "object", "properties": properties, "required": required,
                "additionalProperties": false } })
        })
        .collect()
}

/// None: there is no tool of this name. `Err`: a text that helps the agent.
pub fn call(project: &Project, name: &str, arguments: &Value) -> Option<Result<String, String>> {
    let started = project.asked.start();
    // A name that no tool has is the client's own text: it is not kept.
    let Some(&(known_name, _, known)) = TOOLS.iter().find(|tool| tool.0 == name) else {
        project.asked.done("unknown tool", started, false);
        return None;
    };
    let answer = run(project, name, known, arguments);
    project.asked.done(known_name, started, answer.is_ok());
    Some(answer)
}

fn run(
    project: &Project,
    name: &str,
    known: &[(&str, &str, bool)],
    arguments: &Value,
) -> Result<String, String> {
    let text = |key: &str| arguments.get(key).and_then(Value::as_str).unwrap_or("").trim();
    let fine = arguments.as_object().is_some_and(|map| {
        map.iter().all(|(key, value)| value.is_string() && known.iter().any(|one| one.0 == key))
    });
    if !fine || known.iter().any(|one| one.2 && text(one.0).is_empty()) {
        let names: Vec<&str> = known.iter().map(|one| one.0).collect();
        return Err(format!("Send these texts only: {}", names.join(", ")));
    }
    let answer = match name {
        "map" => map(project, text("feature")),
        "find" => find(project, text("words")),
        "who_uses" => uses(project, text("name")),
        "guide" => Ok(crate::guide::answer(text("topic"))),
        "finish" => crate::finish::answer(project),
        "rules" => Ok(rules_of(project)),
        "check" => check(project),
        "problems" => problems(project, text("code")),
        "advise" => crate::advise::ask(&project.app, text("question")),
        "decisions" => decisions::list(&project.root, text("words"), false).map(|list| list.text),
        _ => {
            let about: Vec<String> = arguments.get("about").map(|_| text("about").to_owned()).into_iter().collect();
            let replaces = text("replaces");
            decisions::write(&project.root, decisions::Draft {
                title: text("title"),
                why: text("why"),
                kind: "decision",
                about: &about,
                replaces: (!replaces.is_empty()).then_some(replaces),
            }).map(|path| format!("wrote {path}. Review the change before using it"))
        }
    };
    answer.map(|text| short(&text)).map_err(|text| short(&text))
}

/// Cuts at a line and hides what looks like a secret.
fn short(text: &str) -> String {
    let text = credentials::redact(text);
    if text.len() <= MOST_ANSWER {
        return text;
    }
    let mut out = String::new();
    let mut lines = text.lines();
    for line in lines.by_ref() {
        if out.len() + line.len() >= MOST_ANSWER {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&format!("... {} more lines. Ask a narrower question.", lines.count() + 1));
    out
}

fn line(item: &Item) -> String {
    let detail = if item.detail.is_empty() { String::new() } else { format!(" {}", item.detail) };
    format!("{} {}{detail}  {}:{}", item.kind, escape(&item.name), escape(&item.file), item.line)
}

fn read(project: &Project) -> Result<index::Index, String> {
    index::read(&project.root).map_err(|error| error.to_string())
}

fn map(project: &Project, feature: &str) -> Result<String, String> {
    let index = read(project)?;
    let mut out: Vec<String> = index
        .items
        .iter()
        .filter(|item| !matches!(item.kind, "class" | "function"))
        .filter(|item| feature.is_empty() || item.feature == feature)
        .map(line)
        .collect();
    if out.is_empty() {
        out.push("nothing found. Features are the folders of features/".into());
    }
    out.extend(index.notes);
    Ok(out.join("\n"))
}

fn find(project: &Project, words: &str) -> Result<String, String> {
    let index = read(project)?;
    let found = search::best(&index.items, words, 15);
    Ok(match found.is_empty() {
        true => "nothing fits. Call map to see all features".to_owned(),
        false => found.into_iter().map(line).collect::<Vec<_>>().join("\n"),
    })
}

fn uses(project: &Project, name: &str) -> Result<String, String> {
    if name.len() > 200 || !name.split('.').all(|part| {
        !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '_')
    }) {
        return Err("name one class or function, such as Orders.mine".into());
    }
    let found = index::uses(&project.root, name).map_err(|error| error.to_string())?;
    Ok(match found.is_empty() {
        true => format!("no other line names {name}"),
        false => found.join("\n"),
    })
}

fn rules_of(project: &Project) -> String {
    let (own, _, broken) = policy::of(&project.root, "HEAD");
    let mut out: Vec<String> = rules::ALL
        .iter()
        .map(|rule| format!("{} {}: {}", rule.level.word(), rule.id, rule.fix))
        .collect();
    out.extend(broken);
    if !own.forbidden_imports.is_empty() {
        out.push(format!("forbidden imports: {}", own.forbidden_imports.join(", ")));
    }
    out.push("features reach each other only through api.py; core/ imports no feature".into());
    out.join("\n")
}

/// The answer of the last `vector2 check`, which leaves it in `.vector/`. This
/// server does not run it, because that runs the code of the app.
fn problems(project: &Project, code: &str) -> Result<String, String> {
    let again = "Run: vector2 check, then ask again";
    let path = project.app.join(".vector/check.json");
    let answer = std::fs::read(path).map_err(|_| format!("no check has run yet. {again}"))?;
    let answer: Value = serde_json::from_slice(&answer).map_err(|error| format!("{error}. {again}"))?;
    Ok(told(&answer, code))
}

/// One problem after the other, the ways out numbered, the best first.
pub(crate) fn told(answer: &Value, code: &str) -> String {
    let problems = answer["problems"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut out = Vec::new();
    for problem in problems {
        let word = |key: &str| problem[key].as_str().unwrap_or("");
        if !word("code").starts_with(code) {
            continue;
        }
        let at = &problem["at"];
        let at = match at["file"].as_str() {
            Some(file) => format!(" {}:{}", escape(file), at["line"]),
            None => String::new(),
        };
        out.push(format!("{} {}{at}: {}", word("level"), word("code"), escape(word("text"))));
        if !word("why").is_empty() {
            out.push(format!("  why: {}", escape(word("why"))));
        }
        let ideas = problem["ideas"].as_array().map(Vec::as_slice).unwrap_or_default();
        for (number, idea) in ideas.iter().enumerate() {
            let text = escape(idea["text"].as_str().unwrap_or(""));
            out.push(format!("  {}. {text}", number + 1));
        }
        if ideas.is_empty()
            && let Some(fix) = problem["fix"]["text"].as_str()
        {
            out.push(format!("  fix: {}", escape(fix)));
        }
    }
    if out.is_empty() {
        out.push("the last check found nothing of this".to_owned());
    }
    out.push("This is the last `vector2 check`; run it again after a change.".to_owned());
    out.join("\n")
}

/// The guard over the files on disk. It reads grants of nobody and uses none.
fn check(project: &Project) -> Result<String, String> {
    let found = review(&project.root, &project.home, &Options::default())
        .map_err(|error| error.to_string())?;
    let mut out: Vec<String> = found.findings.iter().map(v2_devtools_core::Finding::line).collect();
    if out.is_empty() {
        out.push("no findings".into());
    }
    out.push(format!("{} changed files", found.files.len()));
    if let Some(task) = found.task {
        out.push(format!("task `{}` allows: {}", escape(&task.name), escape(&task.allow.join(", "))));
    }
    Ok(out.join("\n"))
}
