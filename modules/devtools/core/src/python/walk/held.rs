//! SQL texts that are put together, also over several statements.

use ruff_python_ast::Expr;
use ruff_text_size::{Ranged, TextRange};

use super::{Walker, dotted};
use crate::python::sql;

impl Walker<'_> {
    fn assembled(&mut self, range: TextRange, text: String) {
        let line = self.line(range);
        self.found.assembled.push((line, text));
    }

    /// `sql += part` puts a statement together, one part at a time.
    pub(super) fn grown(&mut self, target: &Expr, value: &Expr, range: TextRange) {
        let name = dotted(target);
        let held = self.sql_names.get(&name);
        if held.is_none() && name != "sql" && !name.ends_with("_sql") {
            return;
        }
        let part = sql::flat(value, &self.sql_names);
        let text = format!("{}{}", held.map_or("", String::as_str), part.text);
        if !part.fixed {
            self.assembled(range, text);
        } else if held.is_some() {
            self.sql_names.insert(name, text);
        }
    }

    /// Remembers which names hold SQL, after their new value was walked.
    pub(super) fn keep(&mut self, target: &Expr, value: &Expr) {
        let name = dotted(target);
        if name.is_empty() {
            return;
        }
        let new = sql::flat(value, &self.sql_names);
        match sql::is_sql(&new.text) {
            true => self.sql_names.insert(name, new.text),
            false => self.sql_names.remove(&name),
        };
    }

    /// Tells a text that `expr` puts together, when it is SQL.
    pub(super) fn statement(&mut self, expr: &Expr, told: bool) {
        match sql::joined(expr, &self.sql_names) {
            Some(one) if !one.fixed && sql::is_sql(&one.text) => {
                self.assembled(expr.range(), one.text);
            }
            // Fixed parts make one fixed statement, told once.
            Some(one) if one.fixed && !told && sql::is_sql(&one.text) => {
                let line = self.line(expr.range());
                self.found.sql.push((line, one.text));
                self.fixed_sql = true;
            }
            _ => {}
        }
    }
}
