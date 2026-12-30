//! Whether a change is plain code of the app. What is known is allowed: imports
//! are read on the whole new text of each file, and of a standard module only the
//! names of a table. A list of words that reach the computer is the second wall.

use std::collections::{BTreeMap, BTreeSet};

use crate::tokens::{Kind, Statement, Token, statements};

/// Modules of the app and of the engine: every name without `_`.
const OWN: [&str; 3] = ["vector2", "features", "core"];
/// Standard modules that a change may import, and the only names of each.
const STANDARD: [(&str, &str); 8] = [
    ("typing", "Annotated Any AsyncGenerator AsyncIterable AsyncIterator Awaitable Callable ClassVar Coroutine Dict \
                Final Generator Generic Iterable Iterator List Literal Mapping Never NewType NoReturn NotRequired \
                Optional Protocol Required Self Sequence Set Tuple TypeAlias TypeVar Union cast overload override"),
    ("dataclasses", "FrozenInstanceError InitVar KW_ONLY asdict astuple dataclass field fields replace"),
    ("datetime", "UTC date datetime time timedelta timezone tzinfo"),
    ("decimal", "Decimal InvalidOperation ROUND_CEILING ROUND_DOWN ROUND_FLOOR ROUND_HALF_EVEN ROUND_HALF_UP ROUND_UP"),
    ("enum", "Enum Flag IntEnum IntFlag StrEnum auto unique"),
    ("uuid", "NAMESPACE_DNS NAMESPACE_URL UUID uuid1 uuid3 uuid4 uuid5 uuid6 uuid7 uuid8"),
    ("collections", "ChainMap Counter OrderedDict defaultdict deque"),
    ("collections.abc", "AsyncGenerator AsyncIterable AsyncIterator Awaitable Callable Collection Container Coroutine \
                         Generator Hashable Iterable Iterator Mapping MutableMapping MutableSequence MutableSet \
                         Sequence Set"),
];
/// Words that reach the computer. A change with one of them is not tried.
const REFUSED: [&str; 53] = [
    "exec", "eval", "compile", "open", "getattr", "setattr", "globals", "locals", "vars", "os",
    "sys", "subprocess", "shutil", "socket", "pathlib", "importlib", "builtins", "ctypes",
    "breakpoint", "coding", "system", "popen", "input", "memoryview", "delattr", "dir", "inspect",
    "types", "machinery", "bltns", "create_subprocess_shell", "create_subprocess_exec",
    "subprocess_shell", "subprocess_exec", "asyncio", "posix", "multiprocessing", "tempfile",
    "pickle", "runpy", "httpx", "urllib", "get_type_hints", "get_annotations", "make_dataclass",
    "ForwardRef", "evaluate_forward_ref", "annotationlib", "FileIO", "open_code", "FileHandler", "Path", "help",
];
/// Standard modules that the engine and its modules import: not to be had through them.
const FOREIGN: [&str; 24] = [
    "argparse", "array", "ast", "base64", "contextlib", "contextvars", "dis", "functools", "io", "itertools", "json",
    "logging", "pytest", "random", "re", "secrets", "signal", "textwrap", "time", "traceback", "urllib", "uvloop",
    "weakref", "inspect",
];
/// Modules that are refused also after a dot, as in `vector2.hooks.weakref`, when
/// the name is rarely the name of a field.
const THROUGH: [&str; 7] = ["contextlib", "contextvars", "functools", "logging", "textwrap", "traceback", "weakref"];
/// Standard modules of the table that after a dot are only used as the table says.
const MEMBERS: [&str; 5] = ["typing", "dataclasses", "collections", "enum", "decimal"];
/// How the names of a frame, a generator or its code begin.
const INSIDE: [&str; 6] = ["gi_", "cr_", "ag_", "tb_", "f_", "co_"];

/// Whether a piece of new text has no word that reaches the computer.
pub(crate) fn harmless(text: &str) -> bool {
    let odd = |byte: u8| byte < b' ' && !matches!(byte, b'\n' | b'\r' | b'\t');
    if !text.is_ascii() || text.contains("__") || text.bytes().any(odd) {
        return false;
    }
    text.split(['\n', '\r', ';']).all(|line| {
        let words = line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
        let found: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
        let hidden = |word: &str| {
            (word.starts_with('_') && word != "_") || INSIDE.iter().any(|start| word.starts_with(start))
        };
        if found.iter().any(|word| REFUSED.contains(word) || hidden(word)) {
            return false;
        }
        match found.iter().position(|word| *word == "import") {
            None => true,
            // `from X import ...` or `import X`: the first name after the word.
            Some(at) => {
                let from = found.first() == Some(&"from");
                let named = found.get(if from { 1 } else { at + 1 });
                let several = !from && line.contains(',');
                !several && named.is_some_and(|name| OWN.contains(name) || table(name).is_some())
            }
        }
    })
}

