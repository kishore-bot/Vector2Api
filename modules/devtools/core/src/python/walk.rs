//! The walk over the syntax tree that fills [`Module`].

use std::collections::HashMap;

use ruff_python_ast::visitor::{Visitor, walk_expr, walk_keyword, walk_parameter, walk_stmt};
use ruff_python_ast::{Expr, Keyword, Operator, Parameter, Stmt};
use ruff_text_size::{Ranged, TextRange};

use super::{Assign, Call, Decl, Import, Mark, Module, Unread, sql};

pub(super) fn read(source: &str) -> Result<Module, Unread> {
    let mut walker = Walker {
        source,
        starts: std::iter::once(0).chain(source.match_indices('\n').map(|(at, _)| at + 1)).collect(),
        aliases: HashMap::new(),
        open: Vec::new(),
        in_sum: false,
        found: Module::default(),
    };
    let parsed = ruff_python_parser::parse_module(source)
        .map_err(|error| (walker.line(error.location), error.error.to_string()))?;
    for statement in &parsed.syntax().body {
        walker.visit_stmt(statement);
    }
    Ok(walker.found)
}

struct Walker<'s> {
    source: &'s str,
    starts: Vec<usize>,
    aliases: HashMap<String, String>,
    /// The declarations around the node, outermost first.
    open: Vec<usize>,
    found: Module,
    /// Inside a `+` or `%` that was already looked at.
    in_sum: bool,
}

/// Keywords, keys and attributes that switch a check off when `False`.
const CHECKS: [&str; 6] = [
    "verify", "verify_ssl", "check_hostname", "verify_signature", "verify_aud", "verify_iss",
];

/// `"none"`, or a list that holds it.
fn names_none(expr: &Expr) -> bool {
    let none = |one: &Expr| literal(one).is_some_and(|text| text.eq_ignore_ascii_case("none"));
    match expr {
        Expr::List(list) => list.elts.iter().any(none),
        Expr::Tuple(tuple) => tuple.elts.iter().any(none),
        other => none(other),
    }
}

fn dotted(expr: &Expr) -> String {
    match expr {
        Expr::Name(one) => one.id.as_str().to_owned(),
        Expr::Attribute(one) => format!("{}.{}", dotted(&one.value), one.attr.as_str()),
        Expr::Call(one) => dotted(&one.func),
        _ => String::new(),
    }
}

fn literal(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::StringLiteral(one) => Some(one.value.to_str()),
        _ => None,
    }
}

/// The names that an expression reads.
#[derive(Default)]
struct Reads(Vec<String>);

impl<'a> Visitor<'a> for Reads {
    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Name(one) => self.0.push(one.id.as_str().to_owned()),
            Expr::Attribute(one) => self.0.push(one.attr.as_str().to_owned()),
            _ => {}
        }
        walk_expr(self, expr);
    }
}

impl Walker<'_> {
    fn line(&self, range: TextRange) -> u32 {
        let at = range.start().to_usize();
        u32::try_from(self.starts.partition_point(|start| *start <= at)).unwrap_or(u32::MAX)
    }

    fn resolve(&self, expr: &Expr) -> String {
        let name = dotted(expr);
        let (first, rest) = name.split_once('.').map_or((name.as_str(), None), |(a, b)| (a, Some(b)));
        match (self.aliases.get(first), rest) {
            (Some(full), Some(rest)) => format!("{full}.{rest}"),
            (Some(full), None) => full.clone(),
            (None, _) => name,
        }
    }

    fn each_open(&mut self, change: impl Fn(&mut Decl)) {
        for &at in &self.open {
            change(&mut self.found.decls[at]);
        }
    }

    fn named(&mut self, name: &str) {
        if matches!(name, "tenant" | "tenant_id") {
            self.each_open(|decl| decl.tenant += 1);
        }
    }

    /// Notes `name` set to `value` when that switches a check off.
    fn setting(&mut self, name: &str, value: &Expr) {
        let no = matches!(value, Expr::BooleanLiteral(one) if !one.value);
        let off = (no && CHECKS.contains(&name))
            || (matches!(name, "algorithm" | "algorithms") && names_none(value))
            || (matches!(name, "cert_reqs" | "verify_mode") && literal(value) == Some("CERT_NONE"));
        if off {
            let line = self.line(value.range());
            self.found.weak.push((name.to_owned(), line));
        }
    }

    fn assign(&mut self, name: &str, expr: &Expr) {
        if let Some(value) = literal(expr) {
            let line = self.line(expr.range());
            self.found.assigns.push(Assign { name: name.to_owned(), value: value.to_owned(), line });
        }
    }

    fn mark(&self, expr: &Expr, range: TextRange) -> Mark {
        let keywords = match expr {
            Expr::Call(call) => call
                .arguments
                .keywords
                .iter()
                .filter_map(|keyword| {
                    let name = keyword.arg.as_ref()?.as_str().to_owned();
                    let value = self.source.get(keyword.value.range().start().to_usize()..)?;
                    let length = keyword.value.range().len().to_usize();
                    Some((name, value.get(..length)?.to_owned()))
                })
                .collect(),
            _ => Vec::new(),
        };
        Mark { name: self.resolve(expr), keywords, line: self.line(range) }
    }

    fn open_decl(&mut self, name: &str, class: bool, line: u32, marks: Vec<Mark>, fields: Vec<String>) {
        let outer = self.open.last().map(|&at| format!("{}.", self.found.decls[at].name));
        let decl = Decl {
            name: format!("{}{name}", outer.unwrap_or_default()),
            class,
            line,
            marks,
            fields,
            ..Decl::default()
        };
        self.open.push(self.found.decls.len());
        self.found.decls.push(decl);
    }

    fn import(&mut self, module: &str, member: &str, level: u32, line: u32) {
        self.found.imports.push(Import {
            module: module.to_owned(),
            member: member.to_owned(),
            level,
            line,
        });
    }

    fn call(&mut self, call: &ruff_python_ast::ExprCall) {
        let name = self.resolve(&call.func);
        let short = name.rsplit('.').next().unwrap_or("").to_owned();
        if short.starts_with("assert") || short == "raises" {
            self.each_open(|decl| decl.checks += 1);
        }
        if matches!(short.as_str(), "skip" | "xfail" | "importorskip") {
            self.each_open(|decl| decl.skips += 1);
        }
        let mut reads = Reads::default();
        for argument in &call.arguments.args {
            reads.visit_expr(argument);
        }
        for keyword in &call.arguments.keywords {
            reads.visit_expr(&keyword.value);
            let Some(key) = keyword.arg.as_ref().map(|key| key.as_str()) else { continue };
            self.setting(key, &keyword.value);
            self.assign(key, &keyword.value);
        }
        let line = self.line(call.func.range());
        if short == "_create_unverified_context" {
            self.found.weak.push((short.clone(), line));
        }
        self.found.calls.push(Call { name, line, reads: reads.0 });
    }
}

