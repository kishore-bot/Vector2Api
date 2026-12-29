//! `Filter` to `Cond`, once at startup. Negation is pushed down to the single
//! conditions, because MongoDB's `$nor` matches empty fields where SQL does not.

use v2_db::model::{Catalog, FieldId, Kind, Model, ModelId};
use v2_db::op::Filter;
use v2_db::plan::Sign;

use crate::cond::{Cmp, Cond, Sub};
use crate::spec::{Coll, Key, key};

/// Makes the conditions of one statement. The subqueries of all of them are
/// collected in the order in which they must run.
pub(crate) struct Compiler<'a> {
    pub catalog: &'a Catalog,
    pub subs: Vec<Sub>,
    /// A text search is in this query already: MongoDB takes one.
    searched: bool,
}

/// Where a condition stands: under `not`, and under `|`.
#[derive(Clone, Copy, Default)]
struct At {
    negated: bool,
    either: bool,
}

impl<'a> Compiler<'a> {
    pub fn new(catalog: &'a Catalog) -> Self {
        Self { catalog, subs: Vec::new(), searched: false }
    }

    pub fn model(&self, id: ModelId) -> Result<&'a Model, String> {
        let model = self
            .catalog
            .models
            .get(usize::from(id.0))
            .ok_or_else(|| format!("model {} does not exist", id.0))?;
        usable(model)?;
        Ok(model)
    }

    /// The condition of one query on `model`.
    pub fn filter(&mut self, model: &Model, filter: &Filter) -> Result<Cond, String> {
        self.searched = false;
        self.cond(model, filter, At::default())
    }

    fn comparable(model: &Model, id: FieldId) -> Result<Key, String> {
        let found = key(model, id)?;
        if found.kind == Kind::Json {
            return Err(format!(
                "{}.{} is stored as JSON, so MongoDB cannot compare it. Store the value in a column of its own",
                model.name, found.name
            ));
        }
        Ok(found)
    }

    fn cond(&mut self, model: &Model, filter: &Filter, at: At) -> Result<Cond, String> {
        let negated = at.negated;
        Ok(match filter {
            Filter::Compare { field, sign, slot } => Cond::Compare {
                key: Self::comparable(model, *field)?,
                cmp: cmp(*sign, negated),
                slot: *slot,
            },
            Filter::Same { field, sign, slot } => Cond::Same {
                key: Self::comparable(model, *field)?,
                equal: match sign {
                    Sign::Equal => !negated,
                    Sign::NotEqual => negated,
                    _ => return Err("a same-filter is only Equal or NotEqual".into()),
                },
                slot: *slot,
            },
            Filter::Null { field, empty } => Cond::Null {
                name: key(model, *field)?.name,
                empty: *empty != negated,
            },
            Filter::In { field, slot } => Cond::In {
                key: Self::comparable(model, *field)?,
                negated,
                slot: *slot,
            },
            Filter::InRows { field, model: other, take, filter } => {
                let outer = Self::comparable(model, *field)?;
                let target = self.model(*other)?;
                let take = Self::comparable(target, *take)?;
                // The subquery is a query of its own: its own search, and no `not` from outside.
                let searched = std::mem::take(&mut self.searched);
                let inner = self.cond(target, filter, At::default());
                self.searched = searched;
                let inner = inner?;
                self.subs.push(Sub { coll: Coll::new(&target.table), take, filter: inner });
                Cond::InSub { key: outer, negated, sub: self.subs.len() - 1 }
            }
            Filter::Clock { field, sign, plus } => Cond::Clock {
                name: key(model, *field)?.name,
                cmp: cmp(*sign, negated),
                plus: *plus,
            },
            Filter::Contains { field, slot, fold } => Cond::Text {
                name: text(model, *field, "contains")?,
                start: false,
                fold: *fold,
                negated,
                slot: *slot,
            },
            Filter::StartsWith { field, slot, fold } => Cond::Text {
                name: text(model, *field, "starts_with")?,
                start: true,
                fold: *fold,
                negated,
                slot: *slot,
            },
            Filter::Search { field, slot } => {
                if negated || at.either {
                    return Err("MongoDB cannot search inside | or ~. Put .search(...) next to the other conditions".into());
                }
                if std::mem::replace(&mut self.searched, true) {
                    return Err("MongoDB takes one search in a query. Search once, or use contains for the other".into());
                }
                one_searchable(model)?;
                Cond::Search { name: text(model, *field, "search")?, slot: *slot }
            }
            Filter::All(items) => self.join(model, items, at, negated)?,
            Filter::Any(items) => self.join(model, items, at, !negated)?,
            Filter::Not(inner) => self.cond(model, inner, At { negated: !negated, ..at })?,
        })
    }

    /// `either` says what the list becomes after the negation is pushed down.
    fn join(&mut self, model: &Model, items: &[Filter], at: At, either: bool) -> Result<Cond, String> {
        let inner = At { either: at.either || (either && items.len() > 1), ..at };
        let parts = items
            .iter()
            .map(|item| self.cond(model, item, inner))
            .collect::<Result<Vec<_>, _>>()?
            .into_boxed_slice();
        Ok(if either { Cond::Any(parts) } else { Cond::All(parts) })
    }
}

/// `NOT (a < b)` is `a >= b` in SQL too, because an empty value gives neither.
fn cmp(sign: Sign, negated: bool) -> Cmp {
    match (sign, negated) {
        (Sign::Equal, false) | (Sign::NotEqual, true) => Cmp::Equal,
        (Sign::NotEqual, false) | (Sign::Equal, true) => Cmp::NotEqual,
        (Sign::Less, false) | (Sign::GreaterEqual, true) => Cmp::Less,
        (Sign::LessEqual, false) | (Sign::Greater, true) => Cmp::LessEqual,
        (Sign::Greater, false) | (Sign::LessEqual, true) => Cmp::Greater,
        (Sign::GreaterEqual, false) | (Sign::Less, true) => Cmp::GreaterEqual,
    }
}

fn text(model: &Model, id: FieldId, word: &str) -> Result<Box<str>, String> {
    let found = key(model, id)?;
    if !matches!(found.kind, Kind::Text | Kind::Uuid) {
        return Err(format!("{word} needs a text field, and {}.{} is not one", model.name, found.name));
    }
    Ok(found.name)
}

/// MongoDB has one text index for each collection.
pub(crate) fn one_searchable(model: &Model) -> Result<(), String> {
    if model.fields.iter().filter(|field| field.searchable).count() > 1 {
        return Err(format!(
            "{}: MongoDB has one text index per collection, so make one field Searchable()",
            model.name
        ));
    }
    Ok(())
}

/// Names that MongoDB or this module already uses.
pub(crate) fn usable(model: &Model) -> Result<(), String> {
    let table = &*model.table;
    if table == crate::spec::COUNTERS || table.starts_with("system.") || table.contains(['$', '\0']) {
        return Err(format!("{}: the table name {table} is taken by MongoDB. Rename the table", model.name));
    }
    for field in &model.fields {
        let name = &*field.name;
        if name == "_id" || name.starts_with(crate::spec::OWN) || name.starts_with('$') || name.contains(['.', '\0']) {
            return Err(format!("{}: MongoDB cannot use the field name {name}. Rename the field", model.name));
        }
    }
    Ok(())
}
