//! One row by its key, which Rust answers alone, without Python:
//! `one = query(Order).get()` in a unit serves `GET /orders/{id}`.
//!
//! Python writes the statement once, at startup (`vector2/data/row.py`), with
//! the tenant of the caller and the soft delete in it, as in a page. A request
//! only binds its values. Both hosts, the Python one and `vector2-server`, run
//! a row route through [`operation`], so they answer alike.

use std::sync::Arc;

use bytes::Bytes;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use v2_core::error::{Error as Refusal, refusal};
use v2_core::{Call, Reply, Response, Type, Value, json};

use crate::{Error, Param, Pool, Rows, answer};

/// Where the value of a `$n` comes from.
#[derive(Debug, Clone)]
pub enum Source {
    /// The key in the path.
    Key,
    /// The tenant of the caller.
    Tenant,
    /// A value of the declaration.
    Fixed(Param),
}

/// What the route does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Get,
}

impl Kind {
    /// The name that Python writes.
    ///
    /// # Errors
    /// Another name.
    pub fn named(name: &str) -> Result<Self, String> {
        match name {
            "get" => Ok(Self::Get),
            other => Err(format!("unknown row route {other}")),
        }
    }
}

/// The parts of a row route, as `vector2.data.row.RowPlan` has them.
#[derive(Debug)]
pub struct Parts<'a> {
    pub kind: Kind,
    pub statement: String,
    pub params: Vec<Source>,
    /// The fields of the answer, in the order of the statement's columns.
    pub shown: Vec<(&'a str, Type)>,
    /// The message of the 404, such as `there is no such Order`.
    pub missing: String,
    /// The caller must have a tenant.
    pub tenant: bool,
}

#[derive(Debug)]
pub struct Row {
    kind: Kind,
    statement: Box<str>,
    params: Vec<Source>,
    /// JSON keys, with the colon, and the types of the shown columns.
    keys: Vec<Box<[u8]>>,
    types: Vec<Type>,
    missing: Box<str>,
    tenant: bool,
}

/// A request that has been checked, ready for the database.
#[derive(Debug, Clone)]
pub struct Prepared {
    params: Vec<Param>,
}

/// Python's text, from `vector2.data.tenant.scope`.
const NO_TENANT: &str = "This model requires a tenant";

