//! The row rules of `only`: which rows of a model a permission may see. They are
//! read once at the start and put into the plans by [`crate::restrict`], so no
//! request runs Python for them and no request builds a text.

use std::sync::Arc;

use v2_sdk::Val;

use crate::check_plan::check_wheres;
use crate::check_value::{kind_name, Ctx};
use crate::datum::Datum;
use crate::decode_expr::cond as decode_cond;
use crate::error::{Error, Res};
use crate::cells::{fields, id, ids, list, text};
use crate::model::{Catalog, FieldId, Kind, Model, ModelId};
use crate::plan::{CallerPart, Cond, Value};

/// A set of rules is a mask of this many bits.
pub const MAX_RULES: usize = 64;

/// One rule: the rows of `model` that a caller may see.
#[derive(Clone, Debug)]
pub struct Rule {
    /// The class of the rule, for messages.
    pub name: Box<str>,
    pub model: ModelId,
    pub cond: Cond,
    /// What a row must be once it is written. None: `cond` counts for it too.
    pub after: Option<Cond>,
}

/// The rules of an app and its rule sets. A set is the rules of one permission;
/// its number is its place in `sets`, and bit k of its mask is rule k.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    pub list: Vec<Rule>,
    pub sets: Vec<u64>,
    /// No rule of `only`, but as much a condition on every answer: the item
    /// classes that routes written in Python promise for a page.
    pub views: crate::compile::Views,
    /// [`crate::driver::Driver::referring`], for the models of the app.
    pub referring: Option<std::sync::Arc<Catalog>>,
}

/// Who a run is for. `Absent` is not the same as `Unruled`: a caller of `db.run/1`
/// that gives no item for the rules gets an error on a ruled plan, never its rows.
#[derive(Clone, Debug)]
pub enum Rights {
    Absent,
    /// The item is NULL: no rule counts for this call.
    Unruled,
    Caller(Caller),
}

/// The rule sets of the route and the values of its caller.
#[derive(Clone, Debug)]
pub struct Caller {
    pub sets: Vec<u16>,
    /// Null when there is no user, such as a job or a public route.
    pub user: Datum,
    /// A list of texts.
    pub permissions: Datum,
}

/// The values of a caller that a condition reads.
const READS_USER: u8 = 1;
pub const READS_TENANT: u8 = 2;
const READS_PERMISSIONS: u8 = 4;

fn part_bit(value: &Value) -> u8 {
    match value {
        Value::Caller(CallerPart::User) => READS_USER,
        Value::Caller(CallerPart::Tenant) => READS_TENANT,
        Value::Caller(CallerPart::Permissions) => READS_PERMISSIONS,
        _ => 0,
    }
}

/// Which values of the caller the condition reads, at any depth.
#[must_use]
pub fn reads(cond: &Cond) -> u8 {
    match cond {
        Cond::Compare { value, .. }
        | Cond::Contains { value, .. }
        | Cond::StartsWith { value, .. }
        | Cond::Search { value, .. } => part_bit(value),
        Cond::In { values, .. } => part_bit(values),
        Cond::InRows { wheres, .. } | Cond::All(wheres) | Cond::Any(wheres) => {
            wheres.iter().fold(0, |found, inner| found | reads(inner))
        }
        Cond::Not(inner) => reads(inner),
        Cond::Given { value, part } => part_bit(value) | reads(part),
    }
}

impl Rules {
    /// The rules that any set holds.
    #[must_use]
    pub fn all(&self) -> u64 {
        self.sets.iter().fold(0, |found, set| found | set)
    }

    /// The values of a caller that the rules of `mask` read.
    #[must_use]
    pub fn reads_of(&self, mask: u64) -> u8 {
        self.picked(mask).fold(0, |found, rule| found | reads(&rule.cond) | rule.after.as_ref().map_or(0, reads))
    }

    /// The rules whose bit is set in `mask`.
    pub fn picked(&self, mask: u64) -> impl Iterator<Item = &Rule> {
        self.list.iter().enumerate().filter(move |(place, _)| mask & (1 << place) != 0).map(|(_, rule)| rule)
    }

    /// Checks each rule against the catalog, with the checks of a `where=` and the
    /// limits of a rule.
    ///
    /// # Errors
    /// A rule reads what a rule cannot read. The message names the rule.
    pub fn check(&self, cat: &Catalog) -> Res<()> {
        for rule in &self.list {
            let at = format!("rule \"{}\" (only)", rule.name);
            if cat.models.get(usize::from(rule.model.0)).is_none() {
                return Err(Error::new(at, format!("model {} does not exist", rule.model.0)));
            }
            for cond in std::iter::once(&rule.cond).chain(&rule.after) {
                allowed(cat, rule.model, cond, &at)?;
                let ctx = Ctx { cat, steps: &[], index: 0, rule: true, at: at.clone() };
                let mut givens = 0;
                check_wheres(&ctx, rule.model, std::slice::from_ref(cond), &mut givens)?;
            }
        }
        Ok(())
    }
}

