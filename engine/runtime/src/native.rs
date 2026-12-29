//! Native lane: a declared list query that runs without Python. Rows come
//! from memory until the database arrives in P17.

use std::sync::Arc;

use v2_core::profile::{self, Checkpoint};
use v2_core::{Error, Response};
use v2_schema::{Data, Value, json};

use crate::request::Call;

/// Read-only rows, kept apart per tenant and stored newest first.
pub struct MemoryTable {
    /// Column names already written as JSON keys, such as `"id":`.
    keys: Vec<Box<[u8]>>,
    tenants: Vec<Vec<Box<[Value]>>>,
}

impl MemoryTable {
    /// `tenants[n]` holds the rows of tenant `n`.
    ///
    /// # Panics
    /// When a row does not have one value per column.
    pub fn new(columns: &[&str], tenants: Vec<Vec<Vec<Value>>>) -> Self {
        let keys = columns
            .iter()
            .map(|name| {
                let mut key = Vec::new();
                json::write_str(&mut key, name);
                key.push(b':');
                key.into()
            })
            .collect();
        let tenants = tenants
            .into_iter()
            .map(|rows| {
                rows.into_iter()
                    .map(|row| {
                        assert_eq!(row.len(), columns.len(), "one value per column");
                        row.into()
                    })
                    .collect()
            })
            .collect();
        Self { keys, tenants }
    }
}

/// `query(Order).newest().page(n)`: the newest rows of the caller's tenant.
pub struct ListQuery {
    table: Arc<MemoryTable>,
    /// Position of the limit in the route's query schema.
    limit_arg: usize,
}

impl ListQuery {
    pub fn new(table: Arc<MemoryTable>, limit_arg: usize) -> Self {
        Self { table, limit_arg }
    }

    pub fn run(&self, call: &Call) -> Response {
        profile::checkpoint(Checkpoint::MemoryQuery);
        // A route without a caller or a limit is a wiring mistake. Fail closed.
        let (Some(caller), Some(Data::Value(Value::Int(limit)))) =
            (call.caller, call.args.get(self.limit_arg))
        else {
            return Error::Internal.into();
        };
        let rows = self
            .table
            .tenants
            .get(caller.tenant as usize)
            .map_or(&[][..], Vec::as_slice);
        let limit = usize::try_from(*limit).unwrap_or(0);
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(b"{\"rows\":[");
        for (i, row) in rows.iter().take(limit).enumerate() {
            if i > 0 {
                out.push(b',');
            }
            self.write_row(&mut out, row);
        }
        out.extend_from_slice(b"],\"next_cursor\":null}");
        Response::json(out)
    }

    fn write_row(&self, out: &mut Vec<u8>, row: &[Value]) {
        out.push(b'{');
        for (i, (key, value)) in self.table.keys.iter().zip(row).enumerate() {
            if i > 0 {
                out.push(b',');
            }
            out.extend_from_slice(key);
            json::write_value(out, value);
        }
        out.push(b'}');
    }
}
