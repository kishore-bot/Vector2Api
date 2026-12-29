//! A small catalog for the SQL tests: a tenant model with a deleted mark, and
//! the model that owns its rows.

#![allow(dead_code)]

use v2_db::model::{Catalog, Field, FieldId, Kind, Model, ModelId};
use v2_db::op::{Filter, Op, Slot};
use v2_sql::{Compiled, Postgres, compile};

pub fn field(name: &str, kind: Kind, nullable: bool) -> Field {
    Field {
        name: name.into(),
        kind,
        nullable,
        made: None,
        default: None,
        refers: None,
        encrypted: false,
        searchable: false,
        max_bytes: 0,
        shape: None,
    }
}

/// `tasks`: id (key), tenant, k, val (nullable), deleted_at (nullable), owner.
/// `owners`: id (key), tenant, name.
pub fn catalog() -> Catalog {
    let tasks = Model {
        name: "Task".into(),
        table: "tasks".into(),
        fields: vec![
            field("id", Kind::Int, false),
            field("tenant", Kind::Uuid, false),
            field("k", Kind::Text, false),
            field("val", Kind::Int, true),
            field("deleted_at", Kind::Time, true),
            field("owner", Kind::Uuid, false),
        ],
        key: FieldId(0),
        tenant: Some(FieldId(1)),
        deleted: Some(FieldId(4)),
        version: None,
        unique: Vec::new(),
        index: Vec::new(),
    };
    let owners = Model {
        name: "Owner".into(),
        table: "owners".into(),
        fields: vec![
            field("id", Kind::Uuid, false),
            field("tenant", Kind::Uuid, false),
            field("name", Kind::Text, false),
        ],
        key: FieldId(0),
        tenant: Some(FieldId(1)),
        deleted: None,
        version: None,
        unique: Vec::new(),
        index: Vec::new(),
    };
    Catalog {
        models: vec![tasks, owners],
    }
}

pub fn task() -> ModelId {
    ModelId(0)
}

pub fn owner() -> ModelId {
    ModelId(1)
}

pub fn eq(field: u16, slot: u16) -> Filter {
    Filter::Compare {
        field: FieldId(field),
        sign: v2_db::plan::Sign::Equal,
        slot: Slot(slot),
    }
}

/// Compiles for PostgreSQL. A failure is a test failure.
pub fn pg(op: &Op) -> Compiled {
    match compile(&catalog(), op, &Postgres) {
        Ok(compiled) => compiled,
        Err(message) => panic!("compile failed: {message}"),
    }
}

pub fn pg_err(op: &Op) -> String {
    match compile(&catalog(), op, &Postgres) {
        Ok(compiled) => panic!("expected an error, got {}", compiled.sql),
        Err(message) => message,
    }
}

/// Scripts for SQLite. A failure is a test failure.
pub fn lite(op: &Op) -> v2_sql::Script {
    match v2_sql::script(&catalog(), op, &v2_sql::Sqlite) {
        Ok(script) => script,
        Err(message) => panic!("script failed: {message}"),
    }
}

/// Scripts for MySQL. A failure is a test failure.
pub fn my(op: &Op) -> v2_sql::Script {
    match v2_sql::script(&catalog(), op, &v2_sql::MySql) {
        Ok(script) => script,
        Err(message) => panic!("script failed: {message}"),
    }
}

/// The refusal of a script for MySQL.
pub fn my_err(op: &Op) -> String {
    match v2_sql::script(&catalog(), op, &v2_sql::MySql) {
        Ok(script) => panic!("expected a refusal, got {:?}", script.steps),
        Err(message) => message,
    }
}

/// A model with a decimal, for the decimal tests: `prices(id, amount)`.
pub fn prices() -> v2_db::model::Model {
    use v2_db::model::{Field, Made, Model};
    let field = |name: &str, kind: Kind| Field {
        name: name.into(),
        kind,
        nullable: false,
        made: None,
        default: None,
        refers: None,
        encrypted: false,
        searchable: false,
        max_bytes: 0,
        shape: None,
    };
    let mut id = field("id", Kind::Int);
    id.made = Some(Made::Key);
    Model {
        name: "Price".into(),
        table: "prices".into(),
        fields: vec![id, field("amount", Kind::Decimal)],
        key: FieldId(0),
        tenant: None,
        deleted: None,
        version: None,
        unique: Vec::new(),
        index: Vec::new(),
    }
}