/// What a rule may hold: columns of its model against the caller and fixed
/// values, joined, and rows of another model.
fn allowed(cat: &Catalog, model: ModelId, cond: &Cond, at: &str) -> Res<()> {
    let refuse = |why: String| Err(Error::new(at, why));
    let kind_of = |field: FieldId| {
        let found = cat.models.get(usize::from(model.0)).and_then(|m| m.fields.get(usize::from(field.0)));
        found.ok_or_else(|| Error::new(at, format!("field {} does not exist", field.0)))
    };
    let value_of = |field: FieldId, value: &Value, list: bool| -> Res<()> {
        let target = kind_of(field)?;
        match value {
            Value::Const(_) | Value::Now => Ok(()),
            Value::Caller(part) => {
                if list != (*part == CallerPart::Permissions) {
                    return refuse("compare user.user_id and user.tenant with ==, and use in_() for user.permissions".into());
                }
                if !matches!(target.kind, Kind::Text | Kind::Uuid) {
                    return refuse(format!(
                        "field \"{}\" is {}; the values of a caller are text, so compare them with a text or uuid field",
                        target.name,
                        kind_name(target.kind)
                    ));
                }
                Ok(())
            }
            Value::Arg { .. }
            | Value::Row { .. }
            | Value::Counted(_)
            | Value::Inserted(_)
            | Value::Clock(_)
            | Value::Item { .. }
            | Value::Column(_)
            | Value::Math { .. } => refuse("a rule reads user.user_id, user.tenant, user.permissions, fixed values and now only".into()),
        }
    };
    match cond {
        Cond::Compare { field, value, .. } => value_of(*field, value, false),
        Cond::Contains { field, value, .. } | Cond::StartsWith { field, value, .. } => value_of(*field, value, false),
        Cond::In { field, values } => value_of(*field, values, true),
        Cond::InRows { model: other, wheres, .. } => {
            wheres.iter().try_for_each(|inner| allowed(cat, *other, inner, at))
        }
        Cond::All(items) | Cond::Any(items) => items.iter().try_for_each(|inner| allowed(cat, model, inner, at)),
        Cond::Not(inner) => allowed(cat, model, inner, at),
        Cond::Search { .. } => refuse("a rule cannot use search(); compare columns".into()),
        Cond::Given { .. } => refuse("a rule cannot use optional(); it always counts".into()),
    }
}

/// The fifth value of `db.load/1`: `[[name, model, condition, after], ...], [[rule, ...], ...]`.
/// `after` is a condition or NULL.
///
/// # Errors
/// The form is wrong, or there are too many rules.
pub fn decode(raw: &Val) -> Res<Rules> {
    const AT: &str = "decode_rules";
    let f = fields(raw, 2, AT)?;
    let mut rules = Rules::default();
    for cell in list(&f[0], AT)? {
        let item = fields(cell, 4, AT)?;
        rules.list.push(Rule {
            name: text(&item[0], AT)?.into(),
            model: ModelId(id(&item[1], AT)?),
            cond: decode_cond(&item[2], 0)?,
            after: match &item[3] {
                Val::Null => None,
                cond => Some(decode_cond(cond, 0)?),
            },
        });
    }
    if rules.list.len() > MAX_RULES {
        return Err(Error::new(AT, format!("more than {MAX_RULES} rules with only; join some of them")));
    }
    for cell in list(&f[1], AT)? {
        let mut mask = 0_u64;
        for place in ids(cell, AT)? {
            if usize::from(place) >= rules.list.len() {
                return Err(Error::new(AT, format!("a set names rule {place}, which does not exist")));
            }
            mask |= 1 << place;
        }
        rules.sets.push(mask);
    }
    Ok(rules)
}

/// The words of a text, for a look at which tables a statement names.
pub(crate) fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|word| !word.is_empty())
}

/// The first of `tables` that `sql` names, quoted or not. A text in quotes counts
/// too: a refusal too many is better than a statement that reads ruled rows.
#[must_use]
pub fn named_table<'t>(sql: &str, tables: &'t [Arc<str>]) -> Option<&'t str> {
    tables.iter().map(AsRef::as_ref).find(|table| words(sql).any(|word| word.eq_ignore_ascii_case(table)))
}

/// The first model whose table `sql` names without the column that marks a row as
/// deleted, and that column.
#[must_use]
pub fn shows_deleted<'c>(sql: &str, catalog: &'c Catalog) -> Option<(&'c Model, &'c str)> {
    let names = |wanted: &str| words(sql).any(|word| word.eq_ignore_ascii_case(wanted));
    catalog.models.iter().find_map(|model| {
        let column = &*model.field(model.deleted?).name;
        (names(&model.table) && !names(column)).then_some((model, column))
    })
}