fn table(module: &str) -> Option<&'static str> {
    STANDARD.iter().find(|one| one.0 == module).map(|one| one.1)
}

fn listed(module: &str, name: &str) -> bool {
    table(module).is_some_and(|names| names.split_whitespace().any(|one| one == name))
}

/// One name of one import statement.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Import {
    module: String,
    /// None for `import module`.
    name: Option<String>,
    alias: Option<String>,
    lazy: bool,
}

impl Import {
    fn own(&self) -> bool {
        self.module.split('.').next().is_some_and(|root| OWN.contains(&root))
    }

    /// The name that it gives to the file.
    fn bound(&self) -> &str {
        let first = || self.module.split('.').next().unwrap_or_default();
        self.alias.as_deref().or(self.name.as_deref()).unwrap_or_else(first)
    }

    fn allowed(&self) -> bool {
        if self.lazy || matches!(self.alias.as_deref(), Some("Annotated" | "Literal")) {
            return false;
        }
        match &self.name {
            Some(name) if name == "*" => false,
            Some(name) if self.own() => !FOREIGN.contains(&name.as_str()),
            Some(name) => self.alias.is_none() && listed(&self.module, name),
            None => self.own() || (self.alias.is_none() && table(&self.module).is_some()),
        }
    }
}

/// `a.b.c` from `at` on.
fn dotted(code: &[Token], at: &mut usize) -> Option<String> {
    let mut name = String::new();
    loop {
        let part = code.get(*at).filter(|one| one.kind == Kind::Name && one.text != "import")?;
        name.push_str(&part.text);
        *at += 1;
        if !code.get(*at).is_some_and(|one| one.is(".")) {
            return Some(name);
        }
        name.push('.');
        *at += 1;
    }
}

/// The imports of a statement, none when it is no import.
fn imports(code: &[Token]) -> Result<Vec<Import>, ()> {
    if !code.iter().any(|one| one.kind == Kind::Name && one.text == "import") {
        return Ok(Vec::new());
    }
    let lazy = code.first().is_some_and(|one| one.is("lazy"));
    let mut at = usize::from(lazy);
    let from = code.get(at).is_some_and(|one| one.is("from"));
    if !from && !code.get(at).is_some_and(|one| one.is("import")) {
        return Err(());
    }
    at += 1;
    let mut module = String::new();
    if from {
        while let Some(dots) = code.get(at).filter(|one| one.is(".") || one.is("...")) {
            module.push_str(&dots.text);
            at += 1;
        }
        if code.get(at).is_some_and(|one| !one.is("import")) {
            module.push_str(&dotted(code, &mut at).ok_or(())?);
        }
        if !code.get(at).is_some_and(|one| one.is("import")) {
            return Err(());
        }
        at += 1;
    }
    let bracket = from && code.get(at).is_some_and(|one| one.is("("));
    at += usize::from(bracket);
    let mut found = Vec::new();
    loop {
        let star = from && code.get(at).is_some_and(|one| one.is("*"));
        let named = if star {
            at += 1;
            "*".to_owned()
        } else {
            dotted(code, &mut at).ok_or(())?
        };
        let mut alias = None;
        if code.get(at).is_some_and(|one| one.is("as")) {
            at += 1;
            alias = Some(dotted(code, &mut at).ok_or(())?);
        }
        found.push(match from {
            true => Import { module: module.clone(), name: Some(named), alias, lazy },
            false => Import { module: named, name: None, alias, lazy },
        });
        if !code.get(at).is_some_and(|one| one.is(",")) {
            break;
        }
        at += 1;
        if bracket && code.get(at).is_some_and(|one| one.is(")")) {
            break;
        }
    }
    if bracket {
        if !code.get(at).is_some_and(|one| one.is(")")) {
            return Err(());
        }
        at += 1;
    }
    if at == code.len() { Ok(found) } else { Err(()) }
}

/// The types that a statement writes down.
#[derive(Default)]
struct Types<'a> {
    names: Vec<&'a str>,
    places: BTreeSet<usize>,
    /// One holds a text or a call: the engine runs a text there as code.
    runs: bool,
}

