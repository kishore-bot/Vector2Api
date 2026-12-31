//! One Python file as the rules see it, read by the parser of ruff. Nothing of
//! the file runs.

mod own;
mod sql;
mod walk;
mod weak;

pub use own::own_marks;

/// A decorator: `@query(path="/x", public=True)`.
#[derive(Debug, Clone, Default)]
pub struct Mark {
    /// With the imports worked out, such as `vector2.query`.
    pub name: String,
    /// Keyword and the source text of its value.
    pub keywords: Vec<(String, String)>,
    pub line: u32,
}

impl Mark {
    /// The mark `word` of Vector2API, however it was imported.
    pub fn is(&self, word: &str) -> bool {
        self.name
            .strip_prefix("vector2.")
            .is_some_and(|rest| rest == word || rest.ends_with(&format!(".{word}")))
    }

    pub fn keyword(&self, name: &str) -> Option<&str> {
        self.keywords.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

/// A class or a function.
#[derive(Debug, Clone, Default)]
pub struct Decl {
    /// With the classes and functions around it: `Orders.recent`.
    pub name: String,
    pub class: bool,
    pub line: u32,
    pub marks: Vec<Mark>,
    /// Byte range of the declaration including its decorators.
    pub source: std::ops::Range<usize>,
    /// Parameters, or annotated attributes of a class.
    pub fields: Vec<String>,
    /// How often `tenant` or `tenant_id` is named inside.
    pub tenant: u32,
    /// `assert`, `assert_*()` and `raises()`.
    pub checks: u32,
    /// `skip()`, `xfail()` and `importorskip()` calls inside.
    pub skips: u32,
    /// The length of a function. 0 for a class.
    pub lines: u32,
}

impl Decl {
    /// The name without what is around it.
    pub fn short(&self) -> &str {
        self.name.rsplit('.').next().unwrap_or(&self.name)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Call {
    /// With the imports worked out.
    pub name: String,
    pub line: u32,
    /// Names that the arguments read.
    pub reads: Vec<String>,
    /// Keyword and the source text of its value.
    pub keywords: Vec<(String, String)>,
    /// The first positional argument, when it is a name or a call.
    pub first: String,
    /// The name that the call is assigned to.
    pub target: String,
}

impl Call {
    pub fn keyword(&self, name: &str) -> Option<&str> {
        self.keywords.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

/// A fixed text given to a name, key or keyword.
#[derive(Debug, Clone, Default)]
pub struct Assign {
    pub name: String,
    pub value: String,
    pub line: u32,
}

/// One name that the file imports.
#[derive(Debug, Clone, Default)]
pub struct Import {
    /// `from a.b import c` gives `a.b` and `c`; `import a.b` gives `a.b` and "".
    pub module: String,
    pub member: String,
    /// The dots of a relative import.
    pub level: u32,
    pub line: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Module {
    pub decls: Vec<Decl>,
    pub imports: Vec<Import>,
    pub calls: Vec<Call>,
    pub assigns: Vec<Assign>,
    /// SQL text put together from parts: line and the fixed start.
    pub assembled: Vec<(u32, String)>,
    /// SQL written out as one text.
    pub sql: Vec<(u32, String)>,
    /// Checks of TLS or of a token that are switched off: what and line.
    pub weak: Vec<(String, u32)>,
    /// What opens a hole or hides a fault: the kind, where, and the line.
    pub risks: Vec<(Risk, String, u32)>,
    pub lines: u32,
    /// Marks of skipping on the module itself (`pytestmark`).
    pub module_skips: u32,
}

/// A kind of code that a rule refuses or asks about (`walk/risks.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Risk {
    Eval,
    Load,
    Shell,
    Program,
    Path,
    Url,
    Blocks,
    Swallowed,
    Shared,
    Hidden,
}

/// Why a file cannot be read as Python: line and message.
pub type Unread = (u32, String);

/// Parses one file. The walk over a very deep expression needs a large stack.
pub fn read(source: &str) -> Result<Module, Unread> {
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn_scoped(scope, || walk::read(source));
        match worker.map(|worker| worker.join()) {
            Ok(Ok(found)) => found,
            _ => Err((1, "the parser stopped on this file".to_owned())),
        }
    })
}
