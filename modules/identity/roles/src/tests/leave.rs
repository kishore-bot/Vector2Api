//! Memberships of accounts that are gone.

use super::memory::*;
use crate::fault::Fault;
use crate::leave::{forget, forget_user};
use crate::rights::Actor;

#[tokio::test]
async fn an_account_that_is_gone_no_longer_counts_as_an_admin() {
    let store = two_admins().await;
    forget(&store, "acme", "ann", None).await.expect("gone");
    forget(&store, "acme", "bob", None).await.expect("also the last one");
    let data = store.read().await;
    assert!(data.members.is_empty());
    assert_eq!(data.log.len(), 2);
    forget(&store, "acme", "bob", None).await.expect("nothing to do");
    assert_eq!(store.read().await.log.len(), 2);
}

#[tokio::test]
async fn only_the_user_of_that_tenant_is_forgotten() {
    let store = two_admins().await;
    store.member("beta", "ann", "admin", true).await;
    forget(&store, "acme", "ann", None).await.expect("gone");
    let left = store.read().await.members;
    assert!(left.iter().all(|one| one.tenant != "acme" || one.user != "ann"));
    assert_eq!(left.len(), 2);
}

#[tokio::test]
async fn in_a_request_forget_user_keeps_the_rules_of_take() {
    let store = two_admins().await;
    let ann = actor("acme", "ann");
    let code = code();
    let run = |actor: Actor, tenant: Option<&'static str>, user: &'static str| {
        let (store, code) = (store.clone(), &code);
        async move { forget_user(code, &store, Some(&actor), tenant, user).await }
    };
    let cid = actor("acme", "cid");
    assert!(matches!(run(cid, None, "bob").await, Err(Fault::Forbidden(_))), "no permission");
    let job = Actor { work: true, ..ann.clone() };
    assert!(matches!(run(job, None, "bob").await, Err(Fault::Forbidden(_))));
    assert!(matches!(run(ann.clone(), Some("beta"), "bob").await, Err(Fault::Forbidden(_))));
    store.member("acme", "wes", "writer", true).await;
    assert!(matches!(run(ann.clone(), None, "wes").await, Err(Fault::Forbidden(_))), "more than ann has");
    run(ann.clone(), None, "bob").await.expect("another admin");
    assert!(matches!(run(ann, None, "ann").await, Err(Fault::Conflict(_))), "the last admin");
}

#[tokio::test]
async fn outside_a_request_the_code_names_the_tenant() {
    let store = two_admins().await;
    let code = code();
    assert!(forget_user(&code, &store, None, None, "ann").await.is_err());
    forget_user(&code, &store, None, Some("acme"), "ann").await.expect("trusted");
    forget_user(&code, &store, None, Some("acme"), "bob").await.expect("trusted");
    assert!(store.read().await.members.is_empty());
}
