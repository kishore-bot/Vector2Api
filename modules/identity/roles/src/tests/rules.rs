//! Who may change what. Each refusal must leave the store as it was.

use super::memory::*;
use crate::admin::{self, Change};
use crate::code::MANAGE;
use crate::fault::Fault;
use crate::rights::Actor;
use crate::services::has_now;
use crate::store::now;

const HOUR: i64 = 3_600_000_000;

fn give(user: &str, role: &str) -> Change {
    give_until(user, role, None)
}

fn give_until(user: &str, role: &str, until: Option<i64>) -> Change {
    Change::Give { user: user.into(), role: role.into(), until }
}

fn take(user: &str, role: &str) -> Change {
    Change::Take { user: user.into(), role: role.into() }
}

fn add(name: &str, permissions: &[&str]) -> Change {
    Change::Add { name: name.into(), permissions: text(permissions) }
}

async fn refused(store: &Memory, actor: &Actor, change: Change) -> Fault {
    let before = store.read().await;
    let fault = admin::change(&code(), store, actor, &change).await.expect_err("refused");
    let after = store.read().await;
    assert_eq!(
        (after.number, after.members, after.roles, after.log),
        (before.number, before.members, before.roles, before.log),
        "a refused change left a trace"
    );
    fault
}

fn forbidden(fault: &Fault) -> bool {
    matches!(fault, Fault::Forbidden(_))
}

#[tokio::test]
async fn only_a_known_user_with_the_permission_in_the_database_changes_roles() {
    let store = two_admins().await;
    let ann = actor("acme", "ann");
    let limited = Actor { limited: true, ..ann.clone() };
    let job = Actor { work: true, ..ann.clone() };
    let nobody = actor("acme", "");
    let stranger = actor("acme", "cid");
    let elsewhere = actor("beta", "ann");
    // A cap without the permission.
    let capped = Actor { cap: Some(text(&[READ])), ..ann.clone() };
    for who in [&limited, &job, &nobody, &stranger, &elsewhere, &capped] {
        assert!(forbidden(&refused(&store, who, add("auditor", &[READ])).await), "{who:?}");
        assert!(admin::roles(&code(), &store, who).await.is_err(), "{who:?}");
        assert!(admin::members(&code(), &store, who, "admin").await.is_err(), "{who:?}");
        assert!(admin::roles_of(&code(), &store, who, "ann").await.is_err(), "{who:?}");
    }
    admin::change(&code(), &store, &ann, &add("auditor", &[READ])).await.expect("an admin");
    assert_eq!(store.read().await.log.len(), 1);
}

#[tokio::test]
async fn nobody_gives_changes_or_takes_more_than_they_have() {
    let store = two_admins().await;
    let ann = actor("acme", "ann");
    assert!(forbidden(&refused(&store, &ann, add("boss", &[WRITE])).await));
    // `writer` gives what Ann does not have.
    assert!(forbidden(&refused(&store, &ann, give("cid", "writer")).await));
    assert!(forbidden(&refused(&store, &ann, give("ann", "writer")).await));
    store.role("acme", "author", &[WRITE]).await;
    store.member("acme", "cid", "author", false).await;
    assert!(forbidden(&refused(&store, &ann, take("cid", "author")).await));
    assert!(forbidden(&refused(&store, &ann, Change::Remove { name: "author".into() }).await));
    let set = Change::Set { name: "author".into(), permissions: text(&[READ]) };
    assert!(forbidden(&refused(&store, &ann, set).await));
}

#[tokio::test]
async fn a_stored_role_cannot_take_a_name_of_the_code() {
    let store = two_admins().await;
    let ann = actor("acme", "ann");
    for name in ["admin", "writer", "orders:read"] {
        let fault = refused(&store, &ann, add(name, &[READ])).await;
        assert!(matches!(fault, Fault::Conflict(_) | Fault::Invalid(_)), "{name}: {fault:?}");
    }
    assert!(matches!(refused(&store, &ann, add("new", &["orders:delete"])).await, Fault::Invalid(_)));
    // A release added the role `writer`: the stored one of that name gives nothing.
    store.role("acme", "writer", &[MANAGE]).await;
    store.member("acme", "cid", "writer", false).await;
    assert!(!has_now(&code(), &store, &actor("acme", "cid"), MANAGE).await.expect("read"));
    assert!(!has_now(&code(), &store, &actor("acme", "cid"), WRITE).await.expect("read"));
    // It can still be removed, with its members.
    admin::change(&code(), &store, &ann, &Change::Remove { name: "writer".into() }).await.expect("removed");
    assert_eq!(store.read().await.members.len(), 2);
}