impl<'a> Visitor<'a> for Walker<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        let depth = self.open.len();
        match stmt {
            Stmt::ClassDef(class) => {
                let marks = class.decorator_list.iter();
                let marks = marks.map(|one| self.mark(&one.expression, one.range())).collect();
                let line = self.line(class.name.range());
                let fields = class
                    .body
                    .iter()
                    .filter_map(|one| match one {
                        Stmt::AnnAssign(field) => Some(dotted(&field.target)),
                        _ => None,
                    })
                    .collect();
                self.open_decl(class.name.as_str(), true, line, marks, fields);
            }
            Stmt::FunctionDef(function) => {
                let marks = function.decorator_list.iter();
                let marks = marks.map(|one| self.mark(&one.expression, one.range())).collect();
                let line = self.line(function.name.range());
                let fields =
                    function.parameters.iter().map(|one| one.name().as_str().to_owned()).collect();
                self.open_decl(function.name.as_str(), false, line, marks, fields);
            }
            // `assert True` checks nothing.
            Stmt::Assert(assert) if !assert.test.is_literal_expr() => {
                self.each_open(|decl| decl.checks += 1);
            }
            Stmt::Import(import) => {
                let line = self.line(import.range());
                for alias in &import.names {
                    if let Some(asname) = &alias.asname {
                        self.aliases.insert(asname.as_str().into(), alias.name.as_str().into());
                    }
                    self.import(alias.name.as_str(), "", 0, line);
                }
            }
            Stmt::ImportFrom(import) => {
                let line = self.line(import.range());
                let module = import.module.as_ref().map_or("", |module| module.as_str());
                for alias in &import.names {
                    let name = alias.name.as_str();
                    let local = alias.asname.as_ref().map_or(name, |asname| asname.as_str());
                    if import.level == 0 {
                        self.aliases.insert(local.into(), format!("{module}.{name}"));
                    }
                    self.import(module, name, import.level, line);
                }
            }
            Stmt::Assign(assign) => {
                for target in &assign.targets {
                    let name = dotted(target);
                    if name == "pytestmark" {
                        let mut reads = Reads::default();
                        reads.visit_expr(&assign.value);
                        let skips = reads.0.iter().filter(|one| one.starts_with("skip") || *one == "xfail");
                        self.found.module_skips += u32::try_from(skips.count()).unwrap_or(0);
                    }
                    let short = name.rsplit('.').next().unwrap_or("");
                    self.setting(short, &assign.value);
                    self.assign(short, &assign.value);
                }
            }
            Stmt::AnnAssign(assign) => {
                if let Some(value) = &assign.value {
                    let name = dotted(&assign.target);
                    self.assign(name.rsplit('.').next().unwrap_or(""), value);
                }
            }
            _ => {}
        }
        walk_stmt(self, stmt);
        self.open.truncate(depth);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        let sum = matches!(expr, Expr::BinOp(one) if matches!(one.op, Operator::Add | Operator::Mod));
        let outer = self.in_sum;
        // A long sum is looked at once, from its outside.
        if !(sum && outer)
            && let Some(text) = sql::assembled(expr)
        {
            let line = self.line(expr.range());
            self.found.assembled.push((line, text));
        }
        self.in_sum = sum;
        match expr {
            Expr::Name(one) => self.named(one.id.as_str()),
            Expr::Attribute(one) => {
                if one.attr.as_str() == "CERT_NONE" {
                    let line = self.line(expr.range());
                    self.found.weak.push(("CERT_NONE".into(), line));
                }
                self.named(one.attr.as_str());
            }
            Expr::StringLiteral(one) if sql::looks_like(one.value.to_str()) => {
                let line = self.line(expr.range());
                self.found.sql.push((line, one.value.to_str().to_owned()));
            }
            Expr::Dict(dict) => {
                for item in &dict.items {
                    if let Some(key) = item.key.as_ref().and_then(literal) {
                        self.setting(key, &item.value);
                        self.assign(key, &item.value);
                    }
                }
            }
            Expr::Call(call) => self.call(call),
            _ => {}
        }
        walk_expr(self, expr);
        self.in_sum = outer;
    }

    fn visit_parameter(&mut self, parameter: &'a Parameter) {
        self.named(parameter.name.as_str());
        walk_parameter(self, parameter);
    }

    fn visit_keyword(&mut self, keyword: &'a Keyword) {
        if let Some(name) = &keyword.arg {
            self.named(name.as_str());
        }
        walk_keyword(self, keyword);
    }
}
