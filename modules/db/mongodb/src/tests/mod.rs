//! Tests of the module. `filters` is pure; `server` needs `VECTOR_TEST_MONGO`.

mod filters;
mod referring;
mod rules;
mod server;

use v2_db::model::{Catalog, Field, FieldId, Kind, Made, Model};

fn field(name: &str, kind: Kind, nullable: bool, made: Option<Made>) -> Field {
    Field {
        name: name.into(),
        kind,
        nullable,
        made,
        default: None,
        refers: None,
        encrypted: false,
        searchable: false,
        max_bytes: 0,
        shape: None,
    }
}

/// `tasks(id, n int | None)`.
fn catalog() -> Catalog {
    Catalog {
        models: vec![Model {
            name: "Task".into(),
            table: "vector2_test_tasks".into(),
            fields: vec![
                field("id", Kind::Int, false, Some(Made::Key)),
                field("n", Kind::Int, true, None),
            ],
            key: FieldId(0),
            tenant: None,
            deleted: None,
            version: None,
            unique: Vec::new(),
            index: Vec::new(),
        }],
    }
}