#[tokio::test]
async fn a_role_of_another_tenant_is_not_there() {
    let store = two_admins().await;
    store.role("beta", "auditor", &[READ]).await;
    let ann = actor("acme", "ann");
    assert!(matches!(refused(&store, &ann, give("cid", "auditor")).await, Fault::NotFound(_)));
    let remove = Change::Remove { name: "auditor".into() };
    assert!(matches!(refused(&store, &ann, remove).await, Fault::NotFound(_)));
    let names: Vec<String> = admin::roles(&code(), &store, &ann).await.expect("read").into_iter().map(|r| r.name).collect();
    assert_eq!(names, ["admin", "writer"]);
}

#[tokio::test]
async fn a_tenant_never_ends_without_an_admin() {
    let store = two_admins().await;
    let ann = actor("acme", "ann");
    admin::change(&code(), &store, &ann, &take("bob", "admin")).await.expect("one is left");
    assert!(matches!(refused(&store, &ann, take("ann", "admin")).await, Fault::Conflict(_)));
    // The same with a stored role that manages.
    admin::change(&code(), &store, &ann, &add("keeper", &[MANAGE, READ])).await.expect("made");
    admin::change(&code(), &store, &ann, &give("ann", "keeper")).await.expect("given");
    admin::change(&code(), &store, &ann, &take("ann", "admin")).await.expect("keeper is left");
    let remove = Change::Remove { name: "keeper".into() };
    assert!(matches!(refused(&store, &ann, remove).await, Fault::Conflict(_)));
    let set = Change::Set { name: "keeper".into(), permissions: text(&[READ]) };
    assert!(matches!(refused(&store, &ann, set).await, Fault::Conflict(_)));
}

#[tokio::test]
async fn of_two_admins_that_remove_each_other_one_wins() {
    let store = two_admins().await;
    let (code, ann, bob) = (code(), actor("acme", "ann"), actor("acme", "bob"));
    let (of_bob, of_ann) = (take("bob", "admin"), take("ann", "admin"));
    let (one, two) = tokio::join!(
        admin::change(&code, &store, &ann, &of_bob),
        admin::change(&code, &store, &bob, &of_ann),
    );
    assert_ne!(one.is_ok(), two.is_ok());
    assert_eq!(store.read().await.members.len(), 1);
}

#[tokio::test]
async fn a_taken_role_is_gone_at_once_and_a_cap_still_counts() {
    let store = two_admins().await;
    let code = code();
    store.member("acme", "cid", "writer", true).await;
    let cid = actor("acme", "cid");
    assert!(has_now(&code, &store, &cid, WRITE).await.expect("read"));
    let capped = Actor { cap: Some(text(&[READ])), limited: true, ..cid.clone() };
    assert!(!has_now(&code, &store, &capped, WRITE).await.expect("read"));
    store.data.lock().await.members.retain(|one| one.user != "cid");
    assert!(!has_now(&code, &store, &cid, WRITE).await.expect("read"));
    assert!(!has_now(&code, &store, &actor("beta", "ann"), MANAGE).await.expect("read"));
    assert!(!has_now(&code, &store, &actor("acme", ""), MANAGE).await.expect("read"));
    store.down.set(true);
    assert!(has_now(&code, &store, &actor("acme", "ann"), MANAGE).await.is_err());
}

