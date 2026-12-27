//! Turns the names of one function into a plan.

use std::sync::Arc;

use v2_db::model::{FieldId, ModelId};
use v2_db::plan::{Answer, Cond, Order, Plan, Refusal, Step, StepId, Test, Value};
use v2_sdk::Error;

use crate::expr::{Cond as Said, Expr, Node, Rule};
use crate::fits::Use;
use crate::function::{Function, Gives};
use crate::row::Shape;
use crate::schema::{field_in, number, refused};
use crate::step::{self, Action};
use crate::table::{Col, Table};

/// Where one step of one function stands.
pub(crate) struct At<'a> {
    name: &'static str,
    tables: &'a [Table],
    pub(crate) function: &'a Function,
    /// The number of the step; all earlier ones can be asked.
    pub(crate) step: usize,
    table: Option<&'a Table>,
}

type Answered = (Plan, Shape, Arc<[&'static str]>);

pub(crate) fn plan(
    owner: &str,
    tables: &[Table],
    catalog: &v2_db::model::Catalog,
    function: &Function,
) -> Result<Answered, Error> {
    let name = function.fun.0;
    let mut steps = Vec::with_capacity(function.steps.len());
    for (index, said) in function.steps.iter().enumerate() {
        let table = match said.action {
            Action::Check { .. } => None,
            _ => Some(tables.iter().find(|table| table.name == said.table).ok_or_else(|| {
                refused(name, format!("there is no table {}; add it to the tables", said.table))
            })?),
        };
        let at = At { name, tables, function, step: index, table };
        steps.push(at.one(said, catalog)?);
    }
    let at = At { name, tables, function, step: function.steps.len(), table: None };
    let (answer, shape, columns) = at.answer()?;
    let plan = Plan { name: format!("{owner}.{name}").into(), steps, answer };
    Ok((plan, shape, columns))
}

impl<'a> At<'a> {
    pub(crate) fn fail(&self, message: impl std::fmt::Display) -> Error {
        refused(&format!("{} step {}", self.name, self.step), message)
    }

    pub(crate) fn table(&self) -> Result<&'a Table, Error> {
        self.table.ok_or_else(|| self.fail("a check has no column of its own; use row(step, column)"))
    }

    fn field(&self, col: Col) -> Result<FieldId, Error> {
        let table = self.table()?;
        let found = field_in(table, col.name)?;
        if table.columns[usize::from(found.0)].col.kind != col.kind {
            return Err(self.fail(format!("{} of {} has another kind; use the constant of that table", col.name, table.name)));
        }
        Ok(found)
    }

    /// The earlier step with this name.
    fn earlier(&self, name: &str) -> Result<(StepId, &'a step::Step), Error> {
        let found = self.function.steps[..self.step]
            .iter()
            .position(|step| step.name == name && !name.is_empty());
        let found = found.ok_or_else(|| self.fail(format!("no earlier step is named {name:?}; add .named({name:?}) to it")))?;
        Ok((StepId(number(found, self.name)?), &self.function.steps[found]))
    }

    fn value(&self, expr: &Expr) -> Result<Value, Error> {
        Ok(match &expr.0 {
            Node::Arg(arg) if !arg.row.is_empty() => {
                return Err(self.fail(format!("{} holds rows; only add(...).each(...) takes it", arg.name)));
            }
            Node::Item(place) => {
                self.item_col(*place)?;
                Value::Item { path: vec![*place] }
            }
            Node::Arg(arg) => {
                let place = self.function.args.iter().position(|one| one.name == arg.name);
                let place = place.ok_or_else(|| {
                    self.fail(format!("the argument {} is not in the list of Function::new", arg.name))
                })?;
                Value::Arg { arg: number(place, self.name)?, path: Vec::new() }
            }
            Node::Const(datum) => Value::Const(datum.clone()),
            Node::Stored(col) => Value::Column(self.field(*col)?),
            Node::Clock(plus) => Value::Clock(match plus {
                Some(plus) => Some(Box::new(self.value(plus)?)),
                None => None,
            }),
            Node::Now => Value::Now,
            Node::Row(name, col) => {
                let (step, said) = self.earlier(name)?;
                let table = self.tables.iter().find(|table| table.name == said.table);
                let table = table.ok_or_else(|| self.fail(format!("the step {name} gives no row")))?;
                Value::Row { step, field: field_in(table, col.name)? }
            }
            Node::Counted(name) => Value::Counted(self.earlier(name)?.0),
            Node::WasNew(name) => Value::Inserted(self.earlier(name)?.0),
            Node::Math(op, left, right) => Value::Math {
                op: *op,
                left: Box::new(self.value(left)?),
                right: Box::new(self.value(right)?),
            },
        })
    }

    fn conds(&self, said: &[Said]) -> Result<Vec<Cond>, Error> {
        said.iter().map(|cond| self.cond(cond)).collect()
    }

    fn cond(&self, said: &Said) -> Result<Cond, Error> {
        Ok(match &said.0 {
            Rule::Compare(col, sign, value) => {
                self.fit(*col, value, Use::Compare)?;
                Cond::Compare { field: self.field(*col)?, sign: *sign, value: self.value(value)? }
            }
            Rule::Among(col, values) => {
                self.fit(*col, values, Use::Among)?;
                Cond::In { field: self.field(*col)?, values: self.value(values)? }
            }
            Rule::Contains(col, value) => {
                self.fit(*col, value, Use::Compare)?;
                Cond::Contains { field: self.field(*col)?, value: self.value(value)?, fold: false }
            }
            Rule::StartsWith(col, value) => {
                self.fit(*col, value, Use::Compare)?;
                Cond::StartsWith { field: self.field(*col)?, value: self.value(value)?, fold: false }
            }
            Rule::All(list) => Cond::All(self.conds(list)?),
            Rule::Any(list) => Cond::Any(self.conds(list)?),
            Rule::Not(inner) => Cond::Not(Box::new(self.cond(inner)?)),
            Rule::Given(value, part) => Cond::Given { value: self.value(value)?, part: Box::new(self.cond(part)?) },
        })
    }

    fn assigns(&self, said: &[crate::expr::Assign]) -> Result<Vec<(FieldId, Value)>, Error> {
        said.iter()
            .map(|one| {
                let field = self.field(one.0)?;
                self.fit(one.0, &one.1, Use::Write)?;
                Ok((field, self.value(&one.1)?))
            })
            .collect()
    }

    /// A part that this step cannot use is a mistake, not something to leave out.
    fn unused(&self, said: &step::Step) -> Result<(), Error> {
        use Action::{Add, Change, Count, Find, Get, Page, Put, Remove, Take};
        let action = &said.action;
        let wrong = [
            ("when", !said.conds.is_empty(), matches!(action, Find | Count | Change | Remove | Page { .. } | Take(_))),
            ("set", !said.sets.is_empty(), matches!(action, Add | Change | Take(_) | Put(_))),
            ("update", !said.updates.is_empty(), matches!(action, Put(_))),
            ("by", !said.order.is_empty(), matches!(action, Find | Page { .. } | Take(_))),
            ("limit", said.limit.is_some(), matches!(action, Find)),
            ("lock", said.lock, matches!(action, Get(_) | Find)),
            ("each", said.each.is_some(), matches!(action, Add)),
        ];
        match wrong.iter().find(|(_, used, allowed)| *used && !*allowed) {
            Some((part, ..)) => Err(self.fail(format!("a {} has no .{part}(...); remove it", action.word()))),
            None => Ok(()),
        }
    }

    fn one(&self, said: &step::Step, catalog: &v2_db::model::Catalog) -> Result<Step, Error> {
        self.unused(said)?;
        if let Action::Check { left, sign, right, code, message } = &said.action {
            self.same(left, right)?;
            let test = Test::Compare { left: self.value(left)?, sign: *sign, right: self.value(right)? };
            let error = Refusal { code: (*code).into(), message: (*message).into() };
            return Ok(Step::Check { test, error });
        }
        let table = self.table()?;
        let place = catalog.models.iter().position(|model| &*model.table == table.name);
        let model = ModelId(number(place.unwrap_or_default(), self.name)?);
        let wheres = self.conds(&said.conds)?;
        let order = said
            .order
            .iter()
            .map(|one| Ok(Order { field: self.field(one.0)?, down: one.1 }))
            .collect::<Result<Vec<_>, Error>>()?;
        let set = self.assigns(&said.sets)?;
        match &said.action {
            Action::Get(key) => {
                let column = table.columns.iter().find(|column| table.key == Some(column.col.name));
                if let Some(column) = column {
                    self.fit(column.col, key, Use::Compare)?;
                }
            }
            Action::Page { size, cursor } => {
                self.number(size, "the size of a page")?;
                self.cursor(cursor)?;
            }
            Action::Take(limit) => self.number(limit, "the limit of a take")?,
            _ => {}
        }
        if let Some(limit) = &said.limit {
            self.number(limit, "the limit")?;
        }
        Ok(match &said.action {
            Action::Get(key) => Step::Get { model, key: self.value(key)?, wheres: Vec::new(), lock: said.lock },
            Action::Find => {
                let limit = said.limit.as_ref().map(|limit| self.value(limit)).transpose()?;
                Step::Find { model, wheres, order, limit, lock: said.lock }
            }
            Action::Count => Step::Count { model, wheres },
            Action::Add => Step::Add { model, values: set, each: self.each_of(said)? },
            Action::Change => Step::Change { model, wheres, set },
            Action::Remove => Step::Remove { model, wheres },
            Action::Page { size, cursor } => Step::Page {
                model,
                wheres,
                order,
                size: self.value(size)?,
                cursor: self.value(cursor)?,
            },
            Action::Take(limit) => Step::Take { model, wheres, order, limit: self.value(limit)?, set },
            Action::Put(on) => Step::Put {
                model,
                values: set,
                on: on.iter().map(|col| self.field(*col)).collect::<Result<_, _>>()?,
                set: self.assigns(&said.updates)?,
            },
            Action::Check { .. } => return Err(self.fail("internal: a check has no table")),
        })
    }

    fn answer(&self) -> Result<(Answer, Shape, Arc<[&'static str]>), Error> {
        let none: Arc<[&'static str]> = Arc::from([]);
        let last = |at: &At<'a>| {
            let found = at.function.steps.len().checked_sub(1);
            let found = found.ok_or_else(|| refused(at.name, "a function needs a step"))?;
            Ok::<_, Error>((StepId(number(found, at.name)?), &at.function.steps[found]))
        };
        Ok(match &self.function.gives {
            Gives::Nothing => (Answer::Nothing, Shape::Nothing, none),
            Gives::Count => (Answer::Value(Value::Counted(last(self)?.0)), Shape::Count, none),
            Gives::Value(expr) => (Answer::Value(self.value(expr)?), Shape::Value, none),
            Gives::Rows(cols) => {
                let (step, said) = last(self)?;
                let table = self.tables.iter().find(|table| table.name == said.table);
                let table = table.ok_or_else(|| refused(self.name, "the last step gives no rows"))?;
                let fields = cols
                    .iter()
                    .map(|col| Ok((col.name.into(), field_in(table, col.name)?)))
                    .collect::<Result<Vec<(Box<str>, FieldId)>, Error>>()?;
                let columns = cols.iter().map(|col| col.name).collect();
                let rows = Answer::Rows { step, fields: fields.clone() };
                match said.action {
                    Action::Add if said.each.is_some() => (rows, Shape::Many, columns),
                    Action::Get(_) | Action::Add => (rows, Shape::One, columns),
                    Action::Find | Action::Take(_) => (rows, Shape::Many, columns),
                    Action::Page { .. } => (Answer::Page { step, fields }, Shape::Page, columns),
                    Action::Put(_) => {
                        let new = Answer::Value(Value::Inserted(step));
                        let both = Answer::Object(vec![("row".into(), rows), ("new".into(), new)]);
                        (both, Shape::Put, columns)
                    }
                    _ => {
                        let word = said.action.word();
                        return Err(refused(self.name, format!("a {word} gives no rows; use .gives_count()")));
                    }
                }
            }
        })
    }
}
