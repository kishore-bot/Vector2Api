//! Whether a new text still means what the old one did.

use std::collections::BTreeSet;

use ruff_python_ast::comparable::ComparableMod;
use ruff_python_ast::visitor::transformer::{Transformer, walk_expr, walk_stmt};
use ruff_python_ast::{self as ast, Expr, Mod, Stmt};
use ruff_python_parser::parse_module;

use super::facts::what;

fn run_key(stmt: &Stmt) -> Vec<String> {
    let alias = |name: &ast::Alias| name.asname.as_ref().map(ToString::to_string);
    match stmt {
        Stmt::Import(import) => import
            .names
            .iter()
            .map(|name| what(import.is_lazy, name.name.as_str(), None, alias(name).as_deref()))
            .collect(),
        Stmt::ImportFrom(import) => {
            let dots = ".".repeat(import.level as usize);
            let module = import.module.as_ref().map_or("", |module| module.as_str());
            let module = format!("{dots}{module}");
            import
                .names
                .iter()
                .map(|name| what(import.is_lazy, &module, Some(name.name.as_str()), alias(name).as_deref()))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// Makes two texts equal that differ only in what may differ.
struct Cleaned<'a> {
    removed: &'a BTreeSet<String>,
}

impl Cleaned<'_> {
    /// Drops `pass` and writes every run of imports as one, in one order.
    fn body<B>(&self, body: &mut B)
    where
        B: Default + IntoIterator<Item = Stmt> + FromIterator<Stmt>,
    {
        let mut out = Vec::new();
        let mut run = BTreeSet::new();
        let mut shape: Option<ast::StmtImport> = None;
        for stmt in std::mem::take(body) {
            match stmt {
                Stmt::Pass(_) => {}
                Stmt::Import(ref import) => {
                    run.extend(run_key(&stmt));
                    shape.get_or_insert_with(|| import.clone());
                }
                Stmt::ImportFrom(ref import) => {
                    run.extend(run_key(&stmt));
                    shape.get_or_insert_with(|| ast::StmtImport {
                        node_index: ast::AtomicNodeIndex::default(),
                        range: import.range,
                        names: Default::default(),
                        is_lazy: false,
                    });
                }
                other => {
                    self.flush(&mut out, &mut run, &mut shape);
                    out.push(other);
                }
            }
        }
        self.flush(&mut out, &mut run, &mut shape);
        *body = out.into_iter().collect();
    }

    fn flush(&self, out: &mut Vec<Stmt>, run: &mut BTreeSet<String>, shape: &mut Option<ast::StmtImport>) {
        let names = std::mem::take(run);
        let Some(mut import) = shape.take() else { return };
        let names: Vec<ast::Alias> = names
            .into_iter()
            .filter(|name| !self.removed.contains(name))
            .map(|name| ast::Alias {
                node_index: ast::AtomicNodeIndex::default(),
                range: import.range,
                name: ast::Identifier::new(name, import.range),
                asname: None,
            })
            .collect();
        if !names.is_empty() {
            import.names = names.into_iter().collect();
            import.is_lazy = false;
            out.push(Stmt::Import(import));
        }
    }
}

impl Transformer for Cleaned<'_> {
    fn visit_stmt(&self, stmt: &mut Stmt) {
        walk_stmt(self, stmt);
        match stmt {
            Stmt::FunctionDef(node) => self.body(&mut node.body),
            Stmt::ClassDef(node) => self.body(&mut node.body),
            Stmt::If(node) => {
                self.body(&mut node.body);
                for clause in &mut node.elif_else_clauses {
                    self.body(&mut clause.body);
                }
            }
            Stmt::For(node) => {
                self.body(&mut node.body);
                self.body(&mut node.orelse);
            }
            Stmt::While(node) => {
                self.body(&mut node.body);
                self.body(&mut node.orelse);
            }
            Stmt::With(node) => self.body(&mut node.body),
            Stmt::Try(node) => {
                self.body(&mut node.body);
                for handler in &mut node.handlers {
                    let ast::ExceptHandler::ExceptHandler(handler) = handler;
                    self.body(&mut handler.body);
                }
                self.body(&mut node.orelse);
                self.body(&mut node.finalbody);
            }
            Stmt::Match(node) => {
                for case in &mut node.cases {
                    self.body(&mut case.body);
                }
            }
            _ => {}
        }
    }

    /// An f-string with nothing to fill in is a plain text.
    fn visit_expr(&self, expr: &mut Expr) {
        walk_expr(self, expr);
        let Expr::FString(node) = expr else { return };
        let mut text = String::new();
        for part in &node.value {
            match part {
                ast::FStringPartRef::Literal(literal) => text.push_str(&literal.value),
                ast::FStringPartRef::FString(one) => {
                    for element in &one.elements {
                        let ast::InterpolatedStringElement::Literal(literal) = element else { return };
                        text.push_str(&literal.value);
                    }
                }
            }
        }
        let literal = ast::StringLiteral {
            node_index: ast::AtomicNodeIndex::default(),
            range: node.range,
            value: text.into_boxed_str(),
            flags: ast::StringLiteralFlags::empty(),
        };
        *expr = Expr::StringLiteral(ast::ExprStringLiteral {
            node_index: ast::AtomicNodeIndex::default(),
            range: node.range,
            value: ast::StringLiteralValue::single(literal),
        });
    }
}

/// What the layout may change: the space inside docstrings, and `del (a, b)`.
struct LaidOut;

impl Transformer for LaidOut {
    fn visit_stmt(&self, stmt: &mut Stmt) {
        match stmt {
            Stmt::Delete(delete) => {
                let targets = std::mem::take(&mut delete.targets);
                delete.targets = targets
                    .into_iter()
                    .flat_map(|target| match target {
                        Expr::Tuple(tuple) => tuple.elts.into_iter().collect::<Vec<_>>(),
                        other => vec![other],
                    })
                    .collect();
            }
            Stmt::Expr(node) => {
                if let Expr::StringLiteral(text) = &mut *node.value {
                    let lines: Vec<&str> = text.value.to_str().lines().map(str::trim).filter(|line| !line.is_empty()).collect();
                    let literal = ast::StringLiteral {
                        node_index: ast::AtomicNodeIndex::default(),
                        range: text.range,
                        value: lines.join("\n").into_boxed_str(),
                        flags: ast::StringLiteralFlags::empty(),
                    };
                    text.value = ast::StringLiteralValue::single(literal);
                }
            }
            _ => {}
        }
        walk_stmt(self, stmt);
    }
}

fn module(source: &str) -> Option<ast::ModModule> {
    parse_module(source).ok().map(ruff_python_parser::Parsed::into_syntax)
}

/// Only the removed imports, their order, `pass` and empty f-strings differ.
pub fn same_after_cleaning(before: &str, after: &str, removed: &BTreeSet<String>) -> bool {
    let normal = |source: &str| {
        let mut module = module(source)?;
        let cleaned = Cleaned { removed };
        cleaned.visit_body(&mut module.body);
        cleaned.body(&mut module.body);
        Some(Mod::Module(module))
    };
    match (normal(before), normal(after)) {
        (Some(before), Some(after)) => ComparableMod::from(&before) == ComparableMod::from(&after),
        _ => false,
    }
}

/// Only the layout differs.
pub fn same_after_layout(before: &str, after: &str) -> bool {
    let normal = |source: &str| {
        let mut module = module(source)?;
        LaidOut.visit_body(&mut module.body);
        Some(Mod::Module(module))
    };
    match (normal(before), normal(after)) {
        (Some(before), Some(after)) => ComparableMod::from(&before) == ComparableMod::from(&after),
        _ => false,
    }
}
