//! The tables and functions. No table has an automatic tenant, because the refresh
//! reads all tenants: every function of an admin names the tenant in its condition.
//!
//! | Table | Key | Fields | Unique |
//! | --- | --- | --- | --- |
//! | `v2_access_marks` | id (`all`) | number | |
//! | `v2_access_roles` | id | tenant, name | tenant, name |
//! | `v2_access_grants` | id | role_id (cascade), tenant, permission | role_id, permission |
//! | `v2_access_members` | id (hash) | tenant, user_id, role, fixed, ends | |
//! | `v2_access_log` | id | tenant, at, actor, action, role, detail | |

use v2_db_use::{Arg, Col, Fun, Function, OnDelete, Table, Tenant, add, change, get, page, put, remove};

pub(super) const MARKS: &str = "v2_access_marks";
pub(super) const ROLES: &str = "v2_access_roles";
pub(super) const GRANTS: &str = "v2_access_grants";
pub(super) const MEMBERS: &str = "v2_access_members";
pub(super) const LOG: &str = "v2_access_log";

/// The one row of the number.
pub(super) const ALL: &str = "all";
/// Rows of one read.
pub(super) const PART: i64 = 1000;

pub(super) const ID: Col = Col::text("id");
pub(super) const NUMBER: Col = Col::int("number");
pub(super) const UID: Col = Col::uuid("id");
pub(super) const ROLE_ID: Col = Col::uuid("role_id");
pub(super) const TENANT: Col = Col::text("tenant");
pub(super) const NAME: Col = Col::text("name");
pub(super) const PERMISSION: Col = Col::text("permission");
pub(super) const USER: Col = Col::text("user_id");
pub(super) const ROLE: Col = Col::text("role");
pub(super) const FIXED: Col = Col::bool("fixed");
pub(super) const ENDS: Col = Col::time("ends").nullable();
pub(super) const AT: Col = Col::time("at");
pub(super) const ACTOR: Col = Col::text("actor");
pub(super) const ACTION: Col = Col::text("action");
pub(super) const DETAIL: Col = Col::text("detail");

pub(super) const NUMBER_OF: Fun = Fun("number");
pub(super) const LOCKED_NUMBER: Fun = Fun("locked number");
pub(super) const BUMP: Fun = Fun("bump");
pub(super) const MARK: Fun = Fun("mark");
pub(super) const EVERY_ROLE: Fun = Fun("every role");
pub(super) const EVERY_GRANT: Fun = Fun("every grant");
pub(super) const EVERY_MEMBER: Fun = Fun("every member");
pub(super) const MEMBERS_OF: Fun = Fun("members of a user");
pub(super) const MEMBERS_WITH: Fun = Fun("members of a role");
pub(super) const ROLES_OF: Fun = Fun("roles of a tenant");
pub(super) const ROLE_NAMED: Fun = Fun("role by name");
pub(super) const GRANTS_IN: Fun = Fun("grants of a tenant");
pub(super) const GRANTS_OF: Fun = Fun("grants of a role");
pub(super) const ADD_ROLE: Fun = Fun("add role");
pub(super) const ADD_GRANT: Fun = Fun("add grant");
pub(super) const REMOVE_GRANT: Fun = Fun("remove grant");
pub(super) const REMOVE_GRANTS: Fun = Fun("remove the grants of a role");
pub(super) const REMOVE_ROLE: Fun = Fun("remove role");
pub(super) const ADD_MEMBER: Fun = Fun("add member");
pub(super) const REMOVE_MEMBER: Fun = Fun("remove member");
pub(super) const WRITE_LOG: Fun = Fun("log");

const CURSOR: Arg = Arg::text("cursor").optional();
const IN: Arg = Arg::text("tenant");
const WHO: Arg = Arg::text("user");
const CALLED: Arg = Arg::text("name");
const OF: Arg = Arg::uuid("role_id");
const GIVES: Arg = Arg::text("permission");
const KEY: Arg = Arg::text("key");
const IS_FIXED: Arg = Arg::bool("fixed");
const UNTIL: Arg = Arg::of("until", ENDS).optional();

pub(super) fn tables() -> [Table; 5] {
    [
        Table::new(MARKS, Tenant::NoTenant).key(ID).column(NUMBER),
        Table::new(ROLES, Tenant::NoTenant).key(UID).column(TENANT).column(NAME).unique(&[TENANT, NAME]),
        Table::new(GRANTS, Tenant::NoTenant)
            .key(UID)
            .link(ROLE_ID, ROLES, OnDelete::Cascade)
            .column(TENANT)
            .column(PERMISSION)
            .unique(&[ROLE_ID, PERMISSION])
            .index(&[TENANT]),
        Table::new(MEMBERS, Tenant::NoTenant)
            .key(ID)
            .column(TENANT)
            .column(USER)
            .column(ROLE)
            .column(FIXED)
            .column(ENDS)
            .index(&[TENANT, USER])
            .index(&[TENANT, ROLE]),
        Table::new(LOG, Tenant::NoTenant)
            .key(UID)
            .column(TENANT)
            .made_now(AT)
            .column(ACTOR)
            .column(ACTION)
            .column(ROLE)
            .column(DETAIL)
            .index(&[TENANT, AT]),
    ]
}

