//! `vector2 advise`: the problems of `check`, and what a model says about them.

use serde::{Deserialize, Serialize};
use v2_config::{AdvisorSettings, Config, Vault, redact};
use v2_llm::plan::Role;
use v2_studio_format::{Advise, Advised, AiStatus, Change, Edit, Explain, FORMAT, Place, Problem};

use crate::answer::{self, Answer, Proposed};
use crate::ask::{Request, build, send};
use crate::project::Engine;
use crate::store::Store;
use crate::{Args, address, change, files, hosted, prompt};

fn status(settings: Option<&AdvisorSettings>, store: &Store) -> AiStatus {
    let Some(settings) = settings else {
        return AiStatus { open: AdvisorSettings::open(), ..AiStatus::default() };
    };
    let asks = settings.hosted && !hosted::allowed(store, settings);
    AiStatus {
        configured: !asks,
        hosted: settings.hosted,
        open: settings.hosted || AdvisorSettings::open(),
        notice: asks.then(|| hosted::notice(settings)),
        provider: settings.provider.clone(),
        model: settings.model.clone(),
        address: settings.base_url.clone(),
        key: settings.key.clone(),
        used: store.used(),
        limit: settings.day_limit,
    }
}

/// The key: the one given on standard input, else the secret of the vault. An editor
/// adds a line with the address it keeps the key for. It is compared here, where
/// `vector.toml` was just read: a `git pull` may have changed it since the editor looked.
pub(crate) fn key(args: &Args, settings: &AdvisorSettings, given: Option<String>) -> Result<Option<String>, String> {
    // A key of the developer is for the maker they chose, never for us.
    if settings.hosted {
        return Ok(None);
    }
    let given = given.map(|key| key.trim().to_owned()).filter(|key| !key.is_empty());
    let given = match given.as_deref().and_then(|text| text.split_once('\n')) {
        Some((_, address)) if address.trim() != settings.base_url => {
            let host = settings.base_url.split('/').nth(2).unwrap_or_default();
            return Err(format!(
                "The address of the AI in vector.toml has changed to {host}. Connect it again if you trust it."
            ));
        }
        Some((key, _)) => Some(key.trim().to_owned()),
        None => given,
    };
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
            address::check(&Store::open(&args.folder)?, &args.flavor, &settings.base_url)?;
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

/// What a question needs to know: the settings, the problems and what may be sent.
pub(crate) struct Context<'a> {
    pub args: &'a Args,
    pub settings: Option<AdvisorSettings>,
    pub store: Store,
    engine: Engine<'a>,
    pub problems: Vec<Problem>,
    pub app: Option<Explain>,
    pub sent: Vec<(String, String)>,
}

impl<'a> Context<'a> {
    fn settings(args: &'a Args, out: &mut Advise) -> Result<(Option<AdvisorSettings>, Store), String> {
        if args.flavor == "release" {
            return Err("the advisor is never used in the flavor release. Use dev or uat".into());
        }
        let config = Config::open(&args.folder, &args.flavor, true).map_err(|error| error.to_string())?;
        let settings = config.advisor().map_err(|error| error.to_string())?;
        let store = Store::open(&args.folder)?;
        if let Some(yes) = args.allow {
            let ours = settings.as_ref().filter(|one| one.hosted);
            let ours = ours.ok_or("Vector2 AI is not used here: another AI is set up, it is off, or it is not open yet")?;
            hosted::allow(&store, ours, yes)?;
            out.notes.push(if yes { "Vector2 AI is allowed for this app on this computer." } else { "Vector2 AI is not allowed any more." }.into());
        }
        out.status = status(settings.as_ref(), &store);
        Ok((settings, store))
    }

    pub fn open(args: &'a Args, out: &mut Advise) -> Result<Self, String> {
        let (settings, store) = Self::settings(args, out)?;
        hide_vault(args);
        let engine = Engine { python: &args.python, target: &args.target, flavor: &args.flavor };
        let problems = engine.check(&args.folder, false)?;
        let app = settings.as_ref().filter(|_| out.status.configured || args.show).and_then(|_| engine.explain(&args.folder));
        let globs = settings.as_ref().map_or(&[][..], |one| &one.files);
        let sent = files::allowed(&args.folder, globs, &mut out.notes);
        Ok(Self { args, settings, store, engine, problems, app, sent })
    }
}

/// Every stored value of this flavor is taken out of every text that is sent.
/// A vault that cannot be opened here hides nothing more.
fn hide_vault(args: &Args) {
    let Ok(vault) = Vault::open(&args.folder, &args.flavor) else {
        return;
    };
    let names: Vec<String> = vault.names().map(str::to_owned).collect();
    for name in names {
        if let Ok(value) = vault.get(&name) {
            redact::hide(&value);
        }
    }
}

/// A change as it is kept for `--check`: what it changes and what it is for.
#[derive(Serialize, Deserialize)]
struct Kept {
    change: Proposed,
    target: Option<Problem>,
}

fn told(change: &Proposed, edits: Vec<Edit>, checked: bool) -> Change {
    let at = edits.first().map(|edit| Place {
        file: edit.file.clone(),
        line: edit.line,
        column: edit.column,
        end_column: 0,
    });
    Change { title: change.title.clone(), at, edits, checked }
}

