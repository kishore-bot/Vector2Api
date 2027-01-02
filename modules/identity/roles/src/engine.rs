//! `engine.access/1`: what the module asks the engine.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use v2_sdk::{Ask, Error, Reply, Val};

use crate::code::Code;
use crate::fault::Fault;
use crate::refresh::{Snapshot, Table};
use crate::rights::Actor;
use crate::store::Step;

#[derive(Clone, Copy)]
pub(crate) struct Engine {
    ask: Ask,
}

fn odd() -> Fault {
    Fault::Internal("engine.access gave an answer of another form".into())
}

fn text(value: Val) -> Result<String, Fault> {
    match value {
        Val::Text(text) => Ok(text),
        _ => Err(odd()),
    }
}

fn list(value: Val) -> Result<Vec<Val>, Fault> {
    match value {
        Val::List(items) => Ok(items),
        _ => Err(odd()),
    }
}

fn texts<C: FromIterator<String>>(value: Val) -> Result<C, Fault> {
    list(value)?.into_iter().map(text).collect()
}

fn words(values: &[String]) -> Val {
    Val::list(values.iter().map(|one| Val::from(one.as_str())))
}

fn millis(time: Duration) -> Val {
    Val::Int(i64::try_from(time.as_millis()).unwrap_or(0))
}

impl Engine {
    pub(crate) fn new(ask: Ask) -> Self {
        Self { ask }
    }

    async fn call(&self, args: Vec<Val>) -> Result<Val, Error> {
        match self.ask.ask(Val::List(args)).await? {
            Reply::Value(value) => Ok(value),
            Reply::Nothing => Ok(Val::Null),
            _ => Err(Error::failed("bad_answer", "engine.access gave an answer of another form")),
        }
    }

    /// What the code declares. None: the app has no stored roles.
    pub(crate) async fn code(&self) -> Result<Option<Code>, Fault> {
        let answer = self.call(vec![Val::from("code")]).await.map_err(|error| Fault::Internal(format!("{error:?}")))?;
        if answer == Val::Null {
            return Ok(None);
        }
        let [refresh, roles, known]: [Val; 3] = list(answer)?.try_into().map_err(|_| odd())?;
        let Val::Int(refresh) = refresh else {
            return Err(odd());
        };
        let mut named = BTreeMap::new();
        for role in list(roles)? {
            let [name, permissions]: [Val; 2] = list(role)?.try_into().map_err(|_| odd())?;
            named.insert(text(name)?, texts::<BTreeSet<String>>(permissions)?);
        }
        Ok(Some(Code {
            refresh: Duration::from_millis(u64::try_from(refresh).map_err(|_| odd())?),
            roles: named,
            known: texts(known)?,
        }))
    }

    /// Who the asker of this handle is, as the engine verified it.
    pub(crate) async fn who(&self, handle: i64) -> Result<Actor, Fault> {
        let answer = self.call(vec![Val::from("who"), Val::Int(handle)]).await;
        let answer = answer.map_err(|_| Fault::forbidden("the caller of this request is not known"))?;
        let mut items = list(answer)?;
        // The engine says a seventh only for a fixed token.
        let fixed = items.len() == 7 && items.pop() == Some(Val::Bool(true));
        let [tenant, user, claims, cap, limited, work]: [Val; 6] = items.try_into().map_err(|_| odd())?;
        let (Val::Bool(limited), Val::Bool(work)) = (limited, work) else {
            return Err(odd());
        };
        let cap = match cap {
            Val::Null => None,
            cap => Some(texts(cap)?),
        };
        Ok(Actor { tenant: text(tenant)?, user: text(user)?, claims: texts(claims)?, cap, limited, work, fixed })
    }
}

impl Table for Engine {
    fn replace(&self, fresh: Duration, snapshot: Snapshot) -> Step<'_, ()> {
        Box::pin(async move {
            let sets = Val::list(snapshot.sets.iter().map(|set| words(set)));
            let members = Val::list(snapshot.members.iter().map(|member| {
                Val::list([
                    Val::from(member.tenant.as_str()),
                    Val::from(member.user.as_str()),
                    Val::Int(i64::try_from(member.set).unwrap_or(i64::MAX)),
                    words(&member.roles),
                ])
            }));
            self.call(vec![Val::from("replace"), millis(fresh), sets, members]).await?;
            Ok(())
        })
    }

    fn keep(&self, fresh: Duration) -> Step<'_, ()> {
        Box::pin(async move {
            self.call(vec![Val::from("keep"), millis(fresh)]).await?;
            Ok(())
        })
    }
}
