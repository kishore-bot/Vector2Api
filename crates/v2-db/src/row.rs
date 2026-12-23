//! One row by its key, which Rust answers alone, without Python:
//!
//! ```text
//! one = query(Order).get()                    GET    /orders/{id}
//! create = query(Order).create(Order.name)    POST   /orders
//! change = query(Order).update(Order.name)    PATCH  /orders/{id}
//! remove = query(Order).delete()              DELETE /orders/{id}
//! ```
//!
//! Python writes every statement once, at startup (`vector2/data/row.py`),
//! with the tenant of the caller and the soft delete in it, as in a page. A
//! request only binds its values. A write does what `db.add`, `db.update` and
//! `db.delete` do in a `@command`: one transaction, which runs again after a
//! deadlock or a serialization failure, the references to tenant rows checked
//! and held with FOR SHARE, the version check, and the answers of Python to a
//! broken rule. Both hosts, the Python one and `vector2-server`, run a row
//! route through [`operation`], so they answer alike.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use ring::rand::{SecureRandom, SystemRandom};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use v2_core::error::{Error as Refusal, refusal};
use v2_core::{Call, Data, Reply, Response, Type, Value, json};

use crate::{Begin, Error, Explain, Isolation, Param, Pool, Rows, answer};

/// How often a write runs again after a deadlock or a serialization
/// failure, as `RETRIES` in `vector2/data/tx.py`.
const RETRIES: u32 = 3;

/// Where the value of a `$n` comes from.
#[derive(Debug, Clone)]
pub enum Source {
    /// The key in the path.
    Key,
    /// The tenant of the caller.
    Tenant,
    /// A value of the declaration.
    Fixed(Param),
    /// A field of the body, or its default when the client left it out.
    Field(usize),
    /// Whether the client sent a field of the body.
    Sent(usize),
    /// A query parameter.
    Query(usize),
    /// A new UUID, version 7, as `uuid.uuid7()` in Python.
    Uuid,
}

/// What the route does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Get,
    Create,
    Update,
    Delete,
}

impl Kind {
    /// The name that Python writes.
    ///
    /// # Errors
    /// Another name.
    pub fn named(name: &str) -> Result<Self, String> {
        match name {
            "get" => Ok(Self::Get),
            "create" => Ok(Self::Create),
            "update" => Ok(Self::Update),
            "delete" => Ok(Self::Delete),
            other => Err(format!("unknown row route {other}")),
        }
    }

    pub fn writes(self) -> bool {
        self != Self::Get
    }
}

/// A statement and where each of its values comes from.
#[derive(Debug, Clone)]
pub struct Statement {
    pub sql: String,
    pub params: Vec<Source>,
}

/// A reference to a row of a tenant model: it must be there, in the tenant
/// of the caller. `$1` is the value, `$2` the tenant.
#[derive(Debug, Clone)]
pub struct Reference {
    /// The body field.
    pub field: usize,
    pub sql: String,
    /// The message of the 404, such as `there is no such Customer`.
    pub missing: String,
}

/// The parts of a row route, as `vector2.data.row.RowPlan` has them.
#[derive(Debug)]
pub struct Parts<'a> {
    pub kind: Kind,
    pub statement: Statement,
    /// The fields of the answer, in the order of the statement's columns.
    /// Empty for a delete, whose answer is `null`.
    pub shown: Vec<(&'a str, Type)>,
    /// The message of the 404, such as `there is no such Order`.
    pub missing: String,
    /// The caller must have a tenant.
    pub tenant: bool,
    /// For each body field, the value when the client leaves it out.
    pub defaults: Vec<Param>,
    /// The body field with the version, which is no change itself.
    pub version_at: Option<usize>,
    /// Whether the row is there, to tell a stale version from a missing row.
    pub exists: Option<Statement>,
    pub refs: Vec<Reference>,
    /// The rules of the table, as Python explains them.
    pub explain: Explain,
    pub stale: String,
    pub in_use: String,
    /// The time limit of the transaction.
    pub limit: Duration,
}