/// The changes that fit the files. None is tried here: a check would run code
/// that a model wrote and nobody has read.
pub(crate) fn changes(context: &Context<'_>, answer: Answer, notes: &mut Vec<String>) -> Vec<Change> {
    let mut offered = Vec::new();
    let mut kept = Vec::new();
    for mut proposed in answer.changes {
        match change::plan(&proposed, &context.sent) {
            Ok((edits, _)) => {
                offered.push(told(&proposed, edits, false));
                let target = proposed.n.checked_sub(1).and_then(|at| context.problems.get(at)).cloned();
                proposed.n = 0;
                kept.push(Kept { change: proposed, target });
            }
            Err(why) => notes.push(format!("A change is not offered: {} ({why}).", proposed.title)),
        }
    }
    context.store.keep_changes(&serde_json::to_string(&kept).unwrap_or_default());
    offered
}

/// `--check N`: the developer has read change N and asks. Only this runs its code.
fn check(args: &Args, number: usize, out: &mut Advise) -> Result<(), String> {
    let context = Context::open(args, out)?;
    let kept: Vec<Kept> = context
        .store
        .changes()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let Some(one) = number.checked_sub(1).and_then(|at| kept.get(at)) else {
        return Err(format!("there is no change {number} in the last answer. Ask again"));
    };
    let (edits, texts) = change::plan(&one.change, &context.sent).map_err(str::to_owned)?;
    let target = one.target.as_ref();
    change::passes(&args.folder, &context.engine, &texts, &context.problems, target)?;
    out.changes = vec![told(&one.change, edits, true)];
    Ok(())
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
    if args.status || args.allow.is_some() {
        return Context::settings(args, out).map(|_| ());
    }
    if let Some(number) = args.check {
        return check(args, number, out);
    }
    let context = Context::open(args, out)?;
    let problems = &context.problems;
    out.problems = problems
        .iter()
        .map(|problem| Advised { problem: problem.clone(), why: String::new(), ideas: Vec::new() })
        .collect();
    let Some(settings) = &context.settings else {
        if args.show {
            return Err("no AI is set up, so nothing would be sent. Add [advisor] to vector.toml".into());
        }
        out.notes.push("No AI is set up. These are the words of the engine; add [advisor] to vector.toml for more.".into());
        return Ok(());
    };
    if let Some(notice) = out.status.notice.as_ref().filter(|_| !args.show) {
        out.notes.push(format!("{notice}\nSee it first: vector2 advise --show. Allow it: vector2 advise --allow"));
        return Ok(());
    }
    if settings.hosted {
        return ask_ours(&context, settings, args.show, out);
    }
    let asked = problems.len().min(prompt::MOST_PROBLEMS);
    let form = prompt::schema().to_string();
    let question = prompt::question(&args.folder, problems, context.app.as_ref(), &context.sent);
    let turns = vec![(Role::System, format!("{}{form}", prompt::SYSTEM)), (Role::User, question)];
    if args.show {
        let request = build(settings, Some("not-sent"), turns, Some(form), false)?;
        let body = String::from_utf8_lossy(&request.body);
        out.sent = Some(format!("POST {}\n{body}", request.url));
        return Ok(());
    }
    let key = key(args, settings, given)?;
    let request = build(settings, key.as_deref(), turns, Some(form), false)?;
    // The last look before it leaves: no stored secret is in the text.
    let body = String::from_utf8_lossy(&request.body);
    if redact::redact(&body) != body {
        return Err("the text to send holds a secret, so nothing was sent. Look with --show".into());
    }
    let answer = ask(&context.store, settings, &request, asked, &mut out.notes);
    out.status.used = context.store.used();
    take(&context, answer?, out);
    Ok(())
}

/// Vector2 AI explains the problems. When it cannot, the words of the engine stay.
fn ask_ours(context: &Context<'_>, settings: &AdvisorSettings, show: bool, out: &mut Advise) -> Result<(), String> {
    let data = prompt::data(&context.args.folder, &context.problems, context.app.as_ref(), &[]);
    let request = hosted::request(settings, data, &[], "");
    let body = String::from_utf8_lossy(&request.body);
    if show {
        out.sent = Some(format!("POST {}\n{body}", request.url));
        return Ok(());
    }
    if context.problems.is_empty() {
        return Ok(());
    }
    if redact::redact(&body) != body {
        return Err("the text to send holds a secret, so nothing was sent. Look with --show".into());
    }
    let asked = context.problems.len().min(prompt::MOST_PROBLEMS);
    let answer = ask(&context.store, settings, &request, asked, &mut out.notes);
    out.status.used = context.store.used();
    match answer {
        Ok(answer) => take(context, answer, out),
        Err(why) => out.notes.push(why),
    }
    Ok(())
}

fn take(context: &Context<'_>, answer: Answer, out: &mut Advise) {
    for said in &answer.problems {
        if let Some(one) = out.problems.get_mut(said.n - 1) {
            one.why.clone_from(&said.why);
            one.ideas.clone_from(&said.ideas);
        }
    }
    out.summary.clone_from(&answer.summary);
    out.ideas.clone_from(&answer.ideas);
    out.changes = changes(context, answer, &mut out.notes);
}