fn annotations(code: &[Token]) -> Types<'_> {
    let first = |word: &str| code.first().is_some_and(|one| one.is(word));
    let header = first("def") || (first("async") && code.get(1).is_some_and(|one| one.is("def")));
    let mut types = Types::default();
    let (mut assigned, mut lambda) = (false, false);
    for (at, token) in code.iter().enumerate() {
        assigned |= token.depth == 0 && token.is("=");
        lambda = !token.is(",") && (lambda || token.is("lambda"));
        let parameter = header && token.depth == 1;
        let target = token.depth == 0 && !assigned && !header;
        if !(token.is("->") || (token.is(":") && !lambda && (parameter || target))) {
            continue;
        }
        // Open `[` of the type: whether what follows is no type.
        let mut frames: Vec<bool> = Vec::new();
        for (next, one) in code.iter().enumerate().skip(at + 1) {
            let level = one.depth == token.depth;
            let ends = one.is("=") || one.is(",") || one.is(":") || one.is(")");
            if one.depth < token.depth || (level && ends) {
                break;
            }
            types.places.insert(next);
            let before = &code[next - 1];
            let free = frames.contains(&true);
            if one.is("[") {
                frames.push(before.is("Literal"));
            } else if one.is("]") {
                frames.pop();
            } else if one.is(",") {
                let annotated = next_open(code, next).is_some_and(|open| code[open - 1].is("Annotated"));
                if let Some(last) = frames.last_mut() {
                    *last |= annotated;
                }
            } else if !free {
                let call = one.is("(") && (before.kind != Kind::Sign || before.is(")") || before.is("]"));
                types.runs |= one.kind == Kind::Text || call;
                if one.kind == Kind::Name {
                    types.names.push(one.text.as_str());
                }
            }
        }
    }
    types
}

/// The bracket that is open around the token at `at`.
fn next_open(code: &[Token], at: usize) -> Option<usize> {
    let depth = code[at].depth.checked_sub(1)?;
    (1..at).rev().find(|open| code[*open].depth == depth)
}

/// The names that a statement gives a value.
fn assigned<'a>(code: &'a [Token], types: &BTreeSet<usize>) -> Vec<&'a str> {
    let last = code.iter().rposition(|one| one.depth == 0 && one.kind == Kind::Sign && is_assign(&one.text));
    let case = code.first().is_some_and(|one| one.is("case"));
    let mut after_for = false;
    let mut found = Vec::new();
    for (at, one) in code.iter().enumerate() {
        after_for = one.is("for") || (after_for && !one.is("in"));
        let target = last.is_some_and(|last| at < last) && !types.contains(&at);
        let walrus = code.get(at + 1).is_some_and(|next| next.is(":="));
        let after_as = at > 0 && code[at - 1].is("as");
        if one.kind == Kind::Name && (target || walrus || after_as || after_for || case) {
            found.push(one.text.as_str());
        }
    }
    found
}

/// The parameter names of a `def`: a default gives each of them a value.
fn parameters(code: &[Token]) -> Vec<&str> {
    let header = code.first().is_some_and(|one| one.is("def"))
        || (code.first().is_some_and(|one| one.is("async")) && code.get(1).is_some_and(|one| one.is("def")));
    if !header {
        return Vec::new();
    }
    fn named(pair: &[Token]) -> Option<&str> {
        let before = &pair[0];
        let starts = before.is("(") || before.is(",") || before.is("*") || before.is("**");
        let inside = before.depth + usize::from(before.is("("));
        (starts && inside == 1 && pair[1].depth == 1 && pair[1].kind == Kind::Name).then(|| pair[1].text.as_str())
    }
    code.windows(2).filter_map(named).collect()
}

/// How many arguments the call of the name at `at` has, 0 when it is not called.
fn arguments(code: &[Token], at: usize) -> usize {
    let Some(open) = code.get(at + 1).filter(|one| one.is("(")) else { return 0 };
    let inside = code.iter().skip(at + 2).take_while(|one| one.depth > open.depth);
    let commas = inside.filter(|one| one.depth == open.depth + 1 && one.is(",")).count();
    commas + 1
}

/// An escape that writes a character by its number or name, which hides a word.
fn escapes(text: &str) -> bool {
    let mut characters = text.chars();
    while let Some(c) = characters.next() {
        if c == '\\' && characters.next().is_some_and(|next| matches!(next, 'x' | 'u' | 'U' | 'N' | '0'..='7')) {
            return true;
        }
    }
    false
}

fn is_assign(sign: &str) -> bool {
    sign.ends_with('=') && !matches!(sign, "==" | "!=" | "<=" | ">=" | ":=")
}

/// What the files hold together.
#[derive(Default)]
struct Known {
    /// Names that an import gave and that a change may not use.
    barred: BTreeSet<String>,
    /// Names that are a standard module, or may be one.
    modules: BTreeSet<String>,
    types: BTreeSet<String>,
    assigned: BTreeSet<String>,
}

