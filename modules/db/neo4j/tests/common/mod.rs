//! Shared test parts: a catalog with a tenant, a link, a decimal, a JSON field
//! and a searchable text, and a driver that has not opened a connection.

#![allow(dead_code)]

use std::path::Path;

use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model, ModelId, OnDelete, Reference, Unique};
use v2_db::op::{Filter, Op, Slot};
use v2_neo4j::NeoDriver;

pub const PROJECTS: ModelId = ModelId(0);
pub const TASKS: ModelId = ModelId(1);

/// The fields of a project.
pub const ID: FieldId = FieldId(0);
pub const TENANT: FieldId = FieldId(1);
pub const NAME: FieldId = FieldId(2);
pub const BUDGET: FieldId = FieldId(3);
pub const META: FieldId = FieldId(4);
/// The fields of a task, after its key and tenant.
pub const PROJECT: FieldId = FieldId(2);
pub const TITLE: FieldId = FieldId(3);

pub fn field(name: &str, kind: Kind) -> Field {
    Field {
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
    }
}

fn model(name: &str, table: &str, fields: Vec<Field>) -> Model {
    Model {
        name: name.into(),
        table: table.into(),
        fields,
        key: ID,
        tenant: Some(TENANT),
        deleted: None,
        version: None,
        unique: Vec::new(),
        index: Vec::new(),
    }
}

/// Projects and their tasks. The tables start with `vt2_`, so server tests leave
/// other data alone.
pub fn catalog() -> Catalog {
    let id = || Field { made: Some(Made::Key), ..field("id", Kind::Int) };
    let mut projects = model(
        "Project",
        "vt2_projects",
        vec![
            id(),
            field("tenant_id", Kind::Int),
            Field { searchable: true, ..field("name", Kind::Text) },
            Field { nullable: true, ..field("budget", Kind::Decimal) },
            Field { nullable: true, ..field("meta", Kind::Json) },
        ],
    );
    projects.unique.push(Unique { fields: vec![NAME], across_tenants: false });
    let link = Reference { model: PROJECTS, on_delete: OnDelete::Cascade };
    let tasks = model(
        "Task",
        "vt2_tasks",
        vec![
            id(),
            field("tenant_id", Kind::Int),
            Field { refers: Some(link), ..field("project_id", Kind::Int) },
            field("title", Kind::Text),
        ],
    );
    Catalog { models: vec![projects, tasks] }
}

/// A driver for a server on this computer. Nothing is opened until a run.
pub fn driver() -> NeoDriver {
    let pairs = [("name", "neo4j"), ("user", "neo4j"), ("password", "secret"), ("tls", "off")]
        .map(|(key, value)| (key.to_owned(), value.to_owned()));
    NeoDriver::open("", &pairs, Path::new(".")).expect("the settings are right")
}

/// Every project of the tenant in slot 0.
pub fn of_tenant() -> Filter {
    Filter::Compare { field: TENANT, sign: v2_db::plan::Sign::Equal, slot: Slot(0) }
}

/// A read of the names of the projects of a tenant, ordered by key.
pub fn names(filter: Filter) -> Op {
    Op::Select {
        model: PROJECTS,
        fields: vec![ID, NAME],
        filter,
        order: vec![v2_db::plan::Order { field: ID, down: false }],
        limit: Slot(1),
        lock: false,
    }
}
