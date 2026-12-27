//! What one file says about its imports and names, read by the parser of ruff.

use std::collections::HashSet;

use ruff_python_ast::token::TokenKind;
use ruff_python_ast::visitor::{Visitor, walk_stmt};
use ruff_python_ast::{Expr, Stmt};
use ruff_python_parser::parse_module;
use ruff_text_size::Ranged;

/// One name that an import statement brings in.
#[derive(Debug, Clone)]
pub struct Imported {
    /// The classes, functions and blocks around it, each block with its number,
    /// so that two branches or two functions of one name stay apart.
    pub scope: String,
    /// Written directly in the module, not in a block, class or function.
    pub top: bool,
    pub in_try: bool,
    /// As written, with the dots of a relative import.
    pub module: String,
    /// `x` of `from module import x`. None for `import module`.
    pub member: Option<String>,
    pub alias: Option<String>,
    pub lazy: bool,
    /// Byte offset of the statement.
    pub start: usize,
    /// A comment stands on a line of the statement.
    pub commented: bool,
}

impl Imported {
    /// What two imports must share to be the same one.
    pub fn what(&self) -> String {
        what(self.lazy, &self.module, self.member.as_deref(), self.alias.as_deref())
    }

    /// The same, in the same block and the same run of imports.
    pub fn key(&self) -> String {
        format!("{}|{}", self.scope, self.what())
    }

    /// The name it gives to the file.
    pub fn bound(&self) -> &str {
        match (&self.alias, &self.member) {
            (Some(alias), _) => alias,
            (None, Some(member)) => member,
            (None, None) => self.module.split('.').next().unwrap_or(&self.module),
        }
    }
}

pub(super) fn what(lazy: bool, module: &str, member: Option<&str>, alias: Option<&str>) -> String {
    format!("{lazy}|{module}|{}|{}", member.unwrap_or(""), alias.unwrap_or(""))
}

#[derive(Debug, Default)]
pub struct Facts {
    pub imports: Vec<Imported>,
    /// Names written outside imports: in code (not after a dot) and in texts
    /// that are not docstrings.
    pub words: HashSet<String>,
    /// Every comment without its spaces.
    pub comments: Vec<String>,
    /// Where a statement starts that is nothing but a value.
    pub bare: HashSet<usize>,
}

/// Whether Python brings this module with it.
pub fn is_standard(module: &str) -> bool {
    let top = module.split('.').next().unwrap_or(module);
    ruff_python_stdlib::sys::is_known_standard_library(14, top)
}

pub(super) fn words_of(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|word| !word.is_empty())
}

struct Walk<'a> {
    scope: Vec<&'a str>,
    /// The number of each body around the statement that is walked.
    blocks: Vec<usize>,
    seen: usize,
    /// Statements so far that are no import: they part one run of imports from the next.
    others: usize,
    trying: usize,
    bare: HashSet<usize>,
    imports: Vec<Imported>,
    /// Where imports and docstrings are: their words do not count.
    silent: Vec<(usize, usize)>,
}

impl<'a> Walk<'a> {
    fn add(&mut self, stmt: &Stmt, module: String, names: &'a [ruff_python_ast::Alias], lazy: bool, from: bool) {
        let start = stmt.start().to_usize();
        self.silent.push((start, stmt.end().to_usize()));
        for name in names {
            let written = name.name.to_string();
            let (module, member) = if from { (module.clone(), Some(written)) } else { (written, None) };
            self.imports.push(Imported {
                scope: format!("{}|{:?}|{}", self.scope.join("/"), self.blocks, self.others),
                top: self.blocks.len() <= 1,
                in_try: self.trying > 0,
                module,
                member,
                alias: name.asname.as_ref().map(ToString::to_string),
                lazy,
                start,
                commented: false,
            });
        }
    }

    /// A text that stands alone is a docstring.
    fn docstring(&mut self, stmt: &Stmt) {
        let Stmt::Expr(expr) = stmt else { return };
        self.bare.insert(expr.value.start().to_usize());
        if matches!(*expr.value, Expr::StringLiteral(_)) {
            self.silent.push((stmt.start().to_usize(), stmt.end().to_usize()));
        }
    }
}

