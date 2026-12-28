//! Values and conditions of the compiler: where each value comes from, the tenant
//! and deleted rules that every filter gets, and the owned rule of written links.

use std::sync::Arc;

use crate::compile::{Build, Shape};
use crate::compile_step::model_of;
use crate::datum::Datum;
use crate::op::{Filter, Owned, Put, Slot};
use crate::error::Res;
use crate::model::{FieldId, Kind, ModelId};
use crate::plan::{Cond, Math, Sign, Value};
use crate::program::Source;
use crate::seal::Column;

impl<'a> Build<'a> {
    /// Where the value of `value` comes from. A `Row` or a `Counted` reads an
    /// earlier statement; an `Item` reads the list of `each=`.
    pub fn source(&mut self, value: &Value) -> Res<Source> {
        Ok(match value {
            Value::Const(datum) => Source::Const(datum.clone()),
            Value::Arg { arg, path } => Source::Arg {
                arg: *arg,
                path: path.clone().into_boxed_slice(),
            },
            Value::Now => Source::Now,
            Value::Caller(part) => Source::Caller(*part),
            Value::Row { step, field } => {
                let produced = self.produced_of(step.0)?;
                let column = crate::program::column_of(&produced.cols, *field).ok_or_else(|| {
                    self.fail(format!(
                        "step {} does not give field {}; the check should have added it",
                        step.0, field.0
                    ))
                })?;
                let from = self.plan.steps.get(usize::from(step.0)).and_then(model_of);
                let span = match from {
                    Some(model) => self.field(model, *field)?.kind == Kind::Duration,
                    None => false,
                };
                let prior = Source::Prior { op: produced.op, column, span };
                // A JSON field comes back as its document: read it into values.
                match from.map(|model| self.field(model, *field)).transpose()? {
                    Some(found) if found.shape.is_some() => Source::Cells {
                        of: Box::new(prior),
                        shape: found.shape.clone().ok_or_else(|| self.fail("internal: a shape"))?,
                        field: found.name.clone(),
                    },
                    Some(found) if found.encrypted => {
                        let owner = self.model(from.ok_or_else(|| self.fail("internal: a row reads no model"))?)?;
                        let key = crate::program::column_of(&produced.cols, owner.key)
                            .ok_or_else(|| self.fail("internal: a sealed value needs the key of its row"))?;
                        Source::Open {
                            of: Box::new(prior),
                            key: Box::new(Source::Prior { op: produced.op, column: key, span: false }),
                            column: Column::of(owner, *field),
                        }
                    }
                    _ => prior,
                }
            }
            Value::Counted(step) => {
                let produced = self.produced_of(step.0)?;
                match produced.shape {
                    Shape::Count => Source::Prior {
                        op: produced.op,
                        column: produced.column,
                        span: false,
                    },
                    _ => Source::Changed { op: produced.op },
                }
            }
            Value::Inserted(step) => {
                let produced = self.produced_of(step.0)?;
                Source::Prior {
                    op: produced.op,
                    column: u16::try_from(produced.cols.len()).unwrap_or(u16::MAX),
                    span: false,
                }
            }
            Value::Clock(_) => return Err(self.fail("the database clock is a whole new value or one side of a condition")),
            Value::Math { op, left, right } => Source::Math {
                op: *op,
                left: Box::new(self.source(left)?),
                right: Box::new(self.source(right)?),
            },
            Value::Item { path } => match self.item.clone() {
                Some(list) => Source::Items {
                    of: Box::new(list),
                    path: path.clone().into_boxed_slice(),
                },
                None => return Err(self.fail("Item is used outside each=")),
            },
            Value::Column(_) => return Err(self.fail("Column is used outside a change")),
        })
    }

    pub fn slot_of(&mut self, value: &Value) -> Res<Slot> {
        let src = self.source(value)?;
        Ok(self.slot(src))
    }

