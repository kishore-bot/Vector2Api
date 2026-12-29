//! SQL of PostgreSQL that is a constant of the module (`db.fixed/1`), for what no
//! step can say: vectors (pgvector), geometry (PostGIS). Everything else is a
//! [`crate::Function`].
//!
//! Every text is `&'static str` and a run names a statement by its constant, so a
//! text made at run time does not compile here:
//!
//! ```compile_fail
//! use v2_db_use::{Fixed, Fun};
//!
//! let table = String::from("v2_chunks");
//! let sql = format!("SELECT 1 FROM {table} WHERE tenant = :tenant");
//! Fixed::new(Fun("near"), &sql, &[]);
//! ```
//!
//! The parameters are `$1`, `$2` and so on; `:tenant` is bound by the database
//! module from the call.
//!
//! The schema steps run with `vector2 migrate`, which sees only what is loaded.
//! So give your module a service that calls [`FixedStore::load`] (and
//! `Store::load`) and name it in module.toml as `prepare = "your.load/1"`: the
//! engine calls it before every database command and before the server starts.
//!
//! ```no_run
//! use v2_db_use::sdk::{Error, Uses};
//! use v2_db_use::{Ddl, Fixed, FixedStore, Fun, Kind};
//!
//! const NEAR: Fun = Fun("near");
//! const SEARCH: Fixed = Fixed::new(
//!     NEAR,
//!     "SELECT id, body FROM v2_chunks WHERE tenant = :tenant ORDER BY at <-> $1::vector LIMIT $2",
//!     &[Kind::Uuid, Kind::Text],
//! );
//! const PLACE: Ddl = Ddl::new("vector", "CREATE EXTENSION IF NOT EXISTS vector");
//!
//! // In `open` of the module; `uses` of module.toml is shown at `FixedStore`.
//! fn open(uses: Uses) -> Result<FixedStore, Error> {
//!     FixedStore::open(uses, 0, "", "rag", &[SEARCH], &[PLACE])
//! }
//!
//! async fn work(store: &FixedStore, vector: &str) -> Result<(), Error> {
//!     let found = store.run(NEAR, None, Some("acme"), &[vector.into(), 5.into()]).await?;
//!     for row in found.rows() {
//!         let id: String = row.get(0)?;
//!     }
//!     Ok(())
//! }
//! ```

use tokio::sync::OnceCell;
use v2_db::fixed_text;
pub use v2_db::model::Kind;
use v2_sdk::{Ask, Error, Reply, Uses, Val};

use crate::encode;
use crate::function::Fun;
use crate::param::{FromCell, Param, Time};
use crate::schema::refused;

/// One statement. Make it a constant.
#[derive(Clone, Copy, Debug)]
pub struct Fixed {
    fun: Fun,
    sql: &'static str,
    kinds: &'static [Kind],
    tenant: bool,
}

impl Fixed {
    /// `kinds` are those of the columns of the answer; with none, the answer is
    /// the number of rows written. The text must hold `:tenant`.
    #[must_use]
    pub const fn new(name: Fun, sql: &'static str, kinds: &'static [Kind]) -> Self {
        Self { fun: name, sql, kinds, tenant: true }
    }

    /// The rows belong to no tenant, said on purpose.
    #[must_use]
    pub const fn no_tenant(mut self) -> Self {
        self.tenant = false;
        self
    }
}

/// A named change of the schema. `vector2 db` applies it once and records it with
/// a digest of the text; a changed text needs a new name.
#[derive(Clone, Copy, Debug)]
pub struct Ddl {
    name: &'static str,
    sql: &'static str,
}

impl Ddl {
    #[must_use]
    pub const fn new(name: &'static str, sql: &'static str) -> Self {
        Self { name, sql }
    }
}

/// One row of an answer; a column is named by its place.
#[derive(Debug)]
pub struct FixedRow(Vec<Val>);