impl Known {
    fn old(&mut self, found: &[Import]) -> Result<(), ()> {
        for one in found {
            if one.name.as_deref() == Some("*") {
                // Which names it gives cannot be read.
                if !(one.own() || table(&one.module).is_some()) {
                    return Err(());
                }
            } else if !one.allowed() {
                self.barred.insert(one.bound().to_owned());
            }
            self.module(one);
        }
        Ok(())
    }

    fn module(&mut self, one: &Import) {
        let bound = one.bound();
        if one.alias.is_none() && table(bound).is_some() && (one.name.is_none() || one.own()) {
            self.modules.insert(bound.to_owned());
        }
    }

    fn read(&mut self, code: &[Token]) {
        let types = annotations(code);
        self.types.extend(types.names.iter().map(|name| (*name).to_owned()));
        self.assigned.extend(assigned(code, &types.places).into_iter().map(str::to_owned));
        self.assigned.extend(parameters(code).into_iter().map(str::to_owned));
    }

    /// One new statement that is no import.
    fn new_code(&self, code: &[Token]) -> bool {
        let types = annotations(code);
        let mut given = assigned(code, &types.places);
        given.extend(parameters(code));
        let defines = code.windows(2).any(|pair| {
            (pair[0].is("class") || pair[0].is("def")) && (pair[1].is("Annotated") || pair[1].is("Literal"))
        });
        if types.runs
            || defines
            || types.names.iter().any(|name| self.assigned.contains(*name))
            || given.iter().any(|name| self.types.contains(*name) || matches!(*name, "Annotated" | "Literal"))
        {
            return false;
        }
        code.iter().enumerate().all(|(at, one)| {
            if one.kind == Kind::Text {
                return !escapes(&one.text);
            }
            if one.kind != Kind::Name {
                return true;
            }
            // Also here: a text that becomes code holds no new line.
            if !harmless(&one.text) {
                return false;
            }
            // `type(name, bases, names)` makes a class from texts.
            if one.is("type") && arguments(code, at) > 1 {
                return false;
            }
            if at > 0 && code[at - 1].is(".") {
                let name = one.text.as_str();
                return !THROUGH.contains(&name) && (!MEMBERS.contains(&name) || member(code, at));
            }
            // `f(name=1)` names a parameter, not the module.
            let keyword = one.depth > 0
                && at > 0
                && (code[at - 1].is("(") || code[at - 1].is(","))
                && code.get(at + 1).is_some_and(|next| next.is("="));
            keyword || (!self.barred.contains(&one.text) && (!self.modules.contains(&one.text) || member(code, at)))
        })
    }
}

/// A standard module at `at` is followed by a name of its table.
fn member(code: &[Token], at: usize) -> bool {
    let after = |at: usize| {
        code.get(at + 1).filter(|dot| dot.is("."))?;
        code.get(at + 2).map(|name| name.text.as_str())
    };
    let module = code[at].text.as_str();
    match after(at) {
        Some("abc") if module == "collections" => after(at + 2).is_some_and(|name| listed("collections.abc", name)),
        Some(name) => listed(module, name),
        None => false,
    }
}

/// Whether the new texts add only plain code to the files that were sent.
pub(crate) fn plain(files: &[(String, String)], texts: &BTreeMap<String, String>) -> bool {
    judge(files, texts).is_ok()
}

fn judge(files: &[(String, String)], texts: &BTreeMap<String, String>) -> Result<(), ()> {
    let mut known = Known::default();
    let mut old: BTreeMap<&str, Vec<Statement>> = BTreeMap::new();
    for (name, text) in files.iter().filter(|one| one.0.ends_with(".py")) {
        let read = statements(text)?;
        for code in &read {
            let found = imports(code)?;
            known.old(&found)?;
            if found.is_empty() {
                known.read(code);
            }
        }
        old.insert(name, read);
    }
    let mut added = Vec::new();
    for (name, text) in texts {
        let before = old.get(name.as_str()).ok_or(())?;
        let had: BTreeSet<&Statement> = before.iter().collect();
        let mut imported = BTreeSet::new();
        for code in before {
            imported.extend(imports(code)?);
        }
        for code in statements(text)? {
            let found = imports(&code)?;
            // A new import may be old text that became code: its words are read here too.
            let words = |one: &Import| {
                [Some(&one.module), one.name.as_ref(), one.alias.as_ref()]
                    .into_iter()
                    .flatten()
                    .all(|word| word == "*" || harmless(word))
            };
            if found.iter().any(|one| !imported.contains(one) && !(one.allowed() && words(one))) {
                return Err(());
            }
            found.iter().for_each(|one| known.module(one));
            if found.is_empty() {
                known.read(&code);
                if !had.contains(&code) {
                    added.push(code);
                }
            }
        }
    }
    if added.iter().all(|code| known.new_code(code)) { Ok(()) } else { Err(()) }
}
