//! The walk over the syntax tree that fills [`Module`].

mod calls;
mod held;
mod risks;

use std::collections::{HashMap, HashSet};

use ruff_python_ast::visitor::{Visitor, walk_expr, walk_keyword, walk_parameter, walk_stmt};
use ruff_python_ast::{Expr, Keyword, Operator, Parameter, Stmt};
use ruff_text_size::{Ranged, TextRange};

use super::{Assign, Decl, Import, Mark, Module, Unread, sql, weak};

pub(super) fn read(source: &str) -> Result<Module, Unread> {
    let mut walker = Walker {
        source,
        starts: std::iter::once(0).chain(source.match_indices('\n').map(|(at, _)| at + 1)).collect(),
        aliases: HashMap::new(),
        open: Vec::new(),
        in_sum: false,
        fixed_sql: false,
        sql_names: HashMap::new(),
        target: None,
        functions: Vec::new(),
        globals: HashSet::new(),
        changed: Vec::new(),
        found: Module::default(),
    };
    let parsed = ruff_python_parser::parse_module(source)
        .map_err(|error| (walker.line(error.location), error.error.to_string()))?;
    for statement in &parsed.syntax().body {
        walker.visit_stmt(statement);
    }
    walker.shared_state();
    walker.found.lines = u32::try_from(source.lines().count()).unwrap_or(u32::MAX);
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
    /// Inside a sum of fixed texts that was told as one SQL text.
    fixed_sql: bool,
    /// Names that hold SQL text where the walk is now.
    sql_names: HashMap<String, String>,
    /// The call that is being assigned, and the name it goes to.
    target: Option<(TextRange, String)>,
    functions: Vec<risks::Function>,
    /// Names of the module that hold a dict, a list or a set.
    globals: HashSet<String>,
    /// What a function changes by name: the name and the line.
    changed: Vec<(String, u32)>,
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
        if weak::switches_off(name, value) {
            let line = self.line(value.range());
            self.found.weak.push((name.to_owned(), line));
        }
    }

    /// A name that stands for a switched off check, called or only handed on.
    fn weak_name(&mut self, name: &str, range: TextRange) {
        let last = name.rsplit('.').next().unwrap_or(name);
        if weak::NAMES.contains(&last) {
            let line = self.line(range);
            self.found.weak.push((last.to_owned(), line));
        }
    }

    fn assign(&mut self, name: &str, expr: &Expr) {
        if let Some(value) = literal(expr) {
            let line = self.line(expr.range());
            self.found.assigns.push(Assign { name: name.to_owned(), value: value.to_owned(), line });
        }
    }

    fn open_decl(&mut self, name: &str, class: bool, line: u32, source: TextRange, marks: Vec<Mark>, fields: Vec<String>) {
        let outer = self.open.last().map(|&at| format!("{}.", self.found.decls[at].name));
        let decl = Decl {
            name: format!("{}{name}", outer.unwrap_or_default()),
            class,
            line,
            source: source.start().to_usize()..source.end().to_usize(),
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

}

impl<'a> Visitor<'a> for Walker<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        self.statement_risks(stmt);
        let around = self.functions.len();
        let depth = self.open.len();
        // What a function or class assigns stays inside it.
        let inner = matches!(stmt, Stmt::ClassDef(_) | Stmt::FunctionDef(_));
        let outer_names = inner.then(|| self.sql_names.clone());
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
                let range = class.range();
                let start = class.decorator_list.first().map_or(range.start(), |mark| mark.range().start());
                self.open_decl(class.name.as_str(), true, line, TextRange::new(start, range.end()), marks, fields);
            }
            Stmt::FunctionDef(function) => {
                let marks = function.decorator_list.iter();
                let marks: Vec<Mark> = marks.map(|one| self.mark(&one.expression, one.range())).collect();
                let line = self.line(function.name.range());
                let fields: Vec<String> =
                    function.parameters.iter().map(|one| one.name().as_str().to_owned()).collect();
                let range = function.range();
                let start = function.decorator_list.first().map_or(range.start(), |mark| mark.range().start());
                self.enter(function.is_async, &marks, &fields);
                self.open_decl(function.name.as_str(), false, line, TextRange::new(start, range.end()), marks, fields);
                let (from, to) = (self.line(range), self.line(TextRange::empty(range.end())));
                if let Some(decl) = self.found.decls.last_mut() {
                    decl.lines = to.saturating_sub(from) + 1;
                }
                let p = &function.parameters;
                for one in p.posonlyargs.iter().chain(p.args.iter()).chain(p.kwonlyargs.iter()) {
                    if let Some(default) = &one.default {
                        self.setting(one.parameter.name.as_str(), default);
                    }
                }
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
                    // A relative import keeps its dots: it is of the project.
                    let dots = ".".repeat(import.level as usize);
                    let dot = if module.is_empty() { "" } else { "." };
                    self.aliases.insert(local.into(), format!("{dots}{module}{dot}{name}"));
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
                    // `cfg["password"] = ".."` names its value by the key.
                    let short = match target {
                        Expr::Subscript(one) => literal(&one.slice).unwrap_or(""),
                        _ => name.rsplit('.').next().unwrap_or(""),
                    };
                    self.setting(short, &assign.value);
                    self.assign(short, &assign.value);
                }
                if let (Some(target), Expr::Call(call)) = (assign.targets.first(), &*assign.value) {
                    self.target = Some((call.range(), dotted(target)));
                }
            }
            Stmt::AugAssign(assign) if matches!(assign.op, Operator::Add) => {
                self.grown(&assign.target, &assign.value, assign.range());
            }
            Stmt::AnnAssign(assign) => {
                if let Some(value) = &assign.value {
                    let name = dotted(&assign.target);
                    let short = name.rsplit('.').next().unwrap_or("");
                    self.setting(short, value);
                    self.assign(short, value);
                }
            }
            _ => {}
        }
        walk_stmt(self, stmt);
        match stmt {
            Stmt::Assign(assign) => {
                for target in &assign.targets {
                    self.follow(target, &assign.value);
                    self.keep(target, &assign.value);
                }
            }
            Stmt::AnnAssign(assign) => {
                if let Some(value) = &assign.value {
                    self.follow(&assign.target, value);
                    self.keep(&assign.target, value);
                }
            }
            _ => {}
        }
        if let Some(names) = outer_names {
            self.sql_names = names;
        }
        self.open.truncate(depth);
        self.functions.truncate(around);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        let sum = matches!(expr, Expr::BinOp(one) if matches!(one.op, Operator::Add | Operator::Mod));
        let (outer, outer_sql) = (self.in_sum, self.fixed_sql);
        // A long sum is looked at once, from its outside.
        if !(sum && outer) {
            self.statement(expr, outer_sql);
        }
        self.in_sum = sum;
        match expr {
            Expr::Name(one) => {
                self.named(one.id.as_str());
                if one.ctx.is_load() {
                    let name = self.resolve(expr);
                    self.weak_name(&name, one.range());
                }
            }
            Expr::Attribute(one) => {
                self.weak_name(one.attr.as_str(), one.range());
                self.named(one.attr.as_str());
            }
            Expr::StringLiteral(one) if !self.fixed_sql && sql::looks_like(one.value.to_str()) => {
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
        (self.in_sum, self.fixed_sql) = (outer, outer_sql);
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
