//! Whether a text starts like SQL, and texts that are put together from parts.

use std::collections::HashMap;

use ruff_python_ast::{Expr, FStringPartRef, InterpolatedStringElement, Operator};

/// `SELECT ... FROM`, `DELETE FROM` and so on. A sentence such as
/// `Update your profile` is none.
pub(super) fn looks_like(text: &str) -> bool {
    let upper = text.trim_start().to_ascii_uppercase();
    let words: Vec<&str> = upper.split_whitespace().collect();
    let has = |word: &str| words.contains(&word);
    let shouted = text.trim_start().starts_with(char::is_uppercase)
        && text.split_whitespace().next().is_some_and(|w| w.chars().all(|c| c.is_ascii_uppercase()));
    match (words.first().copied(), words.get(1).copied()) {
        (Some("SELECT"), _) => shouted || (has("FROM") && has("WHERE")),
        (Some("INSERT"), Some("INTO")) | (Some("DELETE"), Some("FROM")) => {
            shouted || has("WHERE") || has("VALUES")
        }
        (Some("UPDATE"), _) => has("SET") && (shouted || has("WHERE")),
        (Some("CREATE" | "ALTER" | "DROP"), Some("TABLE" | "INDEX")) => shouted,
        (Some("WITH"), _) => shouted && has("SELECT"),
        _ => false,
    }
}

/// Stands in a text for a part that is only known when the program runs.
const UNKNOWN: &str = " ? ";

/// SQL written in lower or upper case, put together from parts. A sentence that
/// starts with a capital, such as `Select a file from`, is left to
/// [`looks_like`].
fn loose(text: &str) -> bool {
    let first = text.split_whitespace().next().unwrap_or("");
    let one_case = first.chars().all(|c| c.is_ascii_lowercase())
        || first.chars().all(|c| c.is_ascii_uppercase());
    if !one_case {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    let has = |word: &str| words.contains(&word);
    match (words.first().copied(), words.get(1).copied()) {
        (Some("select"), _) => {
            // Columns are one word, or a list. `select a file from` is prose.
            let from = words.iter().position(|word| *word == "from");
            from.is_some_and(|at| {
                let columns = words[1..at].iter().filter(|word| **word != "distinct");
                let columns: Vec<&&str> = columns.collect();
                columns.len() <= 1
                    || columns.iter().any(|one| **one == "as" || one.contains([',', '*', '(']))
                    || has("where")
            })
        }
        (Some("insert"), Some("into")) | (Some("delete"), Some("from")) => true,
        // The table may be more than one word, such as `public.` and a part.
        (Some("update"), _) => words.iter().skip(2).any(|word| *word == "set"),
        (Some("create" | "alter" | "drop"), Some("table" | "index")) => true,
        (Some("with"), _) => words.get(2) == Some(&"as") && lower.contains("select"),
        _ => false,
    }
}

/// Whether a text that was put together is SQL.
pub(super) fn is_sql(text: &str) -> bool {
    let text = text.trim_start_matches(|c: char| c == '?' || c.is_whitespace());
    looks_like(text) || loose(text)
}

pub(super) struct Flat {
    pub text: String,
    /// Every part is written in the source.
    pub fixed: bool,
}

/// The whole text of an expression, as far as the source holds it. `names`
/// are the variables that hold SQL.
pub(super) fn flat(expr: &Expr, names: &HashMap<String, String>) -> Flat {
    let mut text = String::new();
    let fixed = add(expr, names, &mut text);
    Flat { text, fixed }
}

/// [`flat`] for what puts a text together: a sum, `%`, an f-string, `format`
/// and `join`.
pub(super) fn joined(expr: &Expr, names: &HashMap<String, String>) -> Option<Flat> {
    let joins = match expr {
        Expr::FString(_) => true,
        Expr::BinOp(one) => matches!(one.op, Operator::Add | Operator::Mod),
        Expr::Call(call) => matches!(&*call.func,
            Expr::Attribute(on) if matches!(on.attr.as_str(), "format" | "join")),
        _ => false,
    };
    joins.then(|| flat(expr, names))
}

fn unknown(out: &mut String) -> bool {
    out.push_str(UNKNOWN);
    false
}

/// Appends the text of `expr` and says whether all of it is fixed. One buffer,
/// so that a very long sum costs no more than its length.
fn add(expr: &Expr, names: &HashMap<String, String>, out: &mut String) -> bool {
    match expr {
        Expr::StringLiteral(one) => {
            out.push_str(one.value.to_str());
            true
        }
        Expr::FString(one) => {
            let mut fixed = true;
            // In the order written: `"SELECT " f"{x}"` joins both kinds.
            for part in one.value.iter() {
                match part {
                    FStringPartRef::Literal(part) => out.push_str(&part.value),
                    FStringPartRef::FString(part) => {
                        for element in &part.elements {
                            match element {
                                InterpolatedStringElement::Literal(part) => out.push_str(&part.value),
                                InterpolatedStringElement::Interpolation(_) => fixed = unknown(out),
                            }
                        }
                    }
                }
            }
            fixed
        }
        Expr::BinOp(one) if matches!(one.op, Operator::Add) => {
            let left = add(&one.left, names, out);
            add(&one.right, names, out) && left
        }
        Expr::BinOp(one) if matches!(one.op, Operator::Mod) => {
            let left = add(&one.left, names, out);
            let written = |one: &Expr| one.is_literal_expr();
            let right = match &*one.right {
                Expr::Tuple(tuple) => tuple.elts.iter().all(written),
                other => written(other),
            };
            left && right
        }
        Expr::Call(call) => match &*call.func {
            Expr::Attribute(on) if on.attr.as_str() == "format" => {
                let text = add(&on.value, names, out);
                let keywords = call.arguments.keywords.iter().map(|one| &one.value);
                let mut all = call.arguments.args.iter().chain(keywords);
                text && all.all(Expr::is_literal_expr)
            }
            // The text is in the list, not in the separator.
            Expr::Attribute(on) if on.attr.as_str() == "join" => {
                let parts = match call.arguments.args.first() {
                    Some(Expr::List(list)) => &list.elts[..],
                    Some(Expr::Tuple(tuple)) => &tuple.elts[..],
                    _ => return unknown(out),
                };
                let mut fixed = true;
                for (at, part) in parts.iter().enumerate() {
                    if at > 0 {
                        fixed = add(&on.value, names, out) && fixed;
                    }
                    fixed = add(part, names, out) && fixed;
                }
                fixed
            }
            _ => unknown(out),
        },
        Expr::Name(one) => match names.get(one.id.as_str()) {
            Some(held) => {
                out.push_str(held);
                true
            }
            None => unknown(out),
        },
        _ => unknown(out),
    }
}
