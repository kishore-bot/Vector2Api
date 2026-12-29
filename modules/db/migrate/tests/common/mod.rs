//! Helpers for the migration tests: a small catalog, a fake driver and a block_on
//! that runs ready futures, so the tests need no async runtime.

#![allow(dead_code)]

pub mod db;

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use v2_db::model::{Field, FieldId, Kind, Made, Model, Unique};
use v2_migrate::Sql;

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

/// `orders`: id (key), tenant (uuid), code (text), status (text). Tenant model,
/// a unique `code` inside each tenant and an index on `status`.
pub fn orders() -> Model {
    let mut id = field("id", Kind::Int, false);
    id.made = Some(Made::Key);
    Model {
        name: "Order".into(),
        table: "orders".into(),
        fields: vec![
            id,
            field("tenant", Kind::Uuid, false),
            field("code", Kind::Text, false),
            field("status", Kind::Text, false),
        ],
        key: FieldId(0),
        tenant: Some(FieldId(1)),
        deleted: None,
        version: None,
        unique: vec![Unique { fields: vec![FieldId(2)], across_tenants: false }],
        index: vec![vec![FieldId(3)]],
    }
}

/// Runs a future that is ready at once, such as the fake driver's.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
}

/// Records every statement and answers with the same rows.
pub struct Fake {
    pub seen: Vec<(String, Vec<String>)>,
    pub reply: Vec<Vec<String>>,
}

impl Sql for Fake {
    fn rows(
        &mut self,
        sql: &str,
        args: &[String],
    ) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send {
        self.seen.push((sql.to_owned(), args.to_vec()));
        let reply = self.reply.clone();
        async move { Ok(reply) }
    }
}