pub(super) fn functions() -> Vec<Function> {
    let role = [UID, TENANT, NAME];
    let grant = [ROLE_ID, TENANT, PERMISSION];
    let member = [TENANT, USER, ROLE, FIXED, ENDS];
    let part = |table: &'static str, key: Col| page(table, PART, CURSOR).by(key.asc());
    let mut all = vec![
        Function::new(NUMBER_OF, &[]).then(get(MARKS, ALL)).gives(&[NUMBER]),
        Function::new(LOCKED_NUMBER, &[]).then(get(MARKS, ALL).lock()).gives(&[NUMBER]),
        Function::new(BUMP, &[])
            .then(change(MARKS).when(ID.eq(ALL)).set(NUMBER.set(NUMBER.plus(1))))
            .gives_count(),
        Function::new(MARK, &[]).then(put(MARKS, &[ID]).set(ID.set(ALL)).set(NUMBER.set(0))),
        Function::new(EVERY_ROLE, &[CURSOR]).then(part(ROLES, UID)).gives(&role),
        Function::new(EVERY_GRANT, &[CURSOR]).then(part(GRANTS, UID)).gives(&grant),
        Function::new(EVERY_MEMBER, &[CURSOR]).then(part(MEMBERS, ID)).gives(&member),
        Function::new(MEMBERS_OF, &[IN, WHO, CURSOR])
            .then(part(MEMBERS, ID).when(TENANT.eq(IN)).when(USER.eq(WHO)))
            .gives(&member),
        Function::new(MEMBERS_WITH, &[IN, CALLED, IS_FIXED, CURSOR])
            .then(part(MEMBERS, ID).when(TENANT.eq(IN)).when(ROLE.eq(CALLED)).when(FIXED.eq(IS_FIXED)))
            .gives(&member),
        Function::new(ROLES_OF, &[IN, CURSOR]).then(part(ROLES, UID).when(TENANT.eq(IN))).gives(&role),
        Function::new(ROLE_NAMED, &[IN, CALLED, CURSOR])
            .then(part(ROLES, UID).when(TENANT.eq(IN)).when(NAME.eq(CALLED)))
            .gives(&role),
        Function::new(GRANTS_IN, &[IN, CURSOR]).then(part(GRANTS, UID).when(TENANT.eq(IN))).gives(&grant),
        Function::new(GRANTS_OF, &[OF, CURSOR]).then(part(GRANTS, UID).when(ROLE_ID.eq(OF))).gives(&grant),
        Function::new(ADD_ROLE, &[IN, CALLED])
            .then(add(ROLES).set(TENANT.set(IN)).set(NAME.set(CALLED)))
            .gives(&[UID]),
        Function::new(ADD_GRANT, &[OF, IN, GIVES])
            .then(add(GRANTS).set(ROLE_ID.set(OF)).set(TENANT.set(IN)).set(PERMISSION.set(GIVES))),
        Function::new(REMOVE_GRANT, &[OF, GIVES])
            .then(remove(GRANTS).when(ROLE_ID.eq(OF)).when(PERMISSION.eq(GIVES))),
        Function::new(REMOVE_GRANTS, &[OF]).then(remove(GRANTS).when(ROLE_ID.eq(OF))),
        Function::new(REMOVE_ROLE, &[OF]).then(remove(ROLES).when(UID.eq(OF))),
        Function::new(ADD_MEMBER, &[KEY, IN, WHO, CALLED, IS_FIXED, UNTIL]).then(
            add(MEMBERS)
                .set(ID.set(KEY))
                .set(TENANT.set(IN))
                .set(USER.set(WHO))
                .set(ROLE.set(CALLED))
                .set(FIXED.set(IS_FIXED))
                .set(ENDS.set(UNTIL)),
        ),
        Function::new(REMOVE_MEMBER, &[KEY]).then(remove(MEMBERS).when(ID.eq(KEY))),
        Function::new(WRITE_LOG, &[IN, KEY, CALLED, WHO, GIVES]).then(
            add(LOG)
                .set(TENANT.set(IN))
                .set(ACTOR.set(KEY))
                .set(ACTION.set(CALLED))
                .set(ROLE.set(WHO))
                .set(DETAIL.set(GIVES)),
        ),
    ];
    all.extend(super::person::functions());
    all
}
