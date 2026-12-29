//! Startup checks of single values: ids exist, `Column` and `Item` stand in their
//! place, kinds fit, and encrypted fields are not compared, searched or sorted.

use crate::datum::Datum;
use crate::error::{Error, Res};
use crate::model::{Catalog, Field, FieldId, Kind, Model, ModelId};
use crate::plan::{Step, Value};

/// What a step is, for a row or a count that another step reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Producer {
    /// A `get`, or an `add` with one row: one row with its fields.
    Row,
    /// A `count`, or the rows that a `change`, `remove` or `take` changed.
    Count,
    /// A `put`, for whether it added its row.
    Put,
}

/// Where a value may stand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allow {
    /// The model of the change, when `Column` is allowed.
    pub column: Option<ModelId>,
    /// `Item` is allowed: inside `add(..., each=...)` only.
    pub item: bool,
}

impl Allow {
    pub const NONE: Self = Self {
        column: None,
        item: false,
    };
}

/// What the checks see of the plan: the catalog, the steps and the place.
pub struct Ctx<'a> {
    pub cat: &'a Catalog,
    pub steps: &'a [Step],
    /// The step being checked; the answer uses the number of steps.
    pub index: usize,
    /// Checking a rule of `only`: it may read the caller.
    pub rule: bool,
    /// The function and the step, for messages.
    pub at: String,
}

impl Ctx<'_> {
    pub fn fail(&self, message: impl Into<String>) -> Error {
        Error::new(&self.at, message)
    }

    pub fn model(&self, id: ModelId) -> Res<&Model> {
        self.cat
            .models
            .get(usize::from(id.0))
            .ok_or_else(|| self.fail(format!("model {} does not exist", id.0)))
    }

    pub fn field(&self, model: ModelId, id: FieldId) -> Res<&Field> {
        let owner = self.model(model)?;
        owner.fields.get(usize::from(id.0)).ok_or_else(|| {
            self.fail(format!(
                "field {} does not exist on {}; use a field of that class",
                id.0, owner.name
            ))
        })
    }

    /// The model of an earlier step that gives a row or a count.
    pub fn producer(&self, step: u16, want: Producer) -> Res<ModelId> {
        let index = usize::from(step);
        if index >= self.index {
            return Err(self.fail(format!(
                "it reads step {step}, which comes later; a step can only read earlier steps"
            )));
        }
        match (&self.steps[index], want) {
            (Step::Get { model, .. }, Producer::Row) => Ok(*model),
            (Step::Add { model, each: None, .. }, Producer::Row) => Ok(*model),
            (Step::Put { model, .. }, Producer::Row | Producer::Put) => Ok(*model),
            (
                Step::Count { model, .. }
                | Step::Change { model, .. }
                | Step::Remove { model, .. }
                | Step::Take { model, .. },
                Producer::Count,
            ) => Ok(*model),
            _ => Err(self.fail(format!(
                "step {step} does not give {}; read a get, a single add or a put for a field, a count, change, remove or take for a number, and a put for was_new",
                match want {
                    Producer::Row => "a row",
                    Producer::Count => "a count",
                    Producer::Put => "a put",
                }
            ))),
        }
    }
}

