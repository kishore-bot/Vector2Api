//! The store on the database of the app, through `v2-db-use`.

use std::fmt::Write as _;

use aws_lc_rs::digest::{SHA256, digest};
use v2_db_use::{Answer, Fun, Param, Row, Store as Database, Time, Transaction};
use v2_sdk::{Error, Uses};

use super::functions::*;
use super::{Entry, Everything, Grant, Member, Mode, Role, Session, Step, Store};
use crate::fault::Fault;

/// The most bytes of the detail of a log row.
const MOST_DETAIL: usize = 4096;

pub(crate) struct DbStore {
    database: Database,
}

impl DbStore {
    /// `place`: where `db.load/1` stands in `uses` of module.toml.
    pub(crate) fn open(uses: Uses, place: usize, entry: &str) -> Result<Self, Error> {
        let database = Database::open(uses, place, entry, "roles", &tables(), &functions())?;
        Ok(Self { database })
    }
}

impl DbStore {
    /// The open tables, for the module `userdata`.
    pub(crate) fn database(&self) -> &Database {
        &self.database
    }
}

/// What `Schema::new` checks, for a test.
#[cfg(test)]
pub(crate) fn schema_parts() -> ([v2_db_use::Table; 5], Vec<v2_db_use::Function>) {
    (tables(), functions())
}

/// One row for each member: the lengths keep `ab`+`c` apart from `a`+`bc`.
pub(crate) fn key(member: &Member) -> String {
    let fixed = u8::from(member.fixed);
    let (tenant, user, role) = (&member.tenant, &member.user, &member.role);
    let text = format!("{}:{tenant}{}:{user}{fixed}{role}", tenant.len(), user.len());
    let mut hex = String::with_capacity(64);
    for byte in digest(&SHA256, text.as_bytes()).as_ref() {
        // Writing into a String cannot fail.
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

impl Store for DbStore {
    fn load(&self) -> Step<'_, ()> {
        Box::pin(async { Ok(self.database.load().await?) })
    }

    fn mark(&self) -> Step<'_, ()> {
        Box::pin(async {
            match self.database.run(MARK, None, None, &[]).await {
                // Another worker was first.
                Err(error) if v2_db_use::reason(&error) != v2_db_use::Reason::Conflict => Err(error.into()),
                _ => Ok(()),
            }
        })
    }

    fn number(&self) -> Step<'_, i64> {
        Box::pin(async {
            let row = self.database.run(NUMBER_OF, None, None, &[]).await?.row()?;
            Ok(row.get(NUMBER)?)
        })
    }

    fn session(&self, mode: Mode) -> Step<'_, Box<dyn Session + '_>> {
        Box::pin(async move {
            let transaction = match mode {
                Mode::Loose => None,
                Mode::Change | Mode::Look => Some(self.database.begin().await?),
            };
            let session = DbSession { database: &self.database, transaction, joined: None };
            // The first statement takes the lock. Nothing may be read before it.
            match mode {
                Mode::Change => {
                    if session.run(BUMP, &[]).await?.count()? != 1 {
                        return Err(Fault::Internal("the row of v2_access_marks is missing".into()));
                    }
                }
                Mode::Look => drop(session.run(LOCKED_NUMBER, &[]).await?.row()?),
                Mode::Loose => {}
            }
            Ok(Box::new(session) as Box<dyn Session>)
        })
    }

    fn join(&self, transaction: i64) -> Step<'_, Box<dyn Session + '_>> {
        Box::pin(async move {
            let session = DbSession { database: &self.database, transaction: None, joined: Some(transaction) };
            if session.run(BUMP, &[]).await?.count()? != 1 {
                return Err(Fault::Internal("the row of v2_access_marks is missing".into()));
            }
            Ok(Box::new(session) as Box<dyn Session>)
        })
    }
}

struct DbSession<'a> {
    database: &'a Database,
    transaction: Option<Transaction<'a>>,
    /// The transaction of another module.
    joined: Option<i64>,
}

fn role(row: &Row) -> Result<Role, Error> {
    Ok(Role { id: row.get(UID)?, tenant: row.get(TENANT)?, name: row.get(NAME)? })
}

fn grant(row: &Row) -> Result<Grant, Error> {
    Ok(Grant { role: row.get(ROLE_ID)?, tenant: row.get(TENANT)?, permission: row.get(PERMISSION)? })
}

fn member(row: &Row) -> Result<Member, Error> {
    let ends: Option<Time> = row.get(ENDS)?;
    Ok(Member { tenant: row.get(TENANT)?, user: row.get(USER)?, role: row.get(ROLE)?, fixed: row.get(FIXED)?, ends: ends.map(|ends| ends.0) })
}

impl DbSession<'_> {
    async fn run(&self, fun: Fun, args: &[Param]) -> Result<Answer, Error> {
        match &self.transaction {
            Some(transaction) => transaction.run(fun, None, args).await,
            None => self.database.run(fun, self.joined, None, args).await,
        }
    }

    /// Every row of a read, part by part. The cursor is its last argument.
    async fn all<T>(&self, fun: Fun, args: &[Param], read: fn(&Row) -> Result<T, Error>) -> Result<Vec<T>, Fault> {
        let mut found = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut args = args.to_vec();
            args.push(cursor.into());
            let (rows, next) = self.run(fun, &args).await?.page()?;
            for row in &rows {
                found.push(read(row)?);
            }
            match next {
                Some(next) => cursor = Some(next),
                None => return Ok(found),
            }
        }
    }
}