    /// What goes into a field: for a JSON field the document of the value, and
    /// with `many` one for each item of a list. Other fields take the value.
    pub fn written(&mut self, model: ModelId, field: FieldId, src: Source, many: bool) -> Res<Source> {
        let target = self.field(model, field)?;
        let Some(shape) = &target.shape else {
            return Ok(src);
        };
        // A record is matched by the place of its fields, so a value of another
        // shape would put a value under the wrong name.
        if let Source::Cells { shape: from, field: other, .. } = &src
            && !from.node().fits(shape.node())
        {
            let name = &target.name;
            return Err(self.fail(format!(
                "the JSON field \"{other}\" has another type than \"{name}\"; give both fields the same type"
            )));
        }
        // A constant is turned into its document once, and a wrong one stops the start.
        if let Source::Const(datum) = &src {
            let document = shape
                .document(datum, &target.name)
                .map_err(|fault| self.fail(format!("a constant does not fit: {fault:?}")))?;
            return Ok(Source::Const(document));
        }
        Ok(Source::Document {
            of: Box::new(src),
            shape: Arc::clone(shape),
            field: target.name.clone(),
            many,
        })
    }

    /// A slot for the value of a field. Once its trip has filled it, the value must
    /// have the kind of the field.
    pub fn field_slot(&mut self, model: ModelId, field: FieldId, value: &Value) -> Res<Slot> {
        let kind = self.field(model, field)?.kind;
        let src = self.source(value)?;
        let src = self.written(model, field, src, false)?;
        // A document is checked while it is made.
        let document = matches!(src, Source::Document { .. });
        let slot = self.slot_for(src, Some(kind));
        if !document {
            self.typed(slot, kind);
        }
        self.byte_limit(model, field, slot)?;
        Ok(slot)
    }

    /// A bytes value is at most as long as its field says.
    pub fn byte_limit(&mut self, model: ModelId, field: FieldId, slot: Slot) -> Res<()> {
        let target = self.field(model, field)?;
        if target.kind == Kind::Bytes {
            self.bytes_slot(slot, target.max_bytes);
        }
        Ok(())
    }

    /// The value written into a column: a slot, the column itself, or arithmetic.
    /// A field that refers to another model is set only from a plain value, so the
    /// owner check always applies to it.
    pub fn put_of(&mut self, model: ModelId, field: FieldId, value: &Value) -> Res<Put> {
        let target = self.field(model, field)?;
        // A document is not counted, and it is copied only between fields of one type.
        let source = match value {
            Value::Column(column) => Some(self.field(model, *column)?),
            _ => None,
        };
        if let Some(source) = source {
            let fits = match (&source.shape, &target.shape) {
                (Some(from), Some(to)) => from.node().fits(to.node()),
                (from, to) => from.is_none() == to.is_none(),
            };
            if !fits {
                let (from, to) = (source.name.clone(), target.name.clone());
                return Err(self.fail(format!(
                    "\"{to}\" cannot take the value of \"{from}\": a JSON field takes a field of its own type only"
                )));
            }
        }
        if (target.encrypted || source.is_some_and(|source| source.encrypted)) && matches!(value, Value::Column(_)) {
            return Err(self.fail("an encrypted value cannot be copied between columns: it is bound to its column"));
        }
        if target.shape.is_some() && matches!(value, Value::Math { .. }) {
            let name = target.name.clone();
            return Err(self.fail(format!("field \"{name}\" is a list stored as JSON; give it a whole new value")));
        }
        // Decimals are text in Rust, so arithmetic on them would not be exact.
        if target.kind == Kind::Decimal && matches!(value, Value::Math { .. }) {
            let name = target.name.clone();
            return Err(self.fail(format!(
                "field \"{name}\" is a decimal; arithmetic on decimals is not exact here, so compute the value outside and send it"
            )));
        }
        if let Value::Math { op, left, right } = value {
            // A plain number added to a duration would be microseconds.
            let number = |one: &Value| matches!(one, Value::Const(Datum::Int(_) | Datum::Float(_)));
            let wrong = match target.kind {
                Kind::TimeOfDay => true,
                Kind::Duration => *op != Math::Mul && (number(left) || number(right)),
                _ => false,
            };
            if wrong {
                let name = target.name.clone();
                return Err(self.fail(format!(
                    "field \"{name}\" is a {}; add or subtract a timedelta to a duration, and give a time of day a whole new value",
                    crate::check_value::kind_name(target.kind)
                )));
            }
        }
        if target.refers.is_some() && !plain(value) {
            let name = target.name.clone();
            return Err(self.fail(format!(
                "field \"{name}\" refers to another model, so set it from an argument, a constant, a row or an item"
            )));
        }
        Ok(match value {
            Value::Column(column) => Put::Column(*column),
            Value::Clock(plus) => Put::Clock(self.seconds(plus.as_deref())?),
            Value::Math { op, left, right } => Put::Math {
                op: *op,
                left: Box::new(self.put_of(model, field, left)?),
                right: Box::new(self.put_of(model, field, right)?),
            },
            other => Put::Slot(self.field_slot(model, field, other)?),
        })
    }