#[derive(Debug)]
pub struct Row {
    kind: Kind,
    statement: Statement,
    /// JSON keys, with the colon, and the types of the shown columns.
    keys: Vec<Box<[u8]>>,
    types: Vec<Type>,
    missing: Box<str>,
    tenant: bool,
    defaults: Vec<Param>,
    version_at: Option<usize>,
    exists: Option<Statement>,
    refs: Vec<Reference>,
    explain: Explain,
    stale: Box<str>,
    in_use: Box<str>,
    limit: Duration,
}

/// A request that has been checked, ready for the database.
#[derive(Debug, Clone)]
pub struct Prepared {
    params: Vec<Param>,
    exists: Vec<Param>,
    /// The number of the reference, and its value and tenant.
    refs: Vec<(usize, [Param; 2])>,
}

/// Python's text, from `vector2.data.tenant.scope`.
const NO_TENANT: &str = "This model requires a tenant";
/// The answer to an update that changes nothing.
const NOTHING: &str = "say what to change: send at least one field";

impl Row {
    /// # Errors
    /// Parts that do not fit together. That is a bug in the caller.
    pub fn new(parts: Parts<'_>) -> Result<Self, String> {
        if parts.shown.is_empty() != (parts.kind == Kind::Delete) {
            return Err("a row route shows fields, a delete none".into());
        }
        let statements = std::iter::once(&parts.statement).chain(&parts.exists);
        for statement in statements {
            let places = statement.sql.matches('$').count();
            if places != statement.params.len() {
                return Err(format!(
                    "{} values for a statement with {places} places",
                    statement.params.len()
                ));
            }
            for source in &statement.params {
                let field = match source {
                    Source::Field(at) | Source::Sent(at) => *at,
                    _ => continue,
                };
                if field >= parts.defaults.len() {
                    return Err(format!("there is no body field {field}"));
                }
            }
        }
        // A route of a tenant reads and writes only rows of the caller's
        // tenant, so each of its statements binds the tenant. Without it, a
        // statement would reach every tenant.
        let binds_tenant = |statement: &Statement| {
            statement
                .params
                .iter()
                .any(|source| matches!(source, Source::Tenant))
        };
        if parts.tenant
            && !std::iter::once(&parts.statement)
                .chain(&parts.exists)
                .all(binds_tenant)
        {
            return Err("a route of a tenant needs the tenant in each statement".into());
        }
        if parts.refs.iter().any(|r| r.field >= parts.defaults.len()) {
            return Err("a reference to a field that is not in the body".into());
        }
        if !parts.refs.is_empty() && !parts.tenant {
            return Err("a reference to a tenant row needs the tenant".into());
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
            statement: parts.statement,
            keys,
            types,
            missing: parts.missing.into(),
            tenant: parts.tenant,
            defaults: parts.defaults,
            version_at: parts.version_at,
            exists: parts.exists,
            refs: parts.refs,
            explain: parts.explain,
            stale: parts.stale.into(),
            in_use: parts.in_use.into(),
            limit: parts.limit,
        })
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// Binds the values of a request: `path` holds the key, `args` the query
    /// parameters, `data` the checked body.
    ///
    /// # Errors
    /// The answer to a request that cannot run, such as a caller without a
    /// tenant, for a route that needs one.
    pub fn prepare(
        &self,
        tenant: Option<&str>,
        path: &[Value],
        args: &[Value],
        data: Option<&Data>,
    ) -> Result<Prepared, Response> {
        let tenant = match tenant {
            Some(tenant) if !tenant.is_empty() => Some(tenant),
            _ if self.tenant => return Err(refusal(Refusal::Forbidden, NO_TENANT)),
            _ => None,
        };
        let sent = self.body(data)?;
        if self.kind == Kind::Update {
            let changes = (0..sent.len()).filter(|at| Some(*at) != self.version_at);
            if !changes.into_iter().any(|at| sent[at].is_some()) {
                return Err(refusal(Refusal::BadRequest, NOTHING));
            }
        }
        let bind = |statement: &Statement| {
            statement
                .params
                .iter()
                .map(|source| match source {
                    Source::Key => Param::One(path.first().cloned().unwrap_or(Value::Null)),
                    Source::Tenant => {
                        Param::One(tenant.map_or(Value::Null, |t| Value::Text(t.into())))
                    }
                    Source::Fixed(param) => param.clone(),
                    Source::Field(at) => match sent[*at] {
                        Some(value) => Param::One(value.clone()),
                        None if self.kind == Kind::Create => self.defaults[*at].clone(),
                        None => Param::One(Value::Null),
                    },
                    Source::Sent(at) => Param::One(Value::Bool(sent[*at].is_some())),
                    Source::Query(at) => Param::One(args.get(*at).cloned().unwrap_or(Value::Null)),
                    Source::Uuid => Param::One(Value::Text(uuid7().into())),
                })
                .collect::<Vec<_>>()
        };
        let refs = self
            .refs
            .iter()
            .enumerate()
            .filter_map(|(at, reference)| match sent[reference.field] {
                Some(Value::Null) | None => None,
                Some(value) => Some((
                    at,
                    [
                        Param::One(value.clone()),
                        Param::One(Value::Text(tenant.unwrap_or_default().into())),
                    ],
                )),
            })
            .collect();
        Ok(Prepared {
            params: bind(&self.statement),
            exists: self.exists.as_ref().map(bind).unwrap_or_default(),
            refs,
        })
    }