/// The shape of a value: references exist, and `Column` and `Item` are placed well.
pub fn value(ctx: &Ctx<'_>, v: &Value, allow: Allow) -> Res<()> {
    match v {
        Value::Const(_) | Value::Arg { .. } | Value::Now => Ok(()),
        Value::Caller(_) if ctx.rule => Ok(()),
        Value::Caller(_) => Err(ctx.fail("only a rule of only reads the caller; give the value as an argument")),
        Value::Row { step, field } => {
            let model = ctx.producer(step.0, Producer::Row)?;
            ctx.field(model, *field).map(|_| ())
        }
        Value::Counted(step) => ctx.producer(step.0, Producer::Count).map(|_| ()),
        Value::Inserted(step) => ctx.producer(step.0, Producer::Put).map(|_| ()),
        Value::Clock(_) => Err(ctx.fail(
            "the database clock is only a whole new value of add, change, take or put, or one side of a condition",
        )),
        Value::Column(field) => match allow.column {
            Some(model) => ctx.field(model, *field).map(|_| ()),
            None => Err(ctx.fail(
                "Column is only for the new value of a change; in a where or a check use an arg, a row or a count",
            )),
        },
        Value::Item { .. } => {
            if allow.item {
                Ok(())
            } else {
                Err(ctx.fail(
                    "Item is only for each=; write the item's field inside add(..., each=...), not here",
                ))
            }
        }
        Value::Math { left, right, .. } => {
            // An item must stand alone; it is not put into a sum.
            let inner = Allow {
                column: allow.column,
                item: false,
            };
            value(ctx, left, inner)?;
            value(ctx, right, inner)
        }
    }
}

/// The database clock as a new value: every row of the statement gets the same
/// one, so not where each row brings its own values.
pub fn new_clock(ctx: &Ctx<'_>, field: &Field, plus: Option<&Value>) -> Res<()> {
    if matches!(ctx.steps.get(ctx.index), Some(Step::Add { each: Some(_), .. })) {
        return Err(ctx.fail("the database clock is not for add with each=; use now here"));
    }
    clock(ctx, field, plus)
}

/// The database clock against a time field, with seconds that are a whole
/// number. A condition of any step may use it: a lease is read by the clock that
/// wrote it.
pub fn clock(ctx: &Ctx<'_>, field: &Field, plus: Option<&Value>) -> Res<()> {
    if field.kind != Kind::Time {
        return Err(ctx.fail(format!("field \"{}\" is not a time, so it cannot take the database clock", field.name)));
    }
    match plus {
        None => Ok(()),
        Some(Value::Const(datum)) if !matches!(datum, Datum::Int(_)) => {
            Err(ctx.fail("the seconds added to the database clock are a whole number"))
        }
        Some(seconds) => value(ctx, seconds, Allow::NONE),
    }
}

/// A constant must have the kind of the field. Other values are checked when run.
pub fn fits(ctx: &Ctx<'_>, field: &Field, value: &Value) -> Res<()> {
    let Value::Const(datum) = value else {
        return Ok(());
    };
    if let Datum::Bytes(raw) = datum
        && field.kind == Kind::Bytes
        && raw.len() > field.max_bytes as usize
    {
        return Err(ctx.fail(format!("field \"{}\" takes at most {} bytes", field.name, field.max_bytes)));
    }
    if kind_fits(field.kind, datum) {
        return Ok(());
    }
    Err(ctx.fail(format!(
        "field \"{}\" is {}; write a {} value here, not {}",
        field.name,
        kind_name(field.kind),
        kind_name(field.kind),
        datum_name(datum)
    )))
}

pub fn kind_fits(kind: Kind, datum: &Datum) -> bool {
    matches!(
        (kind, datum),
        (_, Datum::Null)
            | (Kind::Bool, Datum::Bool(_))
            | (Kind::Int, Datum::Int(_))
            | (Kind::Float, Datum::Float(_) | Datum::Int(_))
            | (Kind::Decimal, Datum::Float(_) | Datum::Int(_) | Datum::Text(_))
            | (Kind::Text | Kind::Uuid | Kind::Date | Kind::TimeOfDay, Datum::Text(_))
            | (Kind::Duration, Datum::Duration(_))
            | (Kind::Time, Datum::Time(_))
            | (Kind::Bytes, Datum::Bytes(_))
            | (Kind::Json, Datum::Text(_) | Datum::List(_) | Datum::Bool(_) | Datum::Int(_) | Datum::Float(_))
    )
}