impl<'a> Visitor<'a> for Walk<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        self.docstring(stmt);
        if !matches!(stmt, Stmt::Import(_) | Stmt::ImportFrom(_) | Stmt::Pass(_)) {
            self.others += 1;
        }
        let inner = match stmt {
            Stmt::Import(import) => {
                self.add(stmt, String::new(), &import.names, import.is_lazy, false);
                return;
            }
            Stmt::ImportFrom(import) => {
                let dots = ".".repeat(import.level as usize);
                let module = import.module.as_ref().map_or("", |module| module.as_str());
                self.add(stmt, format!("{dots}{module}"), &import.names, import.is_lazy, true);
                return;
            }
            Stmt::FunctionDef(function) => function.name.as_str(),
            Stmt::ClassDef(class) => class.name.as_str(),
            Stmt::If(_) => "if",
            Stmt::Try(_) => "try",
            Stmt::For(_) | Stmt::While(_) => "loop",
            Stmt::With(_) => "with",
            Stmt::Match(_) => "match",
            _ => {
                walk_stmt(self, stmt);
                return;
            }
        };
        let tries = usize::from(matches!(stmt, Stmt::Try(_)));
        self.scope.push(inner);
        self.trying += tries;
        walk_stmt(self, stmt);
        self.trying -= tries;
        self.scope.pop();
    }

    fn visit_body(&mut self, body: &'a [Stmt]) {
        self.seen += 1;
        self.blocks.push(self.seen);
        for stmt in body {
            self.visit_stmt(stmt);
        }
        self.blocks.pop();
    }
}

/// # Errors
/// The text is not Python that ruff can read.
pub fn facts(source: &str) -> Result<Facts, String> {
    let parsed = parse_module(source).map_err(|error| error.to_string())?;
    let mut walk = Walk {
        scope: Vec::new(),
        blocks: Vec::new(),
        seen: 0,
        others: 0,
        trying: 0,
        bare: HashSet::new(),
        imports: Vec::new(),
        silent: Vec::new(),
    };
    walk.visit_body(&parsed.syntax().body);
    let mut found = Facts { imports: walk.imports, bare: walk.bare, ..Facts::default() };
    let line_of = |at: usize| source[..at].matches('\n').count();
    let mut comment_lines = HashSet::new();
    let mut ends = Vec::new();
    // Lines whose comment speaks for the statement below.
    let mut keep_lines = HashSet::new();
    let mut after_dot = false;
    for token in parsed.tokens() {
        let (start, end) = (token.start().to_usize(), token.end().to_usize());
        let text = &source[start..end];
        match token.kind() {
            TokenKind::Comment => {
                comment_lines.insert(line_of(start));
                let alone = source[..start].rsplit('\n').next().unwrap_or("").trim().is_empty();
                if alone && (text.contains("vector2: keep") || text.contains("noqa")) {
                    keep_lines.insert(line_of(start));
                }
                found.comments.push(text.chars().filter(|c| !c.is_whitespace()).collect());
                // A type comment names types.
                if let Some(types) = text.trim_start_matches('#').trim_start().strip_prefix("type:") {
                    found.words.extend(words_of(types).map(str::to_owned));
                }
                continue;
            }
            kind if (kind == TokenKind::Identifier || kind.is_soft_keyword()) && !after_dot => {
                if !walk.silent.iter().any(|(from, to)| (*from..*to).contains(&start)) {
                    found.words.insert(text.to_owned());
                }
            }
            TokenKind::String | TokenKind::FStringMiddle | TokenKind::TStringMiddle => {
                if !walk.silent.iter().any(|(from, to)| (*from..*to).contains(&start)) {
                    found.words.extend(words_of(text).map(str::to_owned));
                }
            }
            TokenKind::Newline => ends.push(start),
            _ => {}
        }
        after_dot = token.kind() == TokenKind::Dot;
    }
    for import in &mut found.imports {
        let first = line_of(import.start);
        // The statement ends at the first end of a line after it.
        let end = ends.iter().copied().find(|end| *end >= import.start).unwrap_or(source.len());
        import.commented = (first..=line_of(end)).any(|line| comment_lines.contains(&line))
            || first.checked_sub(1).is_some_and(|line| keep_lines.contains(&line));
    }
    Ok(found)
}
