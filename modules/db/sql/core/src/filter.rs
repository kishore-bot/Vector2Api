//! Conditions of `WHERE`. Each `Filter` becomes SQL that uses only the slots
//! and the names it is given. Nothing is added here: the plan already has
//! every tenant and deleted rule in it.

use v2_db::model::{Kind, Model};
use v2_db::op::Filter;
use v2_db::plan::Sign;

use crate::cx::{Cx, field_of, text_field};

impl Cx<'_> {
    /// The condition for the rows of `alias`, which is a table of `model`.
    pub(crate) fn filter(
        &mut self,
        model: &Model,
        alias: &str,
        filter: &Filter,
    ) -> Result<String, String> {
        Ok(match filter {
            Filter::Compare { field, sign, slot } => {
                let f = field_of(model, *field)?;
                let value = self.arg(*slot, f.kind, false)?;
                // A tenant must match byte for byte (MySQL ignores case and trailing spaces).
                if model.tenant == Some(*field) && *sign == Sign::Equal && is_text_like(f.kind) {
                    return Ok(self.d.exact(&self.column(alias, &f.name), &value));
                }
                let column = self.d.comparable(&self.compared(alias, f), f.kind);
                let value = self.d.comparable(&value, f.kind);
                match sign {
                    Sign::Equal => self.d.equal(&column, &value, f.kind),
                    Sign::NotEqual => self.d.differs(&column, &value, f.kind),
                    _ => format!("{column} {} {value}", sign_text(*sign)),
                }
            }
            Filter::Same { field, sign, slot } => {
                let f = field_of(model, *field)?;
                let value = self.arg(*slot, f.kind, false)?;
                let column = self.d.comparable(&self.compared(alias, f), f.kind);
                let value = self.d.comparable(&value, f.kind);
                match sign {
                    // Under an odd number of NOT the plain forms below are wrong:
                    // with an empty value they are unknown for a row that must
                    // come back, so it would be lost in silence. These are never
                    // unknown for an empty value. They cannot use the index.
                    Sign::Equal if self.negated => format!(
                        "CASE WHEN {value} IS NULL THEN {column} IS NULL ELSE {} END",
                        self.d.equal(&column, &value, f.kind)
                    ),
                    Sign::NotEqual if self.negated => format!(
                        "CASE WHEN {value} IS NULL THEN {column} IS NOT NULL ELSE {} END",
                        self.d.differs(&column, &value, f.kind)
                    ),
                    Sign::Equal => self.d.equal_or_empty(&column, &value, f.kind),
                    Sign::NotEqual => self.d.differs_or_filled(&column, &value, f.kind),
                    _ => return Err("a same-filter is only Equal or NotEqual".into()),
                }
            }
            Filter::Null { field, empty } => {
                let f = field_of(model, *field)?;
                let not = if *empty { "" } else { "NOT " };
                format!("{} IS {not}NULL", self.column(alias, &f.name))
            }
            Filter::Clock { field, sign, plus } => {
                let f = field_of(model, *field)?;
                let column = self.compared(alias, f);
                format!("{column} {} {}", sign_text(*sign), self.clock(*plus)?)
            }
            Filter::In { field, slot } => {
                let f = field_of(model, *field)?;
                // An empty list makes `= ANY` false, which is what the plan wants.
                let list = self.arg(*slot, f.kind, true)?;
                self.d.in_list(&self.compared(alias, f), &list, f.kind)
            }
            Filter::InRows {
                field,
                model: other,
                take,
                filter,
            } => {
                let f = field_of(model, *field)?;
                let target = self.model(*other)?;
                let t = field_of(target, *take)?;
                // The inner table gets its own scope, so its names never mix with ours.
                let sub = self.scope();
                // The WHERE of the subquery keeps only the rows for which it is
                // true, so its own NOTs are counted from none, whatever stands
                // around it. Around it, NOT IN is unknown for every row when the
                // list holds one empty value, so then the empty values are left out.
                let negated = std::mem::replace(&mut self.negated, false);
                let inner = self.filter(target, &sub, filter);
                self.negated = negated;
                let mut inner = inner?;
                if negated && t.nullable {
                    inner = format!("({inner}) AND {} IS NOT NULL", self.column(&sub, &t.name));
                }
                self.d.in_rows(
                    &self.d.comparable(&self.compared(alias, f), f.kind),
                    &self.d.comparable(&self.compared(&sub, t), t.kind),
                    &format!("FROM {} WHERE {inner}", self.table(target, &sub)),
                    f.kind,
                )
            }
            Filter::Contains { field, slot, fold } => {
                let f = text_field(field_of(model, *field)?, "contains")?;
                let value = self.arg(*slot, Kind::Text, false)?;
                let column = self.compared(alias, f);
                match fold {
                    true => self.d.folded(&column, &value, false),
                    false => self.d.contains(&column, &value),
                }
            }
            Filter::StartsWith { field, slot, fold } => {
                let f = text_field(field_of(model, *field)?, "starts_with")?;
                let value = self.arg(*slot, Kind::Text, false)?;
                let column = self.compared(alias, f);
                match fold {
                    true => self.d.folded(&column, &value, true),
                    false => self.d.starts_with(&column, &value),
                }
            }
            Filter::Search { field, slot } => {
                let f = text_field(field_of(model, *field)?, "search")?;
                let value = self.arg(*slot, Kind::Text, false)?;
                // The plain column: the search index is on it, with its own collation.
                let null_matters = self.negated && f.nullable;
                self.d.search(&self.column(alias, &f.name), &value, null_matters)?
            }
            Filter::All(list) => self.join(model, alias, list, "AND", "TRUE")?,
            Filter::Any(list) => self.join(model, alias, list, "OR", "FALSE")?,
            Filter::Not(inner) => {
                self.negated = !self.negated;
                let inner = self.filter(model, alias, inner);
                self.negated = !self.negated;
                format!("NOT ({})", inner?)
            }
        })
    }

    /// Several conditions with one word between them. An empty list is `empty`.
    fn join(
        &mut self,
        model: &Model,
        alias: &str,
        list: &[Filter],
        word: &str,
        empty: &str,
    ) -> Result<String, String> {
        if list.is_empty() {
            return Ok(empty.to_owned());
        }
        let mut parts = Vec::with_capacity(list.len());
        for item in list {
            parts.push(format!("({})", self.filter(model, alias, item)?));
        }
        Ok(parts.join(&format!(" {word} ")))
    }
}

fn is_text_like(kind: Kind) -> bool {
    matches!(kind, Kind::Text | Kind::Uuid)
}

fn sign_text(sign: Sign) -> &'static str {
    match sign {
        Sign::Equal => "=",
        Sign::NotEqual => "<>",
        Sign::Less => "<",
        Sign::LessEqual => "<=",
        Sign::Greater => ">",
        Sign::GreaterEqual => ">=",
    }
}
