//! `vector2 advise`: the problems of `check`, and what a model says about them.

use std::path::Path;

use v2_config::{AdvisorSettings, Config, Vault, redact};
use v2_studio_format::{Advise, Advised, AiStatus, Change, FORMAT, Place, Problem};

use crate::answer::{self, Answer};
use crate::ask::{Request, build, send};
use crate::project::Engine;
use crate::store::Store;
use crate::{Args, change, files, prompt};

fn status(settings: Option<&AdvisorSettings>, store: &Store) -> AiStatus {
    let Some(settings) = settings else {
        return AiStatus::default();
    };
    AiStatus {
        configured: true,
        provider: settings.provider.clone(),
        model: settings.model.clone(),
        key: settings.key.clone(),
        used: store.used(),
        limit: settings.day_limit,
    }
}

/// The key: the one given on standard input, else the secret of the vault.
fn key(args: &Args, settings: &AdvisorSettings, given: Option<String>) -> Result<Option<String>, String> {
    let given = given.map(|key| key.trim().to_owned()).filter(|key| !key.is_empty());
    let key = match (given, &settings.key) {
        (Some(key), _) => Some(key),
        (None, Some(name)) => {
            let vault = Vault::open(&args.folder, &args.flavor).map_err(|error| error.to_string())?;
            if !vault.has(name) {
                return Err(format!(
                    "no key is stored. Run: vector2 secrets set {name} --flavor {}",
                    args.flavor
                ));
            }
            Some(vault.get(name).map_err(|error| error.to_string())?)
        }
        (None, None) => None,
    };
    if let Some(key) = &key {
        redact::hide(key);
    }
    Ok(key)
}

/// The answer to the same question from the store, else from the model.
fn ask(store: &Store, settings: &AdvisorSettings, request: &Request, asked: usize, notes: &mut Vec<String>) -> Result<Answer, String> {
    if let Some(text) = store.known(&request.url, &request.body) {
        notes.push("This question was asked before: the answer is from .vector/advisor/.".into());
        return answer::read(&text, asked);
    }
    // A token is about three characters; the answer may be as long as allowed.
    let most = (request.body.len() as u64 / 3).saturating_add(settings.max_answer);
    store.reserve(most, settings.day_limit)?;
    let answered = match send(request) {
        Ok(answered) => answered,
        Err(refused) => {
            if !refused.charge {
                store.settle(most, 0);
            }
            return Err(refused.text);
        }
    };
    if answered.used > 0 {
        store.settle(most, answered.used);
    }
    let answer = answer::read(&answered.text, asked)?;
    store.keep(&request.url, &request.body, &answered.text);
    Ok(answer)
}

/// Only the changes that `check` accepts in a copy.
fn changes(
    args: &Args,
    engine: &Engine<'_>,
    answer: &Answer,
    sent: &[(String, String)],
    problems: &[Problem],
    notes: &mut Vec<String>,
) -> Vec<Change> {
    let mut kept = Vec::new();
    for proposed in &answer.changes {
        let target = proposed.n.checked_sub(1).and_then(|at| problems.get(at));
        let tried = change::plan(proposed, sent).map_err(str::to_owned).and_then(|(edits, texts)| {
            change::passes(&args.folder, engine, &texts, problems, target)?;
            Ok(edits)
        });
        match tried {
            Ok(edits) => {
                let at = edits.first().map(|edit| Place {
                    file: edit.file.clone(),
                    line: edit.line,
                    column: edit.column,
                });
                kept.push(Change { title: proposed.title.clone(), at, edits });
            }
            Err(why) => notes.push(format!("A change is not offered: {} ({why}).", proposed.title)),
        }
    }
    kept
}

/// `given`: a key that was handed over on standard input.
pub fn advise(args: &Args, given: Option<String>) -> Advise {
    let mut out = Advise { format: FORMAT, ..Advise::default() };
    if let Err(why) = fill(args, given, &mut out) {
        out.error = Some(why);
    }
    out
}

fn fill(args: &Args, given: Option<String>, out: &mut Advise) -> Result<(), String> {
    if args.flavor == "release" {
        return Err("the advisor is never used in the flavor release. Use dev or uat".into());
    }
    let root: &Path = &args.folder;
    let config = Config::open(root, &args.flavor, true).map_err(|error| error.to_string())?;
    let settings = config.advisor().map_err(|error| error.to_string())?;
    let store = Store::open(root)?;
    out.status = status(settings.as_ref(), &store);
    if args.status {
        return Ok(());
    }
    let engine = Engine { python: &args.python, target: &args.target, flavor: &args.flavor };
    let problems = engine.check(root, false)?;
    out.problems = problems
        .iter()
        .map(|problem| Advised { problem: problem.clone(), why: String::new(), ideas: Vec::new() })
        .collect();
    let Some(settings) = settings else {
        if args.show {
            return Err("no AI is set up, so nothing would be sent. Add [advisor] to vector.toml".into());
        }
        out.notes.push("No AI is set up. These are the words of the engine; add [advisor] to vector.toml for more.".into());
        return Ok(());
    };
    let app = engine.explain(root);
    let sent = files::allowed(root, &settings.files, &mut out.notes);
    let asked = problems.len().min(prompt::MOST_PROBLEMS);
    let question = prompt::question(root, &problems, app.as_ref(), &sent);
    if args.show {
        let request = build(&settings, Some("not-sent"), question)?;
        let body = String::from_utf8_lossy(&request.body);
        out.sent = Some(format!("POST {}\n{body}", request.url));
        return Ok(());
    }
    let key = key(args, &settings, given)?;
    let request = build(&settings, key.as_deref(), question)?;
    // The last look before it leaves: no stored secret is in the text.
    let body = String::from_utf8_lossy(&request.body);
    if redact::redact(&body) != body {
        return Err("the text to send holds a secret, so nothing was sent. Look with --show".into());
    }
    let answer = ask(&store, &settings, &request, asked, &mut out.notes);
    out.status.used = store.used();
    let answer = answer?;
    for said in &answer.problems {
        if let Some(one) = out.problems.get_mut(said.n - 1) {
            one.why.clone_from(&said.why);
            one.ideas.clone_from(&said.ideas);
        }
    }
    out.changes = changes(args, &engine, &answer, &sent, &problems, &mut out.notes);
    out.summary = answer.summary;
    out.ideas = answer.ideas;
    Ok(())
}
