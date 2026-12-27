//! What is only said, never changed: code never reached, things nobody uses,
//! handlers without types and `dict` where a class belongs.

use std::collections::HashSet;

use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use ruff_python_ast::{self as ast, Expr, Stmt};
use ruff_python_parser::parse_module;
use ruff_text_size::Ranged;

use super::facts::words_of;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub code: &'static str,
    pub text: String,
    pub idea: &'static str,
    pub start: usize,
    /// The bytes to take out, when removing them is clearly what to do.
    pub remove: Option<(usize, usize)>,
}

const HANDLERS: [&str; 10] =
    ["query", "command", "stream", "session", "job", "step", "event", "listen", "webhook", "on_message"];
const PROVIDERS: [&str; 3] = ["service", "repo", "provider"];

/// Every name a file reads: names, attributes, imported names and words of texts.
#[derive(Default)]
struct Uses(HashSet<String>);

impl<'a> Visitor<'a> for Uses {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if let Stmt::ImportFrom(import) = stmt {
            self.0.extend(import.names.iter().map(|name| name.name.to_string()));
        }
        walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Name(name) => drop(self.0.insert(name.id.to_string())),
            Expr::Attribute(node) => drop(self.0.insert(node.attr.to_string())),
            Expr::StringLiteral(text) => self.0.extend(words_of(text.value.to_str()).map(str::to_owned)),
            _ => {}
        }
        walk_expr(self, expr);
    }
}

/// The names that the file reads. Empty when it cannot be read.
pub fn uses(source: &str) -> HashSet<String> {
    let Ok(parsed) = parse_module(source) else { return HashSet::new() };
    let mut uses = Uses::default();
    uses.visit_body(&parsed.syntax().body);
    uses.0
}

/// `query` of `@query(...)` or `@vector2.query`.
fn marks(decorators: &[ast::Decorator]) -> impl Iterator<Item = &str> {
    decorators.iter().filter_map(|decorator| {
        let mut expr = &decorator.expression;
        if let Expr::Call(call) = expr {
            expr = &call.func;
        }
        match expr {
            Expr::Name(name) => Some(name.id.as_str()),
            Expr::Attribute(node) => Some(node.attr.as_str()),
            _ => None,
        }
    })
}

/// The whole lines from `first` to `last`, when nothing else is on them.
fn lines(source: &str, first: usize, last: usize) -> Option<(usize, usize)> {
    let from = source.get(..first)?.rfind('\n').map_or(0, |at| at + 1);
    let to = source.get(last..)?.find('\n').map_or(source.len(), |at| last + at + 1);
    let alone = source.get(from..first)?.trim().is_empty() && source.get(last..to)?.trim().is_empty();
    alone.then_some((from, to))
}

struct Check<'a> {
    source: &'a str,
    used: &'a dyn Fn(&str) -> bool,
    /// The file holds models or schemas.
    data: bool,
    in_class: bool,
    /// The class around holds one statement.
    single: bool,
    said: Vec<Said>,
}