    /// The slot of the seconds that are added to the database clock, checked when run.
    pub fn seconds(&mut self, plus: Option<&Value>) -> Res<Option<Slot>> {
        let Some(value) = plus else {
            return Ok(None);
        };
        let src = self.source(value)?;
        let slot = self.slot_for(src, Some(Kind::Int));
        self.range_slot(slot, -MAX_SECONDS, MAX_SECONDS, "seconds");
        Ok(Some(slot))
    }

    /// The new values of a `change` or a `save` of one model.
    pub fn puts(&mut self, model: ModelId, set: &[(FieldId, Value)]) -> Res<Vec<(FieldId, Put)>> {
        set.iter()
            .map(|(field, value)| -> Res<(FieldId, Put)> { Ok((*field, self.put_of(model, *field, value)?)) })
            .collect()
    }

    /// Counts the version up by one on every write, in the same statement.
    pub fn bump(&mut self, model: ModelId, puts: &mut Vec<(FieldId, Put)>) -> Res<()> {
        let Some(version) = self.model(model)?.version else {
            return Ok(());
        };
        let one = self.constant(Datum::Int(1));
        puts.push((
            version,
            Put::Math {
                op: Math::Add,
                left: Box::new(Put::Column(version)),
                right: Box::new(Put::Slot(one)),
            },
        ));
        Ok(())
    }

    /// The tenant of the request. Any filter on a tenant model uses this slot.
    pub fn tenant_slot(&mut self) -> Slot {
        self.tenant_used = true;
        self.slot(Source::Tenant)
    }

    /// The rules that every statement on a model gets: the tenant, and not deleted.
    pub fn base(&mut self, model: ModelId) -> Res<Vec<Filter>> {
        let owner = self.model(model)?;
        let mut out = Vec::with_capacity(2);
        if let Some(tenant) = owner.tenant {
            let slot = self.tenant_slot();
            out.push(Filter::Compare {
                field: tenant,
                sign: Sign::Equal,
                slot,
            });
        }
        if let Some(deleted) = owner.deleted {
            out.push(Filter::Null {
                field: deleted,
                empty: true,
            });
        }
        Ok(out)
    }

    /// The rows of a statement: the base rules and the conditions of `where=`.
    pub fn scope(&mut self, model: ModelId, wheres: &[Cond]) -> Res<Filter> {
        let mut parts = self.base(model)?;
        for cond in wheres {
            if let Some(filter) = self.filter(cond)? {
                parts.push(filter);
            }
        }
        Ok(Filter::All(parts))
    }