#[tokio::test]
async fn the_first_admin_only_while_there_is_none() {
    let store = Memory::default();
    let code = code();
    let api_key = Actor { limited: true, ..actor("acme", "ann") };
    assert!(admin::first_admin(&code, &store, Some(&api_key), "acme", "ann", "admin").await.is_err());
    assert!(admin::first_admin(&code, &store, None, "acme", "ann", "writer").await.is_err());
    assert!(admin::first_admin(&code, &store, None, "acme", "", "admin").await.is_err());
    admin::first_admin(&code, &store, None, "acme", "ann", "admin").await.expect("the first");
    assert!(admin::first_admin(&code, &store, None, "acme", "eve", "admin").await.is_err());
    assert_eq!(store.read().await.members.len(), 1);
    admin::first_admin(&code, &store, None, "beta", "eve", "admin").await.expect("another tenant");
}

#[tokio::test]
async fn nobody_gives_a_role_for_longer_than_they_have_it() {
    let (store, code) = (two_admins().await, code());
    let (ann, tim) = (actor("acme", "ann"), actor("acme", "tim"));
    let friday = now() + HOUR;
    admin::change(&code, &store, &ann, &give_until("tim", "admin", Some(friday))).await.expect("for a time");
    assert!(has_now(&code, &store, &tim, MANAGE).await.expect("read"));
    assert_eq!(admin::ends(&code, &store, &ann, "tim", "admin").await.expect("read"), Some(friday));
    // Tim cannot make more of it, neither for others, nor for himself, nor through a role.
    for change in [
        give("eve", "admin"),
        give_until("eve", "admin", Some(friday + 1)),
        give("tim", "admin"),
        give_until("tim", "admin", Some(friday + HOUR)),
        add("keeper", &[MANAGE]),
    ] {
        assert!(forbidden(&refused(&store, &tim, change).await));
    }
    store.role("acme", "reader", &[READ]).await;
    let more = Change::Set { name: "reader".into(), permissions: text(&[READ, MANAGE]) };
    assert!(forbidden(&refused(&store, &tim, more).await));
    admin::change(&code, &store, &tim, &give_until("eve", "admin", Some(friday))).await.expect("as long as he has it");
    // Who has it without an end too may give it so.
    admin::change(&code, &store, &ann, &give("tim", "admin")).await.expect("the end is taken away");
    assert_eq!(store.read().await.members.iter().filter(|one| one.user == "tim").count(), 1);
    admin::change(&code, &store, &tim, &give("eve", "admin")).await.expect("without an end");
}

#[tokio::test]
async fn a_role_whose_time_is_over_gives_nothing_and_can_be_given_again() {
    let (store, code) = (two_admins().await, code());
    let (ann, tim) = (actor("acme", "ann"), actor("acme", "tim"));
    store.member_until("acme", "tim", "admin", true, Some(now() - 1)).await;
    assert!(!has_now(&code, &store, &tim, MANAGE).await.expect("read"));
    assert!(forbidden(&refused(&store, &tim, give("eve", "admin")).await));
    assert!(admin::roles_of(&code, &store, &ann, "tim").await.expect("read").is_empty());
    assert_eq!(admin::members(&code, &store, &ann, "admin").await.expect("read"), ["ann", "bob"]);
    assert!(matches!(refused(&store, &ann, take("tim", "admin")).await, Fault::NotFound(_)));
    assert!(matches!(refused(&store, &ann, give_until("tim", "admin", Some(now() - 1))).await, Fault::Invalid(_)));
    admin::change(&code, &store, &ann, &give("tim", "admin")).await.expect("again");
    assert!(has_now(&code, &store, &tim, MANAGE).await.expect("read"));
    assert_eq!(store.read().await.members.len(), 3);
}

#[tokio::test]
async fn an_admin_for_a_time_is_not_the_admin_that_a_tenant_keeps() {
    let (store, code) = (Memory::default(), code());
    store.member("acme", "ann", "admin", true).await;
    let ann = actor("acme", "ann");
    admin::change(&code, &store, &ann, &give_until("tim", "admin", Some(now() + HOUR))).await.expect("given");
    assert!(matches!(refused(&store, &ann, take("ann", "admin")).await, Fault::Conflict(_)));
    // Not even by giving it to herself again with an end.
    let short = give_until("ann", "admin", Some(now() + HOUR));
    assert!(matches!(refused(&store, &ann, short).await, Fault::Conflict(_)));
}
