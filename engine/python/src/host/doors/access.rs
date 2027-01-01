//! `engine.access/1`: what the module `roles` needs for stored roles. It reads what
//! the code declares, asks who the asker of a request is, and replaces the role
//! table of the engine. No other module may call it.
//!
//! `["code"]`, `["who", handle]`, `["replace", fresh_ms, sets, members]` and
//! `["keep", fresh_ms]`. A member is `[tenant, user, set, [role names]]`.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use v2_abi::{Cell, FAILED, OK, REFUSED, Value};
use v2_loader::{Completer, Owned, cell_answer, failure};
use v2_security::{AccessTable, Roles, names};

use super::{Engine, read};
use crate::declare::StoredCode;

/// Twice the longest refresh time.
const MOST_FRESH_MS: i64 = 600_000;

/// What the app binds, when its server is made and it has stored roles.
pub(crate) struct AccessDoor {
    pub table: Arc<AccessTable>,
    pub code: Arc<StoredCode>,
}

fn texts(values: &[String]) -> Owned {
    Owned::List(values.iter().map(|one| Owned::Text(one.clone())).collect())
}

fn list_of<'a>(cell: &Cell<'a>) -> Option<Vec<String>> {
    let Value::List(items) = cell.get() else {
        return None;
    };
    let text = |item: &Cell<'_>| match item.get() {
        Value::Text(text) => Some(text.to_owned()),
        _ => None,
    };
    items.iter().map(text).collect()
}

fn fresh_of(cell: &Cell<'_>) -> Option<Duration> {
    match cell.get() {
        Value::Int(ms) if (0..=MOST_FRESH_MS).contains(&ms) => Some(Duration::from_millis(ms.unsigned_abs())),
        _ => None,
    }
}

impl AccessDoor {
    fn code(&self) -> Owned {
        let code = &self.code;
        let roles = code.roles.iter().map(|(name, permissions)| {
            Owned::List(vec![Owned::Text(name.clone()), texts(permissions)])
        });
        Owned::List(vec![
            Owned::Int(code.refresh_ms.into()),
            Owned::List(roles.collect()),
            texts(&code.known),
        ])
    }

    /// The whole table, or None and nothing changes. The roles of the code are added
    /// here, so stored ones cannot replace them, and a permission that the code does
    /// not know allows nothing.
    fn table_of(&self, sets: &Cell<'_>, members: &Cell<'_>) -> Option<Roles> {
        let mut roles = Roles::default();
        roles.stored();
        for (name, permissions) in &self.code.roles {
            roles.name(name, permissions);
        }
        let known: HashSet<&str> = self.code.known.iter().map(String::as_str).collect();
        let Value::List(sets) = sets.get() else {
            return None;
        };
        let mut shared = Vec::with_capacity(sets.len());
        for set in sets {
            let mut permissions = list_of(set)?;
            permissions.retain(|name| known.contains(name.as_str()));
            shared.push(names(&permissions));
        }
        let Value::List(members) = members.get() else {
            return None;
        };
        for member in members {
            let Value::List([tenant, user, set, held]) = member.get() else {
                return None;
            };
            let (Value::Text(tenant), Value::Text(user), Value::Int(set)) = (tenant.get(), user.get(), set.get()) else {
                return None;
            };
            let permissions = shared.get(usize::try_from(set).ok()?)?;
            roles.member(tenant, user, permissions.clone());
            roles.holds(tenant, user, names(&list_of(held)?));
        }
        Some(roles)
    }
}

/// The one module that may use this service.
fn may_ask(asker: &str) -> bool {
    asker == "roles"
}

/// `[tenant, user, claims, cap or NULL, limited, work]` of a live handle, and
/// `true` at the end for a fixed token.
fn who(handle: &Cell<'_>) -> Option<Owned> {
    let Value::Int(handle) = handle.get() else {
        return None;
    };
    // The handle is a bit pattern of the number.
    let holder = v2_loader::handle_holder(handle as u64)?;
    let identity = &holder.who.identity;
    let mut found = vec![
        Owned::Text(identity.tenant.clone()),
        Owned::Text(identity.user_id.clone()),
        texts(identity.claims()),
        identity.cap().map_or(Owned::Null, texts),
        Owned::Bool(identity.limited()),
        Owned::Bool(identity.from_work()),
    ];
    // Only then, so a reader of six items still reads every other caller.
    if identity.fixed() {
        found.push(Owned::Bool(true));
    }
    Some(Owned::List(found))
}

