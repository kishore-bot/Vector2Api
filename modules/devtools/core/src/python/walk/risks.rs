//! Code that opens a hole or hides a fault, whatever the framework: what runs or
//! loads text, what takes a path or an address from the client, what waits in an
//! `async def`, an error that is dropped, and state that the whole process shares.
//!
//! It knows names, not values: a client in a variable of its own is not followed.

use std::collections::HashSet;

use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use ruff_python_ast::{ExceptHandler, Expr, ExprCall, Stmt};
use ruff_text_size::{Ranged, TextRange};

use super::{Reads, Walker, dotted};
use crate::python::{Mark, Risk};

/// The function around the node.
#[derive(Default)]
pub(super) struct Function {
    waits: bool,
    /// Names that hold what the client sent, in the method of a route.
    given: HashSet<String>,
}

/// Marks of a method that a client calls.
const DOORS: [&str; 5] = ["query", "command", "stream", "session", "raw"];

const LOADS: [&str; 12] = [
    "pickle.load", "pickle.loads", "pickle.Unpickler", "cPickle.loads", "dill.load", "dill.loads", "marshal.load",
    "marshal.loads", "shelve.open", "joblib.load", "yaml.unsafe_load", "yaml.full_load",
];
const SHELLS: [&str; 5] =
    ["os.system", "os.popen", "subprocess.getoutput", "subprocess.getstatusoutput", "asyncio.create_subprocess_shell"];
const PROGRAMS: [&str; 6] = [
    "subprocess.run", "subprocess.Popen", "subprocess.call", "subprocess.check_call", "subprocess.check_output",
    "asyncio.create_subprocess_exec",
];
const PATHS: [&str; 12] = [
    "open", "io.open", "os.open", "os.remove", "os.unlink", "os.rename", "os.listdir", "os.makedirs", "pathlib.Path",
    "shutil.copy", "shutil.move", "shutil.rmtree",
];
const CLIENTS: [&str; 4] = ["urllib", "requests", "httpx", "aiohttp"];
const VERBS: [&str; 10] =
    ["urlopen", "Request", "get", "post", "put", "patch", "delete", "head", "request", "stream"];
const BLOCKS: [&str; 8] = [
    "time.sleep", "urllib.request.urlopen", "sqlite3.connect", "subprocess.run", "subprocess.call",
    "subprocess.check_call", "subprocess.check_output", "os.system",
];
const CHANGES: [&str; 12] = [
    "append", "add", "update", "setdefault", "extend", "insert", "pop", "popitem", "remove", "discard", "clear", "appendleft",
];

