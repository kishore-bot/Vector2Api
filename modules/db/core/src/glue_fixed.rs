//! `db.fixed/1`: the statements and schema steps of one module join an entry.

use std::sync::{Arc, PoisonError};

use v2_sdk::{Error, Reply, Val};

use crate::backend::Backend;
use crate::cells::{boolean, fields, list, parts, text};
use crate::decode_model::kind;
use crate::driver::Driver;
use crate::fixed::{DdlStep, Statement};
use crate::fixed_text;
use crate::glue::Glue;
use crate::glue_load::{fixed_hides_deleted, fixed_names_no_ruled_table, unbound_names_no_tenant_table};
use crate::rules::Rules;
use crate::model::Catalog;

const AT: &str = "db.fixed";

/// The most modules that may bring fixed SQL to one entry, and the most
/// statements of one of them: a call at run time cannot fill the memory.
const MOST_OWNERS: usize = 32;
const MOST_STATEMENTS: usize = 256;

fn statement(raw: &Val) -> Result<Statement, crate::error::Error> {
    let f = fields(raw, 3, AT)?;
    Ok(Statement {
        sql: text(&f[0], AT)?.to_owned(),
        kinds: list(&f[1], AT)?.iter().map(|item| kind(text(item, AT)?)).collect::<Result<_, _>>()?,
        tenant: boolean(&f[2], AT)?,
    })
}

fn step(owner: &str, raw: &Val) -> Result<DdlStep, crate::error::Error> {
    let f = fields(raw, 2, AT)?;
    let (name, sql) = (text(&f[0], AT)?, text(&f[1], AT)?);
    fixed_text::ddl(name, sql)
        .map_err(|why| crate::error::Error::new(format!("db.fixed: schema step {name:?} of {owner}"), why))?;
    Ok(DdlStep::new(owner, name, sql))
}

impl<B: Backend> Glue<B> {
    /// `db.fixed/1`: `[entry, owner, [[sql, kinds, tenant]], [[name, ddl]]]`. Gives
    /// the plan numbers for `db.run/1`. Once for each module and entry.
    ///
    /// # Errors
    /// A text is refused, the database is not PostgreSQL, or the module has loaded
    /// its statements already.
    pub fn fixed(&self, items: &[Val]) -> Result<Reply, Error> {
        if !B::FIXED_SQL {
            let text = "db.fixed runs on PostgreSQL only; give the module a PostgreSQL database";
            return Err(Error::refused("E_VALIDATION", text));
        }
        let f = parts(items, 4, AT)?;
        let name = text(&f[0], AT)?;
        let owner = text(&f[1], AT)?;
        if owner.is_empty() {
            return Err(Error::refused("E_VALIDATION", "db.fixed is for modules; give the name of the module"));
        }
        let raw = list(&f[2], AT)?;
        if raw.len() > MOST_STATEMENTS {
            return Err(Error::refused("E_VALIDATION", format!("more than {MOST_STATEMENTS} fixed statements")));
        }
        let statements = raw.iter().map(statement).collect::<Result<Vec<_>, _>>()?;
        let steps = list(&f[3], AT)?.iter().map(|raw| step(owner, raw)).collect::<Result<Vec<_>, _>>()?;
        if let Some((at, twice)) = steps.iter().enumerate().find(|(at, one)| steps[..*at].iter().any(|other| other.name == one.name)) {
            return Err(Error::refused("E_VALIDATION", format!("schema step {at} has the name {:?} again", twice.name)));
        }
        let unbound: Vec<(usize, String)> = statements
            .iter()
            .enumerate()
            .filter(|(_, statement)| !statement.tenant)
            .map(|(at, statement)| (at, statement.sql.clone()))
            .collect();
        let _one_at_a_time = self.inner.loading.lock().unwrap_or_else(PoisonError::into_inner);
        let texts: Vec<String> = statements.iter().map(|statement| statement.sql.clone()).collect();
        let shared = {
            let state = self.lock();
            if state.sealed.contains(name) {
                return Err(Error::refused("E_CONFLICT", "load fixed SQL before the startup security check"));
            }
            let on_entry = || state.loads.iter().filter(|load| load.entry == name);
            if on_entry().any(|load| load.fixed && load.owner == owner) {
                return Err(Error::refused("E_CONFLICT", format!("{owner} has loaded its fixed SQL for {name:?} already")));
            }
            if on_entry().filter(|load| load.fixed).count() >= MOST_OWNERS {
                return Err(Error::refused("E_CONFLICT", format!("more than {MOST_OWNERS} modules with fixed SQL")));
            }
            for load in on_entry() {
                fixed_names_no_ruled_table(owner, &texts, &load.ruled)?;
                if load.db.driver.tenant_scoped() {
                    unbound_names_no_tenant_table(owner, &unbound, &load.owner, load.db.catalog())?;
                }
                if load.owner != owner {
                    fixed_hides_deleted(owner, &texts, load.db.catalog())?;
                }
            }
            on_entry().next().map(|load| Arc::clone(&load.db))
        };
        let mut db = self.open_or_join(name, shared, Catalog::default(), &[], &Rules::default(), None)?;
        db.add_fixed(owner, &statements)?;
        Ok(self.keep(name, owner, db, (true, steps), (Vec::new(), texts, unbound), None))
    }

    /// The schema steps of every module of an entry, in the order of their loads,
    /// for the `db` command.
    pub(crate) fn ddl_of(&self, name: &str) -> Vec<DdlStep> {
        let state = self.lock();
        state.loads.iter().filter(|load| load.entry == name).flat_map(|load| load.ddl.iter().cloned()).collect()
    }
}