pub fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Bool => "bool",
        Kind::Int => "int",
        Kind::Float => "float",
        Kind::Text => "text",
        Kind::Date => "date",
        Kind::TimeOfDay => "time of day",
        Kind::Duration => "duration",
        Kind::Time => "time",
        Kind::Uuid => "uuid",
        Kind::Decimal => "decimal",
        Kind::Json => "json",
        Kind::Bytes => "bytes",
    }
}

fn datum_name(datum: &Datum) -> &'static str {
    match datum {
        Datum::Null => "None",
        Datum::Bool(_) => "a bool",
        Datum::Int(_) => "an int",
        Datum::Float(_) => "a float",
        Datum::Text(_) => "a text",
        Datum::Bytes(_) => "bytes",
        Datum::Time(_) => "a time",
        Datum::Duration(_) => "a duration",
        Datum::List(_) => "a list",
    }
}

/// The kinds that can be compared with each other. `None`: only known when run.
fn group(ctx: &Ctx<'_>, value: &Value) -> Option<(&'static str, bool)> {
    let of_kind = |kind: Kind| match kind {
        // A decimal is stored as a text, and compared with every number.
        Kind::Decimal => Some(("a number", true)),
        Kind::Int | Kind::Float => Some(("a number", false)),
        Kind::Text | Kind::Uuid | Kind::Date => Some(("a text", false)),
        // A text constant is its spelling.
        Kind::TimeOfDay => Some(("a text", false)),
        Kind::Duration => Some(("a duration", false)),
        Kind::Bool => Some(("a bool", false)),
        Kind::Time => Some(("a time", false)),
        Kind::Bytes => Some(("bytes", false)),
        Kind::Json => None,
    };
    match value {
        Value::Const(datum) => match datum {
            Datum::Null | Datum::List(_) => None,
            Datum::Int(_) | Datum::Float(_) => Some(("a number", false)),
            _ => Some((datum_name(datum), false)),
        },
        Value::Row { step, field } => {
            let model = ctx.producer(step.0, Producer::Row).ok()?;
            of_kind(ctx.field(model, *field).ok()?.kind)
        }
        Value::Counted(_) => Some(("a number", false)),
        Value::Inserted(_) => Some(("a bool", false)),
        _ => None,
    }
}

/// Two values of a check whose kinds are known must be comparable, or every call
/// would fail when it runs.
pub fn comparable(ctx: &Ctx<'_>, left: &Value, right: &Value) -> Res<()> {
    let (Some((a, a_decimal)), Some((b, b_decimal))) = (group(ctx, left), group(ctx, right)) else {
        return Ok(());
    };
    let decimal_text = (a_decimal && b == "a text") || (b_decimal && a == "a text");
    if a == b || decimal_text {
        return Ok(());
    }
    Err(ctx.fail(format!("a check compares {a} with {b}, which are never equal or in an order; compare values of one kind")))
}

/// A JSON field holds a whole document. The databases do not compare or sort
/// documents alike, so no plan may ask for it.
pub fn scalar(ctx: &Ctx<'_>, field: &Field, what: &str) -> Res<()> {
    if field.kind == Kind::Json {
        Err(ctx.fail(format!(
            "field \"{}\" is a list stored as JSON, so it cannot be {what}; use a plain field, or a model of its own",
            field.name
        )))
    } else if field.kind == Kind::Bytes {
        Err(ctx.fail(format!(
            "field \"{}\" is bytes, so it cannot be {what}; bytes are only compared with equal and not_equal",
            field.name
        )))
    } else {
        Ok(())
    }
}

/// An encrypted field cannot be compared, searched, sorted or grouped: each seal
/// is different, so the database cannot match two of them.
pub fn plain(ctx: &Ctx<'_>, field: &Field, what: &str) -> Res<()> {
    if field.encrypted {
        Err(ctx.fail(format!(
            "field \"{}\" is encrypted, so it cannot be {what}; filter on a plain field instead",
            field.name
        )))
    } else {
        Ok(())
    }
}