impl Engine {
    pub(super) fn access(&self, asker: &str, args: &Cell<'_>, done: Completer) {
        if !may_ask(asker) {
            let message = "only the module roles may read and replace the roles";
            return done.answer(failure(REFUSED, "E_FORBIDDEN", message));
        }
        let door = read(&self.access);
        let wrong = || failure(FAILED, "args", "engine.access got arguments of another form");
        let Value::List([word, rest @ ..]) = args.get() else {
            return done.answer(wrong());
        };
        let Value::Text(word) = word.get() else {
            return done.answer(wrong());
        };
        // No door: the app has no stored roles.
        let Some(door) = door.as_ref() else {
            return match word {
                "code" => done.answer(cell_answer(OK, Owned::Null)),
                _ => done.answer(failure(FAILED, "unavailable", "this app has no stored roles")),
            };
        };
        let answer = match (word, rest) {
            ("code", []) => Some(door.code()),
            ("who", [handle]) => match who(handle) {
                Some(found) => Some(found),
                None => {
                    let message = "the request of this caller has ended";
                    return done.answer(failure(REFUSED, "E_FORBIDDEN", message));
                }
            },
            ("keep", [fresh]) => fresh_of(fresh).map(|fresh| {
                door.table.keep(fresh);
                Owned::Null
            }),
            ("replace", [fresh, sets, members]) => fresh_of(fresh)
                .and_then(|fresh| Some((fresh, door.table_of(sets, members)?)))
                .map(|(fresh, roles)| {
                    door.table.replace(roles, Some(fresh));
                    Owned::Null
                }),
            _ => None,
        };
        match answer {
            Some(answer) => done.answer(cell_answer(OK, answer)),
            None => done.answer(wrong()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(names: &[&str]) -> Vec<String> {
        names.iter().map(|&name| name.into()).collect()
    }

    fn door() -> AccessDoor {
        let code = StoredCode {
            refresh_ms: 5000,
            roles: vec![("staff".into(), text(&["orders:read"]))],
            known: text(&["orders:read", "orders:write"]),
        };
        AccessDoor { table: Arc::new(AccessTable::default()), code: Arc::new(code) }
    }

    /// One set with a known and an unknown permission, and one member of set `set`.
    fn table(set: i64, parts: usize) -> Option<Roles> {
        let set_cells = [Cell::text("orders:write").ok()?, Cell::text("orders:gone").ok()?];
        let sets = [Cell::list(&set_cells).ok()?];
        let held = [Cell::text("staff").ok()?];
        let member = [Cell::text("acme").ok()?, Cell::text("ann").ok()?, Cell::int(set), Cell::list(&held).ok()?];
        let members = [Cell::list(&member[..parts]).ok()?];
        door().table_of(&Cell::list(&sets).ok()?, &Cell::list(&members).ok()?)
    }

    #[test]
    fn stored_rows_add_to_the_code_and_allow_only_what_it_knows() {
        let made = AccessTable::default();
        made.replace(table(0, 4).expect("good"), None);
        let access = made.of("acme", "ann", &[]).expect("fresh");
        assert!(access.permits("orders:write") && !access.permits("orders:gone"));
        assert!(made.of("acme", "bob", &text(&["staff"])).expect("fresh").permits("orders:read"));
    }

    #[test]
    fn a_table_of_another_form_is_none_of_it() {
        assert!(table(1, 4).is_none(), "a set that is not there");
        assert!(table(-1, 4).is_none());
        assert!(table(0, 3).is_none(), "a member without its roles");
    }

    #[test]
    fn only_the_module_roles_may_ask() {
        assert!(may_ask("roles"));
        for other in ["", "login", "roles2"] {
            assert!(!may_ask(other), "{other}");
        }
    }
}