    /// One condition. `None` when it is an `optional(...)` that is left out.
    pub fn filter(&mut self, cond: &Cond) -> Res<Option<Filter>> {
        Ok(Some(match cond {
            Cond::Compare { field, sign, value } => {
                if let Some(model) = self.model_now
                    && self.field(model, *field)?.encrypted
                {
                    return Ok(Some(self.blind_filter(model, *field, *sign, value)?));
                }
                if let Value::Clock(plus) = value {
                    let plus = self.seconds(plus.as_deref())?;
                    return Ok(Some(Filter::Clock {
                        field: *field,
                        sign: *sign,
                        plus,
                    }));
                }
                if let Value::Const(Datum::Null) = value {
                    return Ok(Some(match sign {
                        Sign::Equal => Filter::Null {
                            field: *field,
                            empty: true,
                        },
                        Sign::NotEqual => Filter::Null {
                            field: *field,
                            empty: false,
                        },
                        _ => Filter::Any(Vec::new()),
                    }));
                }
                let model = self
                    .model_now
                    .ok_or_else(|| self.fail("internal: a condition has no model"))?;
                let nullable = self.field(model, *field)?.nullable;
                let slot = self.field_slot(model, *field, value)?;
                // A value that may be None against a field that is never empty:
                // `==` must find nothing, `!=` and `~(==)` every row. The plain
                // comparison does the first; `Same` does the other two.
                let may_be_none = !matches!(value, Value::Const(_) | Value::Now | Value::Caller(_));
                let same = match sign {
                    Sign::Equal => nullable || (may_be_none && self.odd_not),
                    Sign::NotEqual => nullable || (may_be_none && !self.odd_not),
                    _ => false,
                };
                if same {
                    Filter::Same {
                        field: *field,
                        sign: *sign,
                        slot,
                    }
                } else {
                    Filter::Compare {
                        field: *field,
                        sign: *sign,
                        slot,
                    }
                }
            }
            Cond::In { field, values } => {
                let model = self
                    .model_now
                    .ok_or_else(|| self.fail("internal: a condition has no model"))?;
                let kind = self.field(model, *field)?.kind;
                let src = without_nulls(self.source(values)?);
                Filter::In {
                    field: *field,
                    slot: self.slot_for(src, Some(kind)),
                }
            }
            Cond::InRows {
                field,
                model,
                take,
                wheres,
            } => {
                let outer = self.model_now.replace(*model);
                // The inner rows are those for which the condition is true,
                // whatever stands around the test.
                let odd = std::mem::replace(&mut self.odd_not, false);
                let mut parts = self.base(*model)?;
                for inner in wheres {
                    if let Some(filter) = self.filter(inner)? {
                        parts.push(filter);
                    }
                }
                self.model_now = outer;
                self.odd_not = odd;
                Filter::InRows {
                    field: *field,
                    model: *model,
                    take: *take,
                    filter: Box::new(Filter::All(parts)),
                }
            }
            Cond::Contains { field, value, fold } => Filter::Contains {
                field: *field,
                slot: self.slot_of(value)?,
                fold: *fold,
            },
            Cond::StartsWith { field, value, fold } => Filter::StartsWith {
                field: *field,
                slot: self.slot_of(value)?,
                fold: *fold,
            },
            Cond::Search { field, value } => {
                let slot = self.slot_of(value)?;
                self.search_slot(slot);
                Filter::Search { field: *field, slot }
            }
            Cond::All(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    if let Some(filter) = self.filter(item)? {
                        out.push(filter);
                    }
                }
                Filter::All(out)
            }
            Cond::Any(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    if let Some(filter) = self.filter(item)? {
                        out.push(filter);
                    }
                }
                Filter::Any(out)
            }
            Cond::Not(inner) => {
                self.odd_not = !self.odd_not;
                let inner = self.filter(inner);
                self.odd_not = !self.odd_not;
                match inner? {
                    Some(filter) => Filter::Not(Box::new(filter)),
                    None => return Err(self.fail("optional(...) cannot be inside not(...)")),
                }
            }
            Cond::Given { value, part } => {
                let index = self.given_seen;
                self.given_seen += 1;
                let Value::Arg { arg, path } = value else {
                    return Err(self.fail("optional(...) checks an argument"));
                };
                if self.givens.len() <= index {
                    self.givens.push((*arg, path.clone().into_boxed_slice()));
                }
                let bit = self.mask.checked_shr(index as u32).unwrap_or(0) & 1;
                if bit == 1 {
                    // Those inside the part take their numbers, though they are left out.
                    self.given_seen += givens_in(part);
                    return Ok(None);
                }
                match self.filter(part)? {
                    Some(filter) => filter,
                    None => return Ok(None),
                }
            }
        }))
    }

    /// `==` and `!=` on an encrypted field ask the hash beside it, with every key.
    fn blind_filter(&mut self, model: ModelId, field: FieldId, sign: Sign, value: &Value) -> Res<Filter> {
        let owner = self.model(model)?;
        let beside = owner.blind_of(field).ok_or_else(|| self.fail("an encrypted field cannot be compared"))?;
        if let Value::Const(Datum::Null) = value {
            return Ok(Filter::Null { field: beside, empty: sign == Sign::Equal });
        }
        let src = Source::BlindAll { of: Box::new(self.source(value)?), column: Column::of(owner, field) };
        let found = Filter::In { field: beside, slot: self.slot_for(src, Some(Kind::Text)) };
        Ok(match sign {
            Sign::Equal => found,
            Sign::NotEqual => Filter::Not(Box::new(found)),
            _ => return Err(self.fail("an encrypted field is compared with == and != only")),
        })
    }

    /// The owned rule: a written link must point to a row of the same tenant that the
    /// rules of `only` let the caller see. The
    /// engine adds it here, so no step can leave it out.
    pub fn owned(&mut self, written: &[(FieldId, Slot)], model: ModelId, many: bool) -> Res<Vec<Owned>> {
        let mut out = Vec::new();
        for (field_id, slot) in written {
            let field = self.field(model, *field_id)?;
            let Some(reference) = field.refers else {
                continue;
            };
            let target = self.model(reference.model)?;
            let links = self.links;
            let ruled = links.iter().any(|(model, _)| *model == reference.model);
            if target.tenant.is_none() && !ruled {
                continue;
            }
            let key = target.key;
            let mut parts = self.base(reference.model)?;
            parts.push(if many {
                Filter::In { field: key, slot: *slot }
            } else {
                Filter::Compare {
                    field: key,
                    sign: Sign::Equal,
                    slot: *slot,
                }
            });
            for (_, cond) in links.iter().filter(|(model, _)| *model == reference.model) {
                let outer = self.model_now.replace(reference.model);
                let odd = std::mem::replace(&mut self.odd_not, false);
                let filter = self.filter(cond);
                self.model_now = outer;
                self.odd_not = odd;
                parts.extend(filter?);
            }
            out.push(Owned {
                model: reference.model,
                field: *field_id,
                filter: Filter::All(parts),
            });
        }
        Ok(out)
    }
}