impl Session for DbSession<'_> {
    fn number(&self) -> Step<'_, i64> {
        Box::pin(async {
            let row = self.run(NUMBER_OF, &[]).await?.row()?;
            Ok(row.get(NUMBER)?)
        })
    }

    fn everything(&self) -> Step<'_, Everything> {
        Box::pin(async {
            Ok(Everything {
                roles: self.all(EVERY_ROLE, &[], role).await?,
                grants: self.all(EVERY_GRANT, &[], grant).await?,
                members: self.all(EVERY_MEMBER, &[], member).await?,
            })
        })
    }

    fn members_of<'a>(&'a self, tenant: &'a str, user: &'a str) -> Step<'a, Vec<Member>> {
        Box::pin(async move {
            let mut found = self.all(MEMBERS_OF, &[tenant.into(), user.into()], member).await?;
            found.retain(|one| one.tenant == tenant && one.user == user);
            Ok(found)
        })
    }

    fn members_with<'a>(&'a self, tenant: &'a str, role: &'a str, fixed: bool) -> Step<'a, Vec<Member>> {
        Box::pin(async move {
            let args = [tenant.into(), role.into(), fixed.into()];
            let mut found = self.all(MEMBERS_WITH, &args, member).await?;
            found.retain(|one| one.tenant == tenant && one.role == role && one.fixed == fixed);
            Ok(found)
        })
    }

    fn roles<'a>(&'a self, tenant: &'a str) -> Step<'a, Vec<Role>> {
        Box::pin(async move {
            let mut found = self.all(ROLES_OF, &[tenant.into()], role).await?;
            found.retain(|one| one.tenant == tenant);
            Ok(found)
        })
    }

    fn role<'a>(&'a self, tenant: &'a str, name: &'a str) -> Step<'a, Option<Role>> {
        Box::pin(async move {
            let found = self.all(ROLE_NAMED, &[tenant.into(), name.into()], role).await?;
            Ok(found.into_iter().find(|one| one.tenant == tenant && one.name == name))
        })
    }

    fn grants<'a>(&'a self, tenant: &'a str) -> Step<'a, Vec<Grant>> {
        Box::pin(async move {
            let mut found = self.all(GRANTS_IN, &[tenant.into()], grant).await?;
            found.retain(|one| one.tenant == tenant);
            Ok(found)
        })
    }

    fn grants_of<'a>(&'a self, role: &'a Role) -> Step<'a, Vec<String>> {
        Box::pin(async move {
            let found = self.all(GRANTS_OF, &[role.id.as_str().into()], grant).await?;
            Ok(found.into_iter().map(|one| one.permission).collect())
        })
    }

    fn add_role<'a>(&'a self, tenant: &'a str, name: &'a str) -> Step<'a, Role> {
        Box::pin(async move {
            let row = self.run(ADD_ROLE, &[tenant.into(), name.into()]).await?.row()?;
            Ok(Role { id: row.get(UID)?, tenant: tenant.to_owned(), name: name.to_owned() })
        })
    }

    fn add_grant<'a>(&'a self, role: &'a Role, permission: &'a str) -> Step<'a, ()> {
        Box::pin(async move {
            let args = [role.id.as_str().into(), role.tenant.as_str().into(), permission.into()];
            self.run(ADD_GRANT, &args).await?;
            Ok(())
        })
    }

    fn remove_grant<'a>(&'a self, role: &'a Role, permission: &'a str) -> Step<'a, ()> {
        Box::pin(async move {
            self.run(REMOVE_GRANT, &[role.id.as_str().into(), permission.into()]).await?;
            Ok(())
        })
    }

    fn remove_role<'a>(&'a self, role: &'a Role) -> Step<'a, ()> {
        Box::pin(async move {
            self.run(REMOVE_GRANTS, &[role.id.as_str().into()]).await?;
            self.run(REMOVE_ROLE, &[role.id.as_str().into()]).await?;
            Ok(())
        })
    }

    fn add_member<'a>(&'a self, member: &'a Member) -> Step<'a, ()> {
        Box::pin(async move {
            let args = [
                key(member).into(),
                member.tenant.as_str().into(),
                member.user.as_str().into(),
                member.role.as_str().into(),
                member.fixed.into(),
                member.ends.map(Time).into(),
            ];
            self.run(ADD_MEMBER, &args).await?;
            Ok(())
        })
    }

    fn remove_member<'a>(&'a self, member: &'a Member) -> Step<'a, ()> {
        Box::pin(async move {
            self.run(REMOVE_MEMBER, &[key(member).into()]).await?;
            Ok(())
        })
    }

    fn log(&self, entry: Entry) -> Step<'_, ()> {
        Box::pin(async move {
            let mut detail = entry.detail;
            let mut end = detail.len().min(MOST_DETAIL);
            while !detail.is_char_boundary(end) {
                end -= 1;
            }
            detail.truncate(end);
            let args = [
                entry.tenant.into(),
                entry.actor.into(),
                entry.action.into(),
                entry.role.into(),
                detail.into(),
            ];
            self.run(WRITE_LOG, &args).await?;
            Ok(())
        })
    }

    fn commit<'a>(self: Box<Self>) -> Step<'a, ()>
    where
        Self: 'a,
    {
        Box::pin(async move {
            if let Some(transaction) = self.transaction {
                transaction.commit().await?;
            }
            Ok(())
        })
    }
}