impl Walker<'_> {
    fn risk(&mut self, risk: Risk, what: &str, range: TextRange) {
        let around = self.open.last().map_or("", |&at| self.found.decls[at].name.as_str());
        let text = if around.is_empty() { what.to_owned() } else { format!("{what} in {around}") };
        let line = self.line(range);
        self.found.risks.push((risk, text, line));
    }

    pub(super) fn enter(&mut self, waits: bool, marks: &[Mark], fields: &[String]) {
        let door = marks.iter().any(|mark| DOORS.iter().any(|word| mark.is(word)));
        let given = fields.iter().filter(|name| door && !matches!(name.as_str(), "self" | "cls" | "caller"));
        self.functions.push(Function { waits, given: given.cloned().collect() });
    }

    fn holds_sent(&self, expr: &Expr) -> bool {
        let Some(function) = self.functions.last() else { return false };
        let mut reads = Reads::default();
        reads.visit_expr(expr);
        reads.0.iter().any(|name| function.given.contains(name))
    }

    /// `name = value`: a name made from what the client sent holds it too.
    pub(super) fn follow(&mut self, target: &Expr, value: &Expr) {
        let given = self.holds_sent(value);
        if let (Expr::Name(name), Some(function)) = (target, self.functions.last_mut()) {
            match given {
                true => function.given.insert(name.id.as_str().to_owned()),
                false => function.given.remove(name.id.as_str()),
            };
        }
    }

    pub(super) fn dangerous(&mut self, call: &ExprCall, name: &str) {
        let range = call.func.range();
        let keyword = |word: &str| call.arguments.keywords.iter().find(|one| one.arg.as_ref().is_some_and(|arg| arg == word));
        if matches!(name, "eval" | "exec" | "builtins.eval" | "builtins.exec") {
            self.risk(Risk::Eval, name, range);
        }
        let loader = || keyword("Loader").map(|one| dotted(&one.value)).unwrap_or_default();
        if LOADS.contains(&name) || name == "yaml.load" && !loader().ends_with("SafeLoader") {
            self.risk(Risk::Load, name, range);
        }
        let shell = keyword("shell").is_some_and(|one| !matches!(&one.value, Expr::BooleanLiteral(no) if !no.value));
        if SHELLS.contains(&name) || shell && name.starts_with("subprocess.") {
            self.risk(Risk::Shell, name, range);
        } else if PROGRAMS.contains(&name) {
            self.risk(Risk::Program, name, range);
        }
        let first = call.arguments.args.iter().any(|one| self.holds_sent(one))
            || call.arguments.keywords.iter().any(|one| self.holds_sent(&one.value));
        let last = name.rsplit('.').next().unwrap_or(name);
        if first && PATHS.contains(&name) {
            self.risk(Risk::Path, name, range);
        }
        let client = || {
            let imported = |one: &str| self.found.imports.iter().any(|import| import.module.split('.').next() == Some(one));
            let named = name.split('.').next().unwrap_or("");
            // `client.get(url)`, `self.http.get(url)`: named like one, in a file that has one.
            let held = name.rsplit_once('.').map_or("", |(held, _)| held).to_ascii_lowercase();
            let like = ["client", "session", "http"].iter().any(|word| held.contains(word));
            CLIENTS.contains(&named) || like && CLIENTS.iter().any(|one| imported(one))
        };
        if first && VERBS.contains(&last) && client() {
            self.risk(Risk::Url, name, range);
        }
        let blocks = BLOCKS.contains(&name) || name.starts_with("requests.");
        if blocks && self.functions.last().is_some_and(|function| function.waits) {
            self.risk(Risk::Blocks, name, range);
        }
        if let Some((held, method)) = name.rsplit_once('.')
            && !self.functions.is_empty()
            && !held.contains('.')
            && CHANGES.contains(&method)
        {
            self.changed.push((held.to_owned(), self.line(range)));
        }
    }

    /// `@query(**OPTIONS)`: nobody sees what the mark says.
    pub(super) fn hidden_words(&mut self, expr: &Expr, name: &str) {
        let Expr::Call(call) = expr else { return };
        if name.starts_with("vector2.") && call.arguments.keywords.iter().any(|one| one.arg.is_none()) {
            self.risk(Risk::Hidden, &format!("@{}", name.rsplit('.').next().unwrap_or(name)), call.range());
        }
    }

    pub(super) fn statement_risks(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Try(tried) => {
                for ExceptHandler::ExceptHandler(handler) in &tried.handlers {
                    let all = |one: &Expr| matches!(dotted(one).as_str(), "Exception" | "BaseException");
                    let wide = match handler.type_.as_deref() {
                        None => true,
                        Some(Expr::Tuple(many)) => many.elts.iter().any(all),
                        Some(one) => all(one),
                    };
                    let name = handler.name.as_ref().map(|name| name.as_str().to_owned());
                    let mut told = Told { name, found: false };
                    handler.body.iter().for_each(|one| told.visit_stmt(one));
                    if wide && !told.found {
                        self.risk(Risk::Swallowed, "except", handler.range());
                    }
                }
            }
            Stmt::Assign(assign) if self.open.is_empty() => {
                if let [Expr::Name(name)] = assign.targets.as_slice() {
                    self.shared(name.id.as_str(), &assign.value);
                }
            }
            Stmt::AnnAssign(assign) if self.open.is_empty() => {
                if let (Expr::Name(name), Some(value)) = (&*assign.target, &assign.value) {
                    self.shared(name.id.as_str(), value);
                }
            }
            Stmt::Assign(assign) => assign.targets.iter().for_each(|target| self.written(target)),
            Stmt::AugAssign(assign) => self.written(&assign.target),
            Stmt::Delete(gone) => gone.targets.iter().for_each(|target| self.written(target)),
            _ => {}
        }
    }

    /// `NAME[key] = value` in a function.
    fn written(&mut self, target: &Expr) {
        if let Expr::Subscript(one) = target
            && let Expr::Name(name) = &*one.value
            && !self.functions.is_empty()
        {
            let line = self.line(target.range());
            self.changed.push((name.id.as_str().to_owned(), line));
        }
    }

    /// A name of the module that holds what can be changed.
    fn shared(&mut self, name: &str, value: &Expr) {
        let made = ["dict", "list", "set", "defaultdict", "collections.defaultdict", "deque", "collections.deque", "Counter"];
        let changes = match value {
            Expr::Dict(_) | Expr::List(_) | Expr::Set(_) | Expr::DictComp(_) | Expr::ListComp(_) => true,
            Expr::Call(call) => made.contains(&dotted(&call.func).as_str()),
            _ => false,
        };
        if changes {
            self.globals.insert(name.to_owned());
        }
    }

    /// At the end of the file, where every name is known.
    pub(super) fn shared_state(&mut self) {
        let mut told = HashSet::new();
        for (name, line) in std::mem::take(&mut self.changed) {
            if self.globals.contains(&name) && told.insert(name.clone()) {
                self.found.risks.push((Risk::Shared, name, line));
            }
        }
    }
}

/// Whether an `except` does anything with the error: raises, logs or uses it.
struct Told {
    name: Option<String>,
    found: bool,
}

impl<'a> Visitor<'a> for Told {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        self.found |= matches!(stmt, Stmt::Raise(_));
        walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Name(one) => self.found |= Some(one.id.as_str()) == self.name.as_deref(),
            Expr::Call(call) => {
                let name = dotted(&call.func).to_ascii_lowercase();
                self.found |= name.contains("log") || name.ends_with("print_exc") || name == "print";
            }
            _ => {}
        }
        walk_expr(self, expr);
    }
}