impl FixedRow {
    /// # Errors
    /// There is no such column, or it holds another type. An empty value needs
    /// `Option<T>`.
    pub fn get<T: FromCell>(&self, place: usize) -> Result<T, Error> {
        let cell = self.0.get(place).ok_or_else(|| broken(format!("the statement gives no column {place}")))?;
        T::from_cell(cell).ok_or_else(|| broken(format!("column {place} holds another type")))
    }
}

/// The answer of a statement.
#[derive(Debug)]
pub struct FixedAnswer {
    rows: Vec<FixedRow>,
    changed: i64,
}

impl FixedAnswer {
    #[must_use]
    pub fn rows(&self) -> &[FixedRow] {
        &self.rows
    }

    /// Rows written by a statement without kinds.
    #[must_use]
    pub fn changed(&self) -> i64 {
        self.changed
    }
}

/// A statement as the store keeps it.
struct Known {
    fixed: Fixed,
    params: usize,
}

/// The fixed statements of a module on one entry. It needs two places in `uses`,
/// in this order, from the place given to [`FixedStore::open`]:
///
/// ```toml
/// uses = [
///     { service = "db.fixed/1", entry = "database" },
///     { service = "db.run/1", entry = "database" },
/// ]
/// ```
///
/// A transaction is one of [`crate::Store::begin`], or of the app.
pub struct FixedStore {
    load: Ask,
    run: Ask,
    loading: Val,
    known: Vec<Known>,
    numbers: OnceCell<Vec<i64>>,
    fine: bool,
}

/// The cells of `db.fixed/1`, with the checks that need no database.
fn cells(entry: &str, owner: &str, statements: &[Fixed], ddl: &[Ddl]) -> Result<(Val, Vec<usize>), Error> {
    if owner.is_empty() {
        return Err(refused("the fixed SQL", "give the name of your module as the owner"));
    }
    let mut params = Vec::with_capacity(statements.len());
    let mut sent = Vec::with_capacity(statements.len());
    for (at, one) in statements.iter().enumerate() {
        let name = one.fun.0;
        if statements[..at].iter().any(|other| other.fun == one.fun) {
            return Err(refused(name, "two statements have this name; rename one"));
        }
        let text = fixed_text::read(one.sql, one.tenant).map_err(|why| refused(name, why))?;
        params.push(usize::from(text.params));
        let kinds = Val::list(one.kinds.iter().map(|kind| Val::from(encode::kind(*kind))));
        sent.push(Val::list([Val::from(one.sql), kinds, Val::Bool(one.tenant)]));
    }
    let steps = ddl.iter().map(|step| Val::list([Val::from(step.name), Val::from(step.sql)]));
    let loading = Val::list([Val::from(entry), Val::from(owner), Val::list(sent), Val::list(steps)]);
    Ok((loading, params))
}

impl FixedStore {
    /// Checks the texts and finds the services. Call it in `open` of the module.
    /// They reach the database module with the first run (or with
    /// [`FixedStore::load`]).
    ///
    /// # Errors
    /// A text is refused, with its name, or a use is missing.
    pub fn open(
        uses: Uses,
        place: usize,
        entry: &str,
        owner: &str,
        statements: &[Fixed],
        ddl: &[Ddl],
    ) -> Result<Self, Error> {
        let (loading, params) = cells(entry, owner, statements, ddl)?;
        let known = statements.iter().zip(params).map(|(fixed, params)| Known { fixed: *fixed, params }).collect();
        Ok(Self { load: uses.ask(place)?, run: uses.ask(place + 1)?, loading, known, numbers: OnceCell::new(), fine: false })
    }

    /// Errors with the finer codes, as [`crate::Store::telling`].
    #[must_use]
    pub fn telling(mut self) -> Self {
        self.fine = true;
        self
    }

    /// # Errors
    /// The database module refuses the statements; it may not be PostgreSQL.
    pub async fn load(&self) -> Result<(), Error> {
        self.numbers().await.map(drop)
    }

