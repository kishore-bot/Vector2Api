//! Personal export and erase use the same bounded pages as the other modules.

use std::sync::Arc;

use serde_json::json;
use v2_db_use::{Fun, Function, Row, Time, any, change, page, remove};
use v2_sdk::{Call, Error, Work};
use v2_userdata_contract::{Ask, Part, Removed, erase_reply, export_reply, read_args};

use crate::State;
use crate::store::*;

const FLAGS_OF: Fun = Fun("flags_of_person");
const EVENTS_OF: Fun = Fun("flag_audit_of_person");
const DROP_FLAGS: Fun = Fun("drop_person_flags");
const DROP_EVENTS: Fun = Fun("drop_person_flag_audit");
const HIDE_ACTOR: Fun = Fun("hide_flag_audit_actor");

pub(crate) fn functions() -> [Function; 5] {
    let args = &[A_NS, A_TENANT, A_USER, CURSOR];
    [
        Function::new(FLAGS_OF, args)
            .then(page(FLAGS, 200, CURSOR).when(NS.eq(A_NS)).when(TENANT.eq(A_TENANT))
                .when(USER.eq(A_USER)).by(ID.asc()))
            .gives(&[ID, TENANT, USER, NAME, VALUE]),
        Function::new(EVENTS_OF, args)
            .then(page(EVENTS, 200, CURSOR).when(NS.eq(A_NS)).when(TENANT.eq(A_TENANT))
                .when(any([USER.eq(A_USER), ACTOR.eq(A_USER)])).by(ID.asc()))
            .gives(&[ID, TENANT, USER, ACTOR, NAME, VALUE, AT]),
        Function::new(DROP_FLAGS, &[IDS]).then(remove(FLAGS).when(ID.among(IDS))).gives_count(),
        Function::new(DROP_EVENTS, &[IDS]).then(remove(EVENTS).when(ID.among(IDS))).gives_count(),
        Function::new(HIDE_ACTOR, &[IDS])
            .then(change(EVENTS).when(ID.among(IDS)).set(ACTOR.set(""))).gives_count(),
    ]
}

const LABELS: [&str; 2] = ["flag overrides", "flag changes"];

fn cursor(ask: &Ask) -> Result<(usize, Option<&str>), Error> {
    let Some(text) = &ask.after else { return Ok((0, None)) };
    match text.split_once(':') {
        Some(("1", next)) => Ok((0, (!next.is_empty()).then_some(next))),
        Some(("2", next)) => Ok((1, (!next.is_empty()).then_some(next))),
        _ => Err(crate::invalid("use the cursor from the previous flags page")),
    }
}

fn next(at: usize, cursor: Option<String>) -> Option<String> {
    cursor.map(|cursor| format!("{}:{cursor}", at + 1))
        .or_else(|| (at == 0).then(|| "2:".to_owned()))
}

fn relevant(row: &Row, at: usize, ask: &Ask) -> Result<bool, Error> {
    Ok(row.get::<String>(TENANT)? == ask.tenant
        && (row.get::<String>(USER)? == ask.user || at == 1 && row.get::<String>(ACTOR)? == ask.user))
}

fn shown(row: &Row, at: usize, ask: &Ask) -> Result<String, Error> {
    let value = row.get::<i64>(VALUE)?;
    let name = row.get::<String>(NAME)?;
    if at == 0 {
        return Ok(json!({"flag": name, "percent": value}).to_string());
    }
    let is_target = row.get::<String>(USER)? == ask.user;
    let is_actor = row.get::<String>(ACTOR)? == ask.user;
    let at = row.get::<Time>(AT)?.0 / 1_000_000;
    Ok(json!({
        "flag": name, "percent": (value >= 0).then_some(value), "at": at,
        "changed_by_person": is_actor, "changed_for_person": is_target,
    }).to_string())
}

pub(crate) fn export(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let ask = read_args(&call.args()?)?;
        let (at, after) = cursor(&ask)?;
        let store = &state.store;
        let params = [store.namespace.as_str().into(), ask.tenant.as_str().into(), ask.user.as_str().into(), after.into()];
        let (rows, after) = store.inner.run([FLAGS_OF, EVENTS_OF][at], None, None, &params).await?.page()?;
        let mut found = Vec::new();
        for row in &rows {
            if relevant(row, at, &ask)? {
                found.push(shown(row, at, &ask)?);
            }
        }
        let part = Part { table: LABELS[at].into(), kept: String::new(), rows: found };
        Ok(export_reply(vec![part], next(at, after)))
    })
}

pub(crate) fn erase(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let ask = read_args(&call.args()?)?;
        let (at, after) = cursor(&ask)?;
        let store = &state.store;
        let params = [store.namespace.as_str().into(), ask.tenant.as_str().into(), ask.user.as_str().into(), after.into()];
        let tx = store.begin_change().await?;
        let (rows, after) = tx.run([FLAGS_OF, EVENTS_OF][at], None, &params).await?.page()?;
        let mut drop_ids = Vec::new();
        let mut hide_ids = Vec::new();
        for row in &rows {
            if relevant(row, at, &ask)? {
                let id: String = row.get(ID)?;
                if at == 0 || row.get::<String>(USER)? == ask.user {
                    drop_ids.push(id);
                } else {
                    hide_ids.push(id);
                }
            }
        }
        let mut count = 0;
        for (ids, fun) in [(drop_ids, [DROP_FLAGS, DROP_EVENTS][at]), (hide_ids, HIDE_ACTOR)] {
            if !ids.is_empty() {
                count += tx.run(fun, None, &[ids.into()]).await?.count()?;
            }
        }
        tx.commit().await?;
        let removed = Removed { table: LABELS[at].into(), count };
        Ok(erase_reply(vec![removed], next(at, after)))
    })
}
