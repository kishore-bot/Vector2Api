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
                format!("{} {} {value}", self.column(alias, &f.name), sign_text(*sign))
            }
            Filter::Same { field, sign, slot } => {
                let f = field_of(model, *field)?;
                let value = self.arg(*slot, f.kind, false)?;
                let column = self.column(alias, &f.name);
                match sign {
                    Sign::Equal => self.d.equal_or_empty(&column, &value),
                    Sign::NotEqual => self.d.differs_or_filled(&column, &value),
                    _ => return Err("a same-filter is only Equal or NotEqual".into()),
                }
            }
            Filter::Null { field, empty } => {
                let f = field_of(model, *field)?;
                let not = if *empty { "" } else { "NOT " };
                format!("{} IS {not}NULL", self.column(alias, &f.name))
            }
            Filter::In { field, slot } => {
                let f = field_of(model, *field)?;
                // An empty list makes `= ANY` false, which is what the plan wants.
                let list = self.arg(*slot, f.kind, true)?;
                format!("{} = ANY({list})", self.column(alias, &f.name))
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
                let inner = self.filter(target, &sub, filter)?;
                format!(
                    "{} IN (SELECT {} FROM {} WHERE {inner})",
                    self.column(alias, &f.name),
                    self.column(&sub, &t.name),
                    self.table(target, &sub)
                )
            }
            Filter::Contains { field, slot } => {
                let f = text_field(field_of(model, *field)?, "contains")?;
                let value = self.arg(*slot, Kind::Text, false)?;
                self.d.contains(&self.column(alias, &f.name), &value)
            }
            Filter::StartsWith { field, slot } => {
                let f = text_field(field_of(model, *field)?, "starts_with")?;
                let value = self.arg(*slot, Kind::Text, false)?;
                self.d.starts_with(&self.column(alias, &f.name), &value)
            }
            Filter::Search { field, slot } => {
                let f = text_field(field_of(model, *field)?, "search")?;
                let value = self.arg(*slot, Kind::Text, false)?;
                self.d.search(&self.column(alias, &f.name), &value)
            }
            Filter::All(list) => self.join(model, alias, list, "AND", "TRUE")?,
            Filter::Any(list) => self.join(model, alias, list, "OR", "FALSE")?,
            Filter::Not(inner) => format!("NOT ({})", self.filter(model, alias, inner)?),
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