    /// The values of the body fields that the client sent, in their order.
    fn body<'a>(&self, data: Option<&'a Data>) -> Result<Vec<Option<&'a Value>>, Response> {
        let fields = match data {
            None => return Ok(vec![None; self.defaults.len()]),
            Some(Data::Object(fields)) if fields.len() == self.defaults.len() => fields,
            Some(_) => return Err(Refusal::Internal.into()),
        };
        fields
            .iter()
            .map(|field| match field {
                None => Ok(None),
                Some(Data::Value(value)) => Ok(Some(value)),
                // JSON fields are refused at startup.
                Some(_) => Err(Refusal::Internal.into()),
            })
            .collect()
    }

    /// The answer: the row as JSON, `null` after a delete, or a refusal that
    /// Python would send too. An error is for the log, and its answer comes
    /// from [`answer`].
    ///
    /// # Errors
    /// From the database.
    pub async fn run(&self, pool: &Pool, prepared: &Prepared) -> Result<Response, Error> {
        if self.kind == Kind::Get {
            let rows = pool.query(&self.statement.sql, &prepared.params).await?;
            if rows.is_empty() {
                return Ok(refusal(Refusal::NotFound, &self.missing));
            }
            return Ok(Response::json(self.object(&rows)?));
        }
        let mut tries = 0;
        loop {
            let error = match self.write(pool, prepared).await {
                Ok(response) => return Ok(response),
                Err(error) => error,
            };
            if error.is_contended() && tries < RETRIES {
                tries += 1;
                tokio::time::sleep(pause(tries)).await;
                continue;
            }
            return match self.explained(&error) {
                Some(response) => Ok(response),
                None => Err(error),
            };
        }
    }

    /// One try in one transaction. Leaving early drops the lease, which rolls
    /// the transaction back.
    async fn write(&self, pool: &Pool, prepared: &Prepared) -> Result<Response, Error> {
        let mut lease = pool.lease().await?;
        lease
            .begin(Begin {
                isolation: Isolation::ReadCommitted,
                read_only: false,
                limit: self.limit,
            })
            .await?;
        for (at, params) in &prepared.refs {
            let reference = &self.refs[*at];
            if lease.query(&reference.sql, params).await?.is_empty() {
                lease.rollback().await?;
                return Ok(refusal(Refusal::NotFound, &reference.missing));
            }
        }
        let rows = lease.query(&self.statement.sql, &prepared.params).await?;
        let done = if self.kind == Kind::Delete {
            rows.changed() > 0
        } else {
            !rows.is_empty()
        };
        if !done {
            // Why nothing was written, as `db._missing` says it.
            let stale = match &self.exists {
                Some(exists) => !lease.query(&exists.sql, &prepared.exists).await?.is_empty(),
                None => false,
            };
            lease.rollback().await?;
            return Ok(if stale {
                refusal(Refusal::Conflict, &self.stale)
            } else {
                refusal(Refusal::NotFound, &self.missing)
            });
        }
        let body = if self.keys.is_empty() {
            b"null".to_vec()
        } else {
            self.object(&rows)?
        };
        lease.commit().await?;
        Ok(Response::json(body))
    }

    /// A broken rule of the table, as Python explains it.
    fn explained(&self, error: &Error) -> Option<Response> {
        if self.kind == Kind::Delete {
            // Another row still needs this one.
            return match error {
                Error::Refused { code, .. } if code == "23503" || code == "23001" => {
                    Some(refusal(Refusal::Conflict, &self.in_use))
                }
                _ => None,
            };
        }
        self.explain.explain(error)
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

/// The wait before try `tries + 1`: 10 ms, doubled each time, from half to
/// one and a half of it, as `transactional` in `vector2/data/tx.py`.
fn pause(tries: u32) -> Duration {
    let mut byte = [0u8; 1];
    let _ = SystemRandom::new().fill(&mut byte);
    let base = 10_000u64 << tries; // microseconds
    Duration::from_micros(base / 2 + base * u64::from(byte[0]) / 255)
}

/// The milliseconds and the counter of the last UUID, so that keys made in the
/// same millisecond still sort in the order they were made.
static LAST: Mutex<(u64, u16)> = Mutex::new((0, 0));

/// A UUID of version 7 (RFC 9562): 48 bits of milliseconds, a 12-bit counter
/// that starts at a random point in each millisecond, and 62 random bits.
pub fn uuid7() -> String {
    let mut random = [0u8; 10];
    SystemRandom::new()
        .fill(&mut random)
        .expect("the system has randomness");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64);
    let (ms, counter) = {
        let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
        let next = if now > last.0 {
            // Room above the start, for more in the same millisecond.
            (now, u16::from_be_bytes([random[0], random[1]]) & 0x7ff)
        } else if last.1 < 0xfff {
            (last.0, last.1 + 1)
        } else {
            (last.0 + 1, 0)
        };
        *last = next;
        next
    };
    let mut bytes = [0u8; 16];
    bytes[..6].copy_from_slice(&ms.to_be_bytes()[2..]);
    bytes[6] = 0x70 | (counter >> 8) as u8;
    bytes[7] = counter as u8;
    bytes[8] = 0x80 | (random[2] & 0x3f);
    bytes[9..].copy_from_slice(&random[3..]);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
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
/// Called after a write was committed, before the answer goes out. The Python
/// host clears its cache of the table there.
pub type Changed = Arc<dyn Fn() + Send + Sync>;

/// Stops the query when the request is dropped, for example because the
/// client has left. The server then gets a cancel request.
struct Aborting<T>(JoinHandle<T>);

impl<T> Drop for Aborting<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The operation behind a row route, for both hosts. The request is checked
/// on the network thread, the statements run on `runtime`, the thread of the
/// pool. `tenants` are the names of the tenant numbers of fixed tokens.
///
/// A read stops when the client leaves. A write goes on to its end, so that a
/// commit is never cut off halfway and `changed` always hears of it.
pub fn operation(
    row: Row,
    pool: Pool,
    runtime: Handle,
    tenants: Arc<[Box<str>]>,
    failed: Failed,
    changed: Option<Changed>,
) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    let row = Arc::new(row);
    move |call: Call, _body: Bytes| {
        let tenant = tenant_of(&call, &tenants);
        let prepared = match row.prepare(tenant, &call.path, &call.args, call.data.as_ref()) {
            Ok(prepared) => prepared,
            Err(response) => return Reply::Now(response),
        };
        let (row, pool, failed, changed) =
            (row.clone(), pool.clone(), failed.clone(), changed.clone());
        let writes = row.kind.writes();
        let task = runtime.spawn(async move {
            match row.run(&pool, &prepared).await {
                Ok(response) => {
                    if let (true, Some(changed)) = (response.status.is_success(), &changed) {
                        changed();
                    }
                    response
                }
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
        if writes {
            return Reply::Later(Box::pin(async move {
                task.await.unwrap_or_else(|_| Refusal::Internal.into())
            }));
        }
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

    fn statement(sql: &str, params: Vec<Source>) -> Statement {
        Statement {
            sql: sql.into(),
            params,
        }
    }

    fn parts(kind: Kind, main: Statement, fields: usize) -> Parts<'static> {
        Parts {
            kind,
            statement: main,
            shown: if kind == Kind::Delete {
                vec![]
            } else {
                vec![("id", Type::INT)]
            },
            missing: "there is no such T".into(),
            tenant: true,
            defaults: vec![Param::One(Value::Text("open".into())); fields],
            version_at: None,
            exists: None,
            refs: vec![],
            explain: Explain::default(),
            stale: String::new(),
            in_use: String::new(),
            limit: Duration::from_secs(10),
        }
    }

    fn get() -> Row {
        let main = statement(
            "SELECT \"id\" FROM \"t\" WHERE \"id\" = $1 AND \"tenant\" = $2 AND \"state\" = $3",
            vec![
                Source::Key,
                Source::Tenant,
                Source::Fixed(Param::One(Value::Text("open".into()))),
            ],
        );
        Row::new(parts(Kind::Get, main, 0)).unwrap()
    }

    fn body(values: Vec<Option<Value>>) -> Data {
        Data::Object(values.into_iter().map(|v| v.map(Data::Value)).collect())
    }

    #[test]
    fn binds_the_key_the_tenant_and_the_declaration() {
        let prepared = get()
            .prepare(Some("blue"), &[Value::Int(7)], &[], None)
            .unwrap();
        assert_eq!(
            prepared.params,
            vec![
                Param::One(Value::Int(7)),
                Param::One(Value::Text("blue".into())),
                Param::One(Value::Text("open".into())),
            ]
        );
    }

    #[test]
    fn a_tenant_route_needs_a_tenant() {
        for tenant in [None, Some("")] {
            let refused = get()
                .prepare(tenant, &[Value::Int(7)], &[], None)
                .unwrap_err();
            assert_eq!(refused.status.as_u16(), 403);
            assert_eq!(
                &refused.body[..],
                br#"{"error":{"code":"E_FORBIDDEN","message":"This model requires a tenant"}}"#
            );
        }
    }

    #[test]
    fn a_new_row_takes_the_body_its_defaults_and_a_uuid() {
        let main = statement(
            "INSERT INTO \"t\" (\"id\", \"tenant\", \"name\", \"state\") VALUES ($1, $2, $3, $4)",
            vec![
                Source::Uuid,
                Source::Tenant,
                Source::Field(0),
                Source::Field(1),
            ],
        );
        let mut parts = parts(Kind::Create, main, 2);
        parts.refs = vec![Reference {
            field: 0,
            sql: "SELECT 1 WHERE $1 AND $2".into(),
            missing: "there is no such C".into(),
        }];
        let row = Row::new(parts).unwrap();
        let data = body(vec![Some(Value::Text("a".into())), None]);
        let prepared = row.prepare(Some("blue"), &[], &[], Some(&data)).unwrap();
        let Param::One(Value::Text(uuid)) = &prepared.params[0] else {
            panic!("a uuid")
        };
        assert_eq!((uuid.len(), &uuid[14..15], &uuid[8..9]), (36, "7", "-"));
        assert_eq!(
            prepared.params[1..],
            [
                Param::One(Value::Text("blue".into())),
                Param::One(Value::Text("a".into())),
                Param::One(Value::Text("open".into())),
            ]
        );
        assert_eq!(prepared.refs.len(), 1);
        // A null reference is not looked for, as in Python.
        let data = body(vec![Some(Value::Null), None]);
        assert!(
            row.prepare(Some("blue"), &[], &[], Some(&data))
                .unwrap()
                .refs
                .is_empty()
        );
    }

    #[test]
    fn an_update_changes_what_was_sent() {
        let main = statement(
            "UPDATE \"t\" SET \"a\" = CASE WHEN $1 THEN $2 ELSE \"a\" END, \"v\" = \"v\" + 1 \
             WHERE \"id\" = $3 AND \"tenant\" = $4 AND \"v\" = $5",
            vec![
                Source::Sent(0),
                Source::Field(0),
                Source::Key,
                Source::Tenant,
                Source::Field(1),
            ],
        );
        let mut parts = parts(Kind::Update, main, 2);
        parts.version_at = Some(1);
        parts.exists = Some(statement(
            "SELECT 1 WHERE $1 AND $2",
            vec![Source::Key, Source::Tenant],
        ));
        let row = Row::new(parts).unwrap();
        let path = [Value::Int(3)];
        let only_version = body(vec![None, Some(Value::Int(2))]);
        let nothing = row
            .prepare(Some("blue"), &path, &[], Some(&only_version))
            .unwrap_err();
        assert_eq!(
            (nothing.status.as_u16(), &nothing.body[..]),
            (
                400,
                &br#"{"error":{"code":"E_VALIDATION","message":"say what to change: send at least one field"}}"#[..]
            )
        );
        let null = body(vec![Some(Value::Null), Some(Value::Int(2))]);
        let prepared = row.prepare(Some("blue"), &path, &[], Some(&null)).unwrap();
        assert_eq!(prepared.params[0], Param::One(Value::Bool(true)));
        assert_eq!(prepared.params[1], Param::One(Value::Null));
        assert_eq!(prepared.params[4], Param::One(Value::Int(2)));
        assert_eq!(prepared.exists.len(), 2);
    }

    #[test]
    fn a_delete_takes_the_version_from_the_query() {
        let main = statement(
            "DELETE FROM \"t\" WHERE \"id\" = $1 AND \"v\" = $2",
            vec![Source::Key, Source::Query(0)],
        );
        let mut parts = parts(Kind::Delete, main, 0);
        parts.tenant = false;
        let row = Row::new(parts).unwrap();
        let prepared = row
            .prepare(None, &[Value::Int(3)], &[Value::Int(4)], None)
            .unwrap();
        assert_eq!(prepared.params[1], Param::One(Value::Int(4)));
        let still = Error::Refused {
            code: "23503".into(),
            message: String::new(),
            constraint: None,
        };
        assert_eq!(row.explained(&still).unwrap().status.as_u16(), 409);
    }

    #[test]
    fn uuids_grow() {
        let made: Vec<String> = (0..5000).map(|_| uuid7()).collect();
        assert!(made.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(
            made.iter()
                .all(|u| u.as_bytes()[19] >= b'8' && u.as_bytes()[19] <= b'b')
        );
    }

    #[test]
    fn the_pause_doubles() {
        for tries in 1..=3 {
            let base = Duration::from_millis(10 << tries);
            let pause = pause(tries);
            assert!(pause >= base / 2 && pause <= base * 3 / 2, "{pause:?}");
        }
    }

    #[test]
    fn wrong_parts_are_refused() {
        let get = |params| {
            let main = statement("SELECT \"id\" FROM \"t\" WHERE \"id\" = $1", params);
            let mut parts = parts(Kind::Get, main, 0);
            parts.tenant = false;
            Row::new(parts)
        };
        assert!(get(vec![Source::Key]).is_ok());
        assert!(get(vec![]).is_err());
        assert!(get(vec![Source::Field(0)]).is_err());
        let main = statement("DELETE FROM \"t\" WHERE \"id\" = $1", vec![Source::Key]);
        let mut shows = parts(Kind::Delete, main, 0);
        shows.shown = vec![("id", Type::INT)];
        assert!(Row::new(shows).is_err());
        assert_eq!(Kind::named("update"), Ok(Kind::Update));
        // A route of a tenant without the tenant in a statement would reach every tenant.
        let main = statement(
            "SELECT \"id\" FROM \"t\" WHERE \"id\" = $1",
            vec![Source::Key],
        );
        let error = Row::new(parts(Kind::Get, main, 0)).unwrap_err();
        assert!(error.contains("needs the tenant"), "{error}");
        let main = statement(
            "UPDATE \"t\" SET \"a\" = $1 WHERE \"id\" = $2 AND \"tenant\" = $3 AND \"v\" = $4",
            vec![
                Source::Field(0),
                Source::Key,
                Source::Tenant,
                Source::Field(1),
            ],
        );
        let mut unbound = parts(Kind::Update, main, 2);
        unbound.exists = Some(statement("SELECT 1 WHERE $1", vec![Source::Key]));
        assert!(Row::new(unbound).unwrap_err().contains("needs the tenant"));
        assert!(Kind::named("drop").is_err());
    }
}