impl Check<'_> {
    fn say(&mut self, code: &'static str, start: usize, text: String, idea: &'static str) {
        self.said.push(Said { code, text, idea, start, remove: None });
    }

    /// Offers the lines of the last thing said for removal.
    fn offer(&mut self, first: usize, last: usize) {
        let span = lines(self.source, first, last);
        if let Some(said) = self.said.last_mut() {
            said.remove = span;
        }
    }

    fn unreachable(&mut self, body: &[Stmt]) {
        let mut ended = false;
        for (at, stmt) in body.iter().enumerate() {
            // `return` then `yield` makes a generator on purpose.
            let marker = matches!(stmt, Stmt::Expr(node) if matches!(*node.value, Expr::Yield(_)));
            if ended && !marker {
                let text = "this code is never reached".to_owned();
                self.say("format.unreachable", stmt.start().to_usize(), text, "Remove it, or move the return below it");
                let end = body.last().map_or(stmt.end(), Ranged::end).to_usize();
                // A `yield` that is never reached still makes a generator.
                let yields = self.source.get(stmt.start().to_usize()..end).is_none_or(|text| text.contains("yield"));
                if at > 0 && !yields {
                    self.offer(stmt.start().to_usize(), end);
                }
                return;
            }
            ended |= matches!(stmt, Stmt::Return(_) | Stmt::Raise(_) | Stmt::Break(_) | Stmt::Continue(_));
        }
    }

    fn dict(&mut self, annotation: &Expr, what: &str) {
        let mut names = Uses::default();
        names.visit_expr(annotation);
        if names.0.contains("dict") || names.0.contains("Dict") {
            let text = format!("{what} is a dict");
            self.say("format.dict", annotation.start().to_usize(), text, "Write a class with named fields and use it here");
        }
    }

    fn handler(&mut self, function: &ast::StmtFunctionDef) {
        let name = function.name.as_str();
        let start = function.name.start().to_usize();
        let parameters = &function.parameters;
        let all = parameters.posonlyargs.iter().chain(&parameters.args).chain(&parameters.kwonlyargs);
        for (at, parameter) in all.map(|one| &one.parameter).enumerate() {
            let own = at == 0 && matches!(parameter.name.as_str(), "self" | "cls");
            match &parameter.annotation {
                Some(annotation) => self.dict(annotation, &format!("{} of {name}", parameter.name)),
                None if own => {}
                None => {
                    let text = format!("the handler {name} has no type for {}", parameter.name);
                    self.say("format.untyped", start, text, "Write the class of the parameter after a colon");
                }
            }
        }
        match &function.returns {
            Some(returns) => self.dict(returns, &format!("the answer of {name}")),
            None => {
                let text = format!("the handler {name} does not say what it gives back");
                self.say("format.untyped", start, text, "Add -> CLASS, or -> None");
            }
        }
    }

    fn function(&mut self, function: &ast::StmtFunctionDef, only: bool) {
        if marks(&function.decorator_list).any(|mark| HANDLERS.contains(&mark)) {
            self.handler(function);
        }
        let name = function.name.as_str();
        let private = name.starts_with('_') && !name.ends_with("__");
        if self.in_class && private && function.decorator_list.is_empty() && !(self.used)(name) {
            let text = format!("nobody calls {name}");
            self.say("format.unused-method", function.name.start().to_usize(), text, "Remove the method");
            // The only statement of a class cannot go without a `pass`.
            if !only {
                self.offer(function.start().to_usize(), function.end().to_usize());
            }
        }
    }

    fn class(&mut self, class: &ast::StmtClassDef) {
        let name = class.name.as_str();
        // A unit with a marked method is reached by its routes.
        let marked = class.body.iter().any(|stmt| matches!(stmt, Stmt::FunctionDef(one) if !one.decorator_list.is_empty()));
        let provider = marks(&class.decorator_list)
            .any(|mark| PROVIDERS.contains(&mark) || (mark == "unit" && !marked));
        // With a base it can be asked for by the name of the base.
        if provider && class.bases().is_empty() && !(self.used)(name) {
            let text = format!("nobody asks for {name}");
            self.say("format.unused-unit", class.name.start().to_usize(), text, "Remove the class, or take it where it is needed");
        }
        let model = self.data || marks(&class.decorator_list).any(|mark| matches!(mark, "model" | "schema"));
        if !model {
            return;
        }
        for stmt in &class.body {
            if let Stmt::AnnAssign(field) = stmt
                && let Expr::Name(target) = &*field.target
            {
                self.dict(&field.annotation, &format!("{name}.{}", target.id));
            }
        }
    }
}

impl<'a> Visitor<'a> for Check<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        let (was, single) = (self.in_class, self.single);
        match stmt {
            Stmt::FunctionDef(function) => {
                self.function(function, self.single);
                self.unreachable(&function.body);
                self.in_class = false;
            }
            Stmt::ClassDef(class) => {
                self.class(class);
                self.in_class = true;
                self.single = class.body.len() == 1;
            }
            Stmt::For(node) => self.unreachable(&node.body),
            Stmt::While(node) => self.unreachable(&node.body),
            Stmt::If(node) => self.unreachable(&node.body),
            Stmt::With(node) => self.unreachable(&node.body),
            _ => {}
        }
        walk_stmt(self, stmt);
        (self.in_class, self.single) = (was, single);
    }
}

/// `used` says whether any file of the project reads a name.
pub fn say(source: &str, data: bool, used: &dyn Fn(&str) -> bool) -> Vec<Said> {
    let Ok(parsed) = parse_module(source) else { return Vec::new() };
    let mut check = Check { source, used, data, in_class: false, single: false, said: Vec::new() };
    check.visit_body(&parsed.syntax().body);
    check.said
}