/// The list of an `in_` without its None values, so no driver sees one: `not in`
/// would else find nothing when one value is None.
fn without_nulls(src: Source) -> Source {
    match src {
        Source::Const(Datum::List(items)) if items.iter().any(Datum::is_null) => {
            let filled: Vec<Datum> = items.iter().filter(|item| !item.is_null()).cloned().collect();
            Source::Const(Datum::List(filled.into()))
        }
        Source::Const(datum) => Source::Const(datum),
        other => Source::NoNulls { of: Box::new(other) },
    }
}

/// About a hundred years: far past any lease, and no date can overflow.
const MAX_SECONDS: i64 = 3_200_000_000;

/// The values that name a plain value or a row: an argument, a constant, a row or an item.
fn plain(value: &Value) -> bool {
    matches!(value, Value::Arg { .. } | Value::Const(_) | Value::Row { .. } | Value::Item { .. })
}

/// How many `optional(...)` stand inside a condition, counted as `check_plan` does.
fn givens_in(cond: &Cond) -> usize {
    match cond {
        Cond::Given { part, .. } => 1 + givens_in(part),
        Cond::All(items) | Cond::Any(items) | Cond::InRows { wheres: items, .. } => {
            items.iter().map(givens_in).sum()
        }
        Cond::Not(inner) => givens_in(inner),
        Cond::Compare { .. }
        | Cond::In { .. }
        | Cond::Contains { .. }
        | Cond::StartsWith { .. }
        | Cond::Search { .. } => 0,
    }
}
