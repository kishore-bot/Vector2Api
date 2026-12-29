//! The tables and functions of a module, checked and turned into the catalog and
//! the plans of `db.load/1`. It needs no engine, so a test can call it.

use std::sync::Arc;

use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId, Reference, Unique};
use v2_db::plan::Plan;
use v2_sdk::Error;

use crate::expr::Arg;
use crate::function::{Fun, Function};
use crate::resolve;
use crate::row::Shape;
use crate::table::{Col, Table};

/// What a call needs to know about one function.
#[derive(Debug)]
pub(crate) struct Built {
    pub fun: Fun,
    pub args: Vec<Arg>,
    pub shape: Shape,
    pub columns: Arc<[&'static str]>,
}

/// The checked tables and functions of one owner.
#[derive(Debug)]
pub struct Schema {
    pub catalog: Catalog,
    pub plans: Vec<Plan>,
    pub(crate) functions: Vec<Built>,
}

pub(crate) fn refused(at: &str, message: impl std::fmt::Display) -> Error {
    Error::failed("bad_tables", format!("{at}: {message}"))
}

impl Schema {
    /// Checks everything that needs no database, as the database module does.
    ///
    /// # Errors
    /// The text names the table or the function, and what to change.
    pub fn new(owner: &str, tables: &[Table], functions: &[Function]) -> Result<Self, Error> {
        if owner.is_empty() {
            return Err(refused("the tables", "give the name of your module as the owner; \"\" is the app"));
        }
        let catalog = catalog(tables)?;
        v2_db::check_catalog::check(&catalog).map_err(|why| refused("the tables", why))?;
        let mut plans = Vec::with_capacity(functions.len());
        let mut made: Vec<Built> = Vec::with_capacity(functions.len());
        for function in functions {
            let name = function.fun.0;
            if made.iter().any(|other| other.fun == function.fun) {
                return Err(refused(name, "two functions have this name; rename one"));
            }
            let (plan, shape, columns) = resolve::plan(owner, tables, &catalog, function)?;
            // The same checks as `db.load/1`, so most mistakes are found here.
            v2_db::check_plan::check(&catalog, &plan).map_err(|why| refused(name, why))?;
            let needed = v2_db::needed::fields(&plan);
            v2_db::compile::compile(&catalog, &plan, &needed, 0).map_err(|why| refused(name, why))?;
            plans.push(plan);
            made.push(Built { fun: function.fun, args: function.args.clone(), shape, columns });
        }
        Ok(Self { catalog, plans, functions: made })
    }
}

fn catalog(tables: &[Table]) -> Result<Catalog, Error> {
    let mut models = Vec::with_capacity(tables.len());
    for (at, table) in tables.iter().enumerate() {
        if !table.name.starts_with("v2_") {
            return Err(refused(table.name, "the name of a table of a module starts with v2_"));
        }
        if tables[..at].iter().any(|other| other.name == table.name) {
            return Err(refused(table.name, "two tables have this name"));
        }
        models.push(model(tables, table)?);
    }
    Ok(Catalog { models })
}

fn model(tables: &[Table], table: &Table) -> Result<Model, Error> {
    let at = table.name;
    let mut fields = Vec::with_capacity(table.columns.len());
    for (place, column) in table.columns.iter().enumerate() {
        let col = column.col;
        if table.columns[..place].iter().any(|other| other.col.name == col.name) {
            return Err(refused(at, format!("the column {} is there twice", col.name)));
        }
        let made = if table.key == Some(col.name) && matches!(col.kind, Kind::Int | Kind::Uuid) {
            Some(Made::Key)
        } else if table.version == Some(col.name) {
            Some(Made::Version)
        } else if column.now {
            Some(Made::Now)
        } else {
            None
        };
        let refers = match column.link {
            None => None,
            Some((other, on_delete)) => {
                let found = tables.iter().position(|one| one.name == other).ok_or_else(|| {
                    refused(at, format!("{} links to {other}, which is not a table of this module", col.name))
                })?;
                Some(Reference { model: ModelId(number(found, at)?), on_delete })
            }
        };
        fields.push(Field {
            name: col.name.into(),
            kind: col.kind,
            nullable: col.nullable,
            made,
            default: column.default.clone(),
            refers,
            encrypted: false,
            searchable: col.searchable,
            shape: None,
            max_bytes: col.max_bytes,
        });
    }
    let key = table.key.ok_or_else(|| refused(at, "say which column is the key: .key(ID)"))?;
    let place = |name: &str| field_in(table, name);
    let places = |cols: &[Col]| cols.iter().map(|col| place(col.name)).collect::<Result<Vec<_>, _>>();
    let unique = table
        .unique
        .iter()
        .map(|(cols, across)| Ok(Unique { fields: places(cols)?, across_tenants: *across }))
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(Model {
        name: at.into(),
        table: at.into(),
        fields,
        key: place(key)?,
        tenant: table.tenant.map(place).transpose()?,
        deleted: table.deleted.map(place).transpose()?,
        version: table.version.map(place).transpose()?,
        unique,
        index: table.index.iter().map(|cols| places(cols)).collect::<Result<Vec<_>, _>>()?,
    })
}

pub(crate) fn number(place: usize, at: &str) -> Result<u16, Error> {
    u16::try_from(place).map_err(|_| refused(at, "too many"))
}

/// The number of a column in its table.
pub(crate) fn field_in(table: &Table, name: &str) -> Result<FieldId, Error> {
    let found = table.columns.iter().position(|column| column.col.name == name);
    let found = found.ok_or_else(|| refused(table.name, format!("it has no column {name}; add it to the table")))?;
    Ok(FieldId(number(found, table.name)?))
}