    async fn numbers(&self) -> Result<&[i64], Error> {
        let numbers = self.numbers.get_or_try_init(|| async {
            let numbers = match self.load.ask(self.loading.clone()).await? {
                Reply::Value(Val::List(items)) if items.len() == self.known.len() => items,
                _ => return Err(broken("db.fixed/1 gave an answer of another form".into())),
            };
            numbers
                .into_iter()
                .map(|number| match number {
                    Val::Int(number) => Ok(number),
                    _ => Err(broken("db.fixed/1 gave no number".into())),
                })
                .collect()
        });
        numbers.await.map(Vec::as_slice)
    }

    /// Runs a statement; `args` are `$1`, `$2` and so on. A statement with a
    /// tenant needs `tenant`, which comes from the caller or a stored row.
    ///
    /// # Errors
    /// The number of arguments is wrong, or the database says no.
    pub async fn run(
        &self,
        fun: Fun,
        transaction: Option<i64>,
        tenant: Option<&str>,
        args: &[Param],
    ) -> Result<FixedAnswer, Error> {
        let (place, known) = self
            .known
            .iter()
            .enumerate()
            .find(|(_, known)| known.fixed.fun == fun)
            .ok_or_else(|| broken(format!("FixedStore::open got no statement {}", fun.0)))?;
        if args.len() != known.params {
            return Err(Error::failed("bad_arguments", format!("{}: it takes {} arguments", fun.0, known.params)));
        }
        let mut cells = vec![
            Val::Int(self.numbers().await?[place]),
            transaction.map_or(Val::Null, Val::Int),
            tenant.map_or(Val::Null, Val::from),
            Val::Int(Time::now().0),
            Val::list(args.iter().map(|arg| encode::datum(&arg.0))),
            Val::Bool(false),
        ];
        if self.fine {
            cells.push(Val::Bool(true));
        }
        let call = Val::List(cells);
        match self.run.ask(call).await? {
            Reply::Value(Val::Int(changed)) if known.fixed.kinds.is_empty() => {
                Ok(FixedAnswer { rows: Vec::new(), changed })
            }
            Reply::Value(Val::List(items)) => {
                let rows = items
                    .into_iter()
                    .map(|item| match item {
                        Val::List(cells) => Ok(FixedRow(cells)),
                        _ => Err(broken("the database module gave no row".into())),
                    })
                    .collect::<Result<_, _>>()?;
                Ok(FixedAnswer { rows, changed: 0 })
            }
            _ => Err(broken("db.run/1 gave an answer of another form".into())),
        }
    }
}

fn broken(message: String) -> Error {
    Error::failed("bad_answer", message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: Fun = Fun("one");

    #[test]
    fn a_text_without_the_tenant_is_refused_at_open() {
        let plain = Fixed::new(ONE, "SELECT 1 FROM v2_t", &[Kind::Int]);
        assert!(cells("", "rag", &[plain], &[]).is_err());
        assert!(cells("", "rag", &[plain.no_tenant()], &[]).is_ok());
        assert!(cells("", "", &[plain.no_tenant()], &[]).is_err());
    }

    #[test]
    fn a_statement_goes_as_text_kinds_and_tenant() {
        let fixed = Fixed::new(ONE, "DELETE FROM v2_t WHERE tenant = :tenant AND id = $1", &[]);
        let (loading, params) = cells("", "rag", &[fixed], &[Ddl::new("a", "CREATE TABLE v2_t ()")]).unwrap();
        assert_eq!(params, [1]);
        let sent = Val::list([Val::from(fixed.sql), Val::list([]), Val::Bool(true)]);
        let step = Val::list([Val::from("a"), Val::from("CREATE TABLE v2_t ()")]);
        let wanted = Val::list([Val::from(""), Val::from("rag"), Val::list([sent]), Val::list([step])]);
        assert_eq!(loading, wanted);
    }
}
