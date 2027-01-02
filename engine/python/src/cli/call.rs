//! `vector2 call`: one request to a route of the app, in dev only, through the
//! engine's own checks of who may enter. The request goes over HTTP/3 to a
//! server on this computer: the one of `--url`, or one that is started for this
//! request alone. The token is read from VECTOR_TOKEN and is never printed.
//! With VECTOR2_DPOP_KEY, the file of a key, each request carries a DPoP proof.

mod dpop;
mod form;
mod request;

use std::io::{IsTerminal as _, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use pyo3::exceptions::PyKeyboardInterrupt;
use pyo3::prelude::*;
use pyo3::types::{PyCFunction, PyDict, PyTuple};
use v2_cli::{Asked, Call};
use v2_config::Config;
use v2_studio_format::{Call as Answer, FORMAT};

use self::request::{Request, fill, send};
use super::check::{of_failure, redacted};
use super::load::load;
use super::{Failed, Outcome, set_flavor};
use crate::errors::{StartupError, from_core};
use crate::host::{App, seal};

const TOKEN: &str = "VECTOR_TOKEN";
/// The most bytes that the body on standard input may have.
const MOST_BODY: u64 = 8 << 20;

pub(super) fn call_app(py: Python<'_>, asked: Call) -> Outcome {
    let json = asked.json;
    match answer(py, &asked) {
        Ok(answer) => {
            print_answer(py, &answer, json)?;
            Ok(0)
        }
        Err(Failed::Raise(error)) if error.is_instance_of::<PyKeyboardInterrupt>(py) => {
            Err(Failed::Raise(error))
        }
        Err(failed) if json => {
            let folder = asked.target.folder();
            let text = match &failed {
                Failed::Say(text) => redacted(text),
                Failed::Raise(_) => of_failure(py, &failed, &folder).text,
            };
            let answer = Answer { format: FORMAT, error: Some(text), ..Answer::default() };
            print_answer(py, &answer, true)?;
            Ok(1)
        }
        Err(failed) => Err(failed),
    }
}

fn answer(py: Python<'_>, asked: &Call) -> Result<Answer, Failed> {
    // Before anything of the app is read or run.
    if asked.flavor != "dev" {
        return Err(Failed::Say(format!(
            "vector2 call works in dev only, not in {}. Remove --flavor",
            asked.flavor
        )));
    }
    let environ = py.import("os")?.getattr("environ")?;
    // Out of the environment before the app is imported, so its code and the
    // programs that it starts do not see it.
    let token: Option<String> = environ.call_method1("pop", (TOKEN, py.None()))?.extract()?;
    let token = token.filter(|token| !token.is_empty());
    let folder = asked.target.folder();
    let folder = std::path::absolute(&folder).unwrap_or(folder);
    set_flavor(py, "dev")?;
    // A server that runs already needs no secret from this process.
    if asked.url.is_some() {
        seal();
    }
    let needs_app = asked.url.is_none() || matches!(asked.asked, Asked::Handler { .. });
    let app = needs_app.then(|| load(py, &asked.target)).transpose()?;
    let (method, path) = match (&asked.asked, &app) {
        (Asked::Route { method, path }, _) => (method.clone(), path.clone()),
        (Asked::Handler { name, values }, Some(app)) => {
            let routes: Vec<(String, String, String)> = app.call_method0("routes")?.extract()?;
            fill(&routes, name, values).map_err(Failed::Say)?
        }
        (Asked::Handler { .. }, None) => unreachable!("a name loads the app"),
    };
    // Only now, and not for a read: a pipe that nobody closes would keep a
    // `GET` waiting.
    let (content_type, body) = match method.as_str() {
        "GET" | "HEAD" => (None, Vec::new()),
        _ if !asked.form.is_empty() => {
            let (kind, body) = form::built(&asked.form, MOST_BODY).map_err(Failed::Say)?;
            (Some(kind), body)
        }
        _ => (None, py.detach(input).map_err(Failed::Say)?),
    };
    let ca = certificate(&folder)?;
    let key = std::env::var_os(dpop::KEY).filter(|file| !file.is_empty());
    let key = key.map(|file| dpop::key(Path::new(&file)).map_err(Failed::Say)).transpose()?;
    let cookies: Vec<String> = asked.cookies.iter().map(|(name, value)| format!("{name}={value}")).collect();
    let mut headers = asked.headers.clone();
    if !cookies.is_empty() {
        headers.push(("cookie".to_owned(), cookies.join("; ")));
    }
    let request = Request { method, path, content_type, body, token, ca, key, headers, wait: asked.wait };
    match (&asked.url, app) {
        (Some(url), _) => py.detach(|| send(url, &request)).map_err(Failed::Say),
        (None, Some(app)) => served(py, &app, request),
        (None, None) => unreachable!("without --url the app is loaded"),
    }
}

/// The body: standard input, when something is put there.
fn input() -> Result<Vec<u8>, String> {
    let stdin = std::io::stdin();
    let mut body = Vec::new();
    if stdin.is_terminal() {
        return Ok(body);
    }
    stdin
        .lock()
        .take(MOST_BODY + 1)
        .read_to_end(&mut body)
        .map_err(|error| format!("cannot read standard input: {error}"))?;
    if body.len() as u64 > MOST_BODY {
        return Err(format!("the body on standard input has more than {MOST_BODY} bytes"));
    }
    Ok(body)
}

/// The certificate of the dev server: `[server] cert`, else the one that dev
/// makes for itself. Nothing else is trusted.
fn certificate(folder: &Path) -> Result<PathBuf, Failed> {
    let mut config = Config::open(folder, "dev", true).map_err(from_core)?;
    let server = config.server().map_err(from_core)?;
    Ok(server.cert.unwrap_or_else(|| folder.join(".vector").join("cert.pem")))
}

/// Starts the app on a free port of this computer, sends, and stops it.
fn served(py: Python<'_>, app: &Bound<'_, App>, request: Request) -> Result<Answer, Failed> {
    type Kept = Arc<Mutex<Option<Result<Answer, String>>>>;
    let kept = Kept::default();
    let into = kept.clone();
    let once = PyCFunction::new_closure(
        py,
        None,
        None,
        move |args: &Bound<'_, PyTuple>, _: Option<&Bound<'_, PyDict>>| -> PyResult<()> {
            let url: String = args.get_item(0)?.extract()?;
            // Without the GIL: the handler needs it to answer.
            let answer = args.py().detach(|| send(&url, &request));
            *into.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
            Ok(())
        },
    )?;
    py.import("vector2._loop")?.call_method1("run_once", (app, once))?;
    let answer = kept.lock().unwrap_or_else(PoisonError::into_inner).take();
    match answer {
        Some(answer) => answer.map_err(Failed::Say),
        None => Err(Failed::Raise(StartupError::new_err("the app stopped before the request was sent"))),
    }
}

fn print_answer(py: Python<'_>, answer: &Answer, json: bool) -> Result<(), Failed> {
    // What the app printed comes first.
    let flushed = py.import("sys").and_then(|sys| sys.getattr("stdout")?.call_method0("flush"));
    if let Err(error) = flushed {
        error.print(py);
    }
    if json {
        let line = serde_json::to_string(answer).map_err(|error| Failed::Say(error.to_string()))?;
        println!("\n{line}");
        return Ok(());
    }
    println!("{} in {:.1} ms", answer.status, answer.time_ms);
    for step in answer.way.iter().filter(|_| answer.status >= 400) {
        let mark = if step.ok { "ok" } else { "REFUSED" };
        println!("  {:<11}{mark:<9}{}", step.step, step.said);
    }
    for header in &answer.headers {
        println!("{}: {}", header.name, header.value);
    }
    println!("\n{}", answer.body);
    if answer.cut {
        println!("(the body is longer; the rest is not shown)");
    }
    Ok(())
}
