//! What the walk notes of a call or a decorator.

use ruff_python_ast::visitor::Visitor;
use ruff_python_ast::{Expr, ExprCall, Keyword};
use ruff_text_size::{Ranged, TextRange};

use super::{Reads, Walker, dotted};
use crate::python::{Call, Mark};

impl Walker<'_> {
    /// Every keyword of a call with the source text of its value.
    pub(super) fn keywords(&self, call: &ExprCall) -> Vec<(String, String)> {
        let text = |keyword: &Keyword| {
            let name = keyword.arg.as_ref()?.as_str().to_owned();
            let range = keyword.value.range();
            let value = self.source.get(range.start().to_usize()..range.end().to_usize())?;
            Some((name, value.to_owned()))
        };
        call.arguments.keywords.iter().filter_map(text).collect()
    }

    pub(super) fn mark(&mut self, expr: &Expr, range: TextRange) -> Mark {
        let keywords = match expr {
            Expr::Call(call) => self.keywords(call),
            _ => Vec::new(),
        };
        let name = self.resolve(expr);
        self.hidden_words(expr, &name);
        Mark { name, keywords, line: self.line(range) }
    }

    pub(super) fn call(&mut self, call: &ExprCall) {
        let name = self.resolve(&call.func);
        let short = name.rsplit('.').next().unwrap_or("").to_owned();
        if short.starts_with("assert") || short == "raises" {
            self.each_open(|decl| decl.checks += 1);
        }
        if matches!(short.as_str(), "skip" | "xfail" | "importorskip") {
            self.each_open(|decl| decl.skips += 1);
        }
        self.dangerous(call, &name);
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
        let keywords = self.keywords(call);
        let first = call.arguments.args.first().map(dotted).unwrap_or_default();
        let target = match &self.target {
            Some((range, name)) if *range == call.range() => name.clone(),
            _ => String::new(),
        };
        self.found.calls.push(Call { name, line, reads: reads.0, keywords, first, target });
    }
}
