//! One `Op` to its template, at startup. Everything that MongoDB cannot do is
//! refused here, with what to write instead.

use mongodb::bson::{Bson, doc};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::{Catalog, FieldId, ModelId};
use v2_db::op::{Filter, Op, Put, Slot};
use v2_db::plan::Order;

use crate::compile::Compiler;
use crate::cond::{Cond, Sub};
use crate::io::Link;
use crate::order::After;
use crate::read::{self, Counts, Select};
use crate::rows::{Columns, MongoRows};
use crate::spec::{Coll, columns, key};
use crate::{delete, fill, group, insert, schema, take, update, update_many, upsert};

#[derive(Debug)]
enum Kind {
    Select(Box<Select>),
    Lock { coll: Coll, filter: Cond },
    Counts(Box<Counts>),
    Group(Box<group::Group>),
    Insert(Box<insert::Insert>),
    Update(Box<update::Update>),
    UpdateMany(Box<update_many::UpdateMany>),
    Delete(Box<delete::Delete>),
    Take(Box<take::Take>),
    Upsert(Box<upsert::Upsert>),
}

/// A prepared `Op`.
#[derive(Debug)]
pub struct Statement {
    kind: Kind,
    /// Read before the statement, in the same transaction.
    subs: Vec<Sub>,
    /// The default index names of 1.0.0, with the name of the rule they are.
    renames: Vec<(String, String)>,
    pub(crate) writes: bool,
}

impl Statement {
    /// Needs several commands even for one read.
    pub(crate) fn has_subqueries(&self) -> bool {
        !self.subs.is_empty()
    }

    /// A `take` without a subquery: each row changes at once and for good, so it
    /// needs no transaction, and two workers never make each other start again.
    pub(crate) fn runs_alone(&self) -> bool {
        matches!(self.kind, Kind::Take(_)) && self.subs.is_empty()
    }

    /// A duplicate of an index that 1.0.0 made gets the name the core knows.
    pub(crate) fn named(&self, fault: Fault) -> Fault {
        match fault {
            Fault::Taken { rule } => {
                let known = self.renames.iter().find(|(old, _)| *old == rule);
                Fault::Taken { rule: known.map_or(rule, |(_, new)| new.clone()) }
            }
            other => other,
        }
    }
}

pub(crate) async fn execute(
    link: &mut Link<'_>,
    statement: &Statement,
    values: &[Datum],
) -> Result<MongoRows, Fault> {
    let subs = read::subqueries(link, &statement.subs, values).await?;
    match &statement.kind {
        Kind::Select(plan) => read::select(link, plan, values, &subs).await,
        Kind::Lock { coll, filter } => {
            let filter = fill::filter(filter, values, &subs)?;
            read::lock(link, coll, filter).await.map(MongoRows::changed)
        }
        Kind::Counts(plan) => read::counts(link, plan, values, &subs).await,
        Kind::Group(plan) => group::run(link, plan, values, &subs).await,
        Kind::Insert(plan) => insert::run(link, plan, values, &subs).await,
        Kind::Update(plan) => update::run(link, plan, values, &subs).await,
        Kind::UpdateMany(plan) => update_many::run(link, plan, values, &subs).await,
        Kind::Delete(plan) => delete::run(link, plan, values, &subs).await,
        Kind::Take(plan) => take::run(link, plan, values, &subs).await,
        Kind::Upsert(plan) => upsert::run(link, plan, values, &subs, &statement.renames).await,
    }
}

struct Read<'o> {
    model: ModelId,
    fields: &'o [FieldId],
    filter: &'o Filter,
    order: &'o [Order],
    after: &'o [Slot],
    limit: Slot,
    lock: bool,
}

fn select(compiler: &mut Compiler<'_>, read: &Read<'_>) -> Result<Kind, String> {
    let model = compiler.model(read.model)?;
    let filter = compiler.filter(model, read.filter)?;
    let found = columns(model, read.fields)?;
    let wanted = found.projection();
    let mut after = Vec::with_capacity(read.after.len());
    for (item, slot) in read.order.iter().zip(read.after) {
        after.push(After { key: key(model, item.field)?, down: item.down, slot: *slot });
    }
    let columns: Columns = found;
    Ok(Kind::Select(Box::new(Select {
        coll: Coll::new(&model.table),
        filter,
        columns,
        projection: wanted,
        sorting: read::sorting(model, read.order)?,
        after,
        limit: read.limit,
        lock: read.lock,
    })))
}

/// A `$text` can only stand in the first stage, not inside `$facet`.
fn searches(cond: &Cond) -> bool {
    match cond {
        Cond::Search { .. } => true,
        Cond::All(list) | Cond::Any(list) => list.iter().any(searches),
        _ => false,
    }
}

fn counts(compiler: &mut Compiler<'_>, id: ModelId, filter: &Filter, marks: &[Filter]) -> Result<Kind, String> {
    let model = compiler.model(id)?;
    let base = compiler.filter(model, filter)?;
    let marks = marks
        .iter()
        .map(|mark| compiler.filter(model, mark))
        .collect::<Result<Vec<_>, _>>()?;
    let searched = marks.iter().filter(|mark| searches(mark)).count();
    if searched > 0 && (marks.len() > 1 || searches(&base)) {
        return Err("MongoDB cannot count several searches in one statement. Count each search in a function of its own".into());
    }
    if marks.is_empty() {
        return Err("a count needs a condition".into());
    }
    Ok(Kind::Counts(Box::new(Counts { coll: Coll::new(&model.table), base, marks })))
}

