//! Whether a text starts like SQL, and texts that are put together from parts.

use ruff_python_ast::{Expr, InterpolatedStringElement, Operator};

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

/// The fixed start of a text: the first literal of an f-string or of a sum.
fn head(expr: &Expr) -> Option<String> {
    match expr {
        Expr::StringLiteral(one) => Some(one.value.to_str().to_owned()),
        Expr::FString(one) => Some(
            one.value
                .elements()
                .filter_map(|element| match element {
                    InterpolatedStringElement::Literal(part) => Some(&*part.value),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" "),
        ),
        Expr::BinOp(one) if matches!(one.op, Operator::Add | Operator::Mod) => head(&one.left),
        _ => None,
    }
}

/// SQL text that is put together with an f-string, `+`, `%`, `format` or
/// `join`. A t-string is not: `db.sql` binds its values.
pub(super) fn assembled(expr: &Expr) -> Option<String> {
    let text = match expr {
        Expr::FString(one) if one.value.elements().any(|e| e.as_interpolation().is_some()) => {
            head(expr)
        }
        Expr::BinOp(one) if matches!(one.op, Operator::Add | Operator::Mod) => {
            // Two fixed texts joined are still fixed.
            (!matches!((&*one.left, &*one.right), (Expr::StringLiteral(_), Expr::StringLiteral(_))))
                .then(|| head(expr))
                .flatten()
        }
        Expr::Call(call) => match &*call.func {
            Expr::Attribute(on) if matches!(on.attr.as_str(), "format" | "join") => head(&on.value),
            _ => None,
        },
        _ => None,
    }?;
    looks_like(&text).then_some(text)
}