impl Row {
    /// # Errors
    /// Parts that do not fit together. That is a bug in the caller.
    pub fn new(parts: Parts<'_>) -> Result<Self, String> {
        if parts.shown.is_empty() {
            return Err("a row route shows at least one field".into());
        }
        let places = parts.statement.matches('$').count();
        if places != parts.params.len() {
            return Err(format!(
                "{} values for a statement with {places} places",
                parts.params.len()
            ));
        }
        let (keys, types) = parts
            .shown
            .into_iter()
            .map(|(name, ty)| {
                let mut key = Vec::new();
                json::write_str(&mut key, name);
                key.push(b':');
                (key.into_boxed_slice(), ty)
            })
            .unzip();
        Ok(Self {
            kind: parts.kind,
            statement: parts.statement.into(),
            params: parts.params,
            keys,
            types,
            missing: parts.missing.into(),
            tenant: parts.tenant,
        })
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// Binds the values of a request. `path` holds the key.
    ///
    /// # Errors
    /// The answer to a caller without a tenant, for a route that needs one.
    pub fn prepare(&self, tenant: Option<&str>, path: &[Value]) -> Result<Prepared, Response> {
        let tenant = match tenant {
            Some(tenant) if !tenant.is_empty() => Some(tenant),
            _ if self.tenant => return Err(refusal(Refusal::Forbidden, NO_TENANT)),
            _ => None,
        };
        let params = self
            .params
            .iter()
            .map(|source| match source {
                Source::Key => Param::One(path.first().cloned().unwrap_or(Value::Null)),
                // A route without the tenant flag has no tenant in its statement.
                Source::Tenant => Param::One(tenant.map_or(Value::Null, |t| Value::Text(t.into()))),
                Source::Fixed(param) => param.clone(),
            })
            .collect();
        Ok(Prepared { params })
    }

    /// The answer: the row as JSON, or a refusal that Python would send too.
    /// An error is for the log, and its answer comes from [`answer`].
    ///
    /// # Errors
    /// From the database.
    pub async fn run(&self, pool: &Pool, prepared: Prepared) -> Result<Response, Error> {
        let rows = pool.query(&self.statement, &prepared.params).await?;
        if rows.is_empty() {
            return Ok(refusal(Refusal::NotFound, &self.missing));
        }
        Ok(Response::json(self.object(&rows)?))
    }

    /// The first row as a JSON object, as Python writes a model.
    fn object(&self, rows: &Rows) -> Result<Vec<u8>, Error> {
        let mut out = Vec::with_capacity(64 * self.keys.len());
        out.push(b'{');
        for (column, (key, ty)) in self.keys.iter().zip(&self.types).enumerate() {
            if column > 0 {
                out.push(b',');
            }
            out.extend_from_slice(key);
            rows.write_json(0, column, ty, &mut out)?;
        }
        out.push(b'}');
        Ok(out)
    }
}

/// The tenant of the caller: from a live identity, or the name of the tenant
/// number of a fixed token.
pub fn tenant_of<'a>(call: &'a Call, tenants: &'a [Box<str>]) -> Option<&'a str> {
    match &call.identity {
        Some(identity) => Some(identity.tenant.as_str()),
        None => call
            .caller
            .and_then(|caller| tenants.get(caller.tenant as usize))
            .map(|name| &**name),
    }
}

/// Called with an error that the client sees as a 5xx, for the log.
pub type Failed = Arc<dyn Fn(&Error) + Send + Sync>;

/// Stops the query when the request is dropped, for example because the
/// client has left. The server then gets a cancel request.
struct Aborting<T>(JoinHandle<T>);

impl<T> Drop for Aborting<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The operation behind a row route, for both hosts. The request is checked
/// on the network thread, the statement runs on `runtime`, the thread of the
/// pool. `tenants` are the names of the tenant numbers of fixed tokens.
pub fn operation(
    row: Row,
    pool: Pool,
    runtime: Handle,
    tenants: Arc<[Box<str>]>,
    failed: Failed,
) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    let row = Arc::new(row);
    move |call: Call, _body: Bytes| {
        let prepared = match row.prepare(tenant_of(&call, &tenants), &call.path) {
            Ok(prepared) => prepared,
            Err(response) => return Reply::Now(response),
        };
        let (row, pool, failed) = (row.clone(), pool.clone(), failed.clone());
        let task = runtime.spawn(async move {
            match row.run(&pool, prepared).await {
                Ok(response) => response,
                Err(error) => {
                    let response = answer(&error);
                    if response.status.is_server_error()
                        && !matches!(error, Error::PoolTimeout | Error::Timeout)
                    {
                        failed(&error);
                    }
                    response
                }
            }
        });
        let task = Aborting(task);
        Reply::Later(Box::pin(async move {
            let mut task = task;
            (&mut task.0)
                .await
                .unwrap_or_else(|_| Refusal::Internal.into())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(tenant: bool) -> Row {
        Row::new(Parts {
            kind: Kind::Get,
            statement:
                "SELECT \"id\" FROM \"t\" WHERE \"id\" = $1 AND \"tenant\" = $2 AND \"state\" = $3"
                    .into(),
            params: vec![
                Source::Key,
                Source::Tenant,
                Source::Fixed(Param::One(Value::Text("open".into()))),
            ],
            shown: vec![("id", Type::INT)],
            missing: "there is no such T".into(),
            tenant,
        })
        .unwrap()
    }

    #[test]
    fn binds_the_key_the_tenant_and_the_declaration() {
        let prepared = row(true).prepare(Some("blue"), &[Value::Int(7)]).unwrap();
        assert_eq!(
            prepared.params,
            vec![
                Param::One(Value::Int(7)),
                Param::One(Value::Text("blue".into())),
                Param::One(Value::Text("open".into())),
            ]
        );
        // Fails closed: no tenant, no row.
        let open = row(false).prepare(None, &[Value::Int(7)]).unwrap();
        assert_eq!(open.params[1], Param::One(Value::Null));
    }

    #[test]
    fn a_tenant_route_needs_a_tenant() {
        for tenant in [None, Some("")] {
            let refused = row(true).prepare(tenant, &[Value::Int(7)]).unwrap_err();
            assert_eq!(refused.status.as_u16(), 403);
            assert_eq!(
                &refused.body[..],
                br#"{"error":{"code":"E_FORBIDDEN","message":"This model requires a tenant"}}"#
            );
        }
    }

    #[test]
    fn wrong_parts_are_refused() {
        let parts = |params: Vec<Source>, shown: Vec<(&'static str, Type)>| Parts {
            kind: Kind::Get,
            statement: "SELECT \"id\" FROM \"t\" WHERE \"id\" = $1".into(),
            params,
            shown,
            missing: String::new(),
            tenant: false,
        };
        assert!(Row::new(parts(vec![Source::Key], vec![("id", Type::INT)])).is_ok());
        assert!(Row::new(parts(vec![], vec![("id", Type::INT)])).is_err());
        assert!(Row::new(parts(vec![Source::Key], vec![])).is_err());
        assert_eq!(Kind::named("get"), Ok(Kind::Get));
        assert!(Kind::named("drop").is_err());
    }
}