fn kind(compiler: &mut Compiler<'_>, op: &Op) -> Result<(Kind, ModelId), String> {
    Ok(match op {
        Op::Select { model, fields, filter, order, limit, lock } => {
            let read = Read { model: *model, fields, filter, order, after: &[], limit: *limit, lock: *lock };
            (select(compiler, &read)?, *model)
        }
        Op::Page { model, fields, filter, order, after, limit } => {
            if order.is_empty() || order.len() != after.len() {
                return Err("a page needs one cursor value for each of its order fields".into());
            }
            let found = compiler.model(*model)?;
            if let Some(last) = order.last()
                && key(found, last.field)?.nullable
            {
                return Err("a page must end its order with a field that is never empty, such as the key".into());
            }
            let read = Read { model: *model, fields, filter, order, after, limit: *limit, lock: false };
            (select(compiler, &read)?, *model)
        }
        Op::Lock { model, filter } => {
            let found = compiler.model(*model)?;
            let filter = compiler.filter(found, filter)?;
            (Kind::Lock { coll: Coll::new(&found.table), filter }, *model)
        }
        Op::Counts { model, filter, marks } => (counts(compiler, *model, filter, marks)?, *model),
        Op::Group { model, filter, by, sums, order, limit } => {
            let found = compiler.model(*model)?;
            let filter = compiler.filter(found, filter)?;
            let plan = group::prepare(found, filter, by, sums, order, *limit)?;
            (Kind::Group(Box::new(plan)), *model)
        }
        Op::Insert { model, values, owned, give } => {
            let found = compiler.model(*model)?;
            let plan = insert::prepare(compiler, found, values, owned, give, false)?;
            (Kind::Insert(Box::new(plan)), *model)
        }
        Op::InsertMany { model, values, owned, give } => {
            let found = compiler.model(*model)?;
            let values: Vec<_> = values.iter().map(|(field, slot)| (*field, Put::Slot(*slot))).collect();
            let plan = insert::prepare(compiler, found, &values, owned, give, true)?;
            (Kind::Insert(Box::new(plan)), *model)
        }
        Op::Update { model, filter, set, owned, give } => {
            let found = compiler.model(*model)?;
            let plan = update::prepare(compiler, found, filter, set, owned, give)?;
            (Kind::Update(Box::new(plan)), *model)
        }
        Op::UpdateMany { model, filter, key, set, owned, bump } => {
            let found = compiler.model(*model)?;
            let plan = update_many::prepare(compiler, found, filter, *key, set, owned, *bump)?;
            (Kind::UpdateMany(Box::new(plan)), *model)
        }
        Op::Take { model, fields, filter, order, limit, set } => {
            let found = compiler.model(*model)?;
            let plan = take::prepare(compiler, found, fields, filter, order, *limit, set)?;
            (Kind::Take(Box::new(plan)), *model)
        }
        Op::Upsert { model, values, conflict, find, guard, set, owned, give } => {
            let found = compiler.model(*model)?;
            let parts = upsert::Parts { values, conflict, find, guard, set, owned, give };
            (Kind::Upsert(Box::new(upsert::prepare(compiler, found, &parts)?)), *model)
        }
        Op::Fixed { .. } => return Err("db.fixed runs on PostgreSQL only; give the module a PostgreSQL database".into()),
        Op::Delete { model, filter } => {
            (Kind::Delete(Box::new(delete::prepare(compiler, *model, filter)?)), *model)
        }
    })
}

pub(crate) fn prepare(catalog: &Catalog, op: &Op) -> Result<Statement, String> {
    let mut compiler = Compiler::new(catalog);
    let (kind, id) = kind(&mut compiler, op)?;
    let model = compiler.model(id)?;
    let writes = matches!(
        op,
        Op::Lock { .. }
            | Op::Insert { .. }
            | Op::InsertMany { .. }
            | Op::Update { .. }
            | Op::UpdateMany { .. }
            | Op::Delete { .. }
            | Op::Take { .. }
            | Op::Upsert { .. }
            | Op::Select { lock: true, .. }
    );
    Ok(Statement { kind, subs: compiler.subs, renames: schema::renames(model), writes })
}

/// What a standalone server is asked at startup of a write: see `driver`.
pub(crate) fn hello() -> mongodb::bson::Document {
    doc! { "hello": 1 }
}

/// True for a member of a replica set, and for a router of a sharded cluster.
pub(crate) fn takes_transactions(reply: &mongodb::bson::Document) -> bool {
    reply.contains_key("setName") || matches!(reply.get("msg"), Some(Bson::String(text)) if text == "isdbgrid")
}

#[cfg(test)]
mod fixed_sql {
    use v2_db::model::Catalog;
    use v2_db::op::Op;

    #[test]
    fn is_refused_and_names_postgres() {
        let op = Op::Fixed { sql: "SELECT 1".into(), params: Vec::new(), columns: 1, writes: false };
        let Err(why) = super::prepare(&Catalog::default(), &op) else { panic!("must be refused") };
        assert!(why.contains("PostgreSQL only"), "{why}");
    }
}
