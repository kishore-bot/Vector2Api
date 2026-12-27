//! What another system is told when it asks what a user may do.

use super::memory::{Memory, code, two_admins};
use crate::services::authzen::{Evaluation, MAX_BODY, PERMISSION, decide, gate};

async fn asked(store: &Memory, tenant: &str, user: &str, action: &str) -> bool {
    let body = format!(
        r#"{{"subject":{{"type":"user","id":"{user}"}},"resource":{{"type":"application","id":"shop"}},"action":{{"name":"{action}"}}}}"#
    );
    let evaluation = Evaluation::parse(body.as_bytes()).expect("a valid evaluation");
    decide(&code(), store, tenant, "shop", &evaluation).await.expect("the store is up")
}

#[tokio::test]
async fn the_answer_comes_from_the_roles_in_the_tenant_of_the_asker() {
    let store = two_admins().await;
    store.role("acme", "author", &[super::memory::WRITE]).await;
    store.member("acme", "cid", "author", false).await;
    assert!(asked(&store, "acme", "cid", super::memory::WRITE).await);
    // The same name of a user in another tenant, an unknown user, and a
    // permission that the user does not have.
    assert!(!asked(&store, "beta", "cid", super::memory::WRITE).await);
    assert!(!asked(&store, "acme", "nobody", super::memory::WRITE).await);
    assert!(!asked(&store, "acme", "cid", "orders:erase").await);
}

#[tokio::test]
async fn the_permission_to_ask_is_answered_like_any_other() {
    let store = two_admins().await;
    store.role("acme", "gateway", &[PERMISSION]).await;
    store.member("acme", "cid", "gateway", false).await;
    let mut known = code();
    known.known.insert(PERMISSION.into());
    let body = format!(
        r#"{{"subject":{{"type":"user","id":"cid"}},"resource":{{"type":"application","id":"shop"}},"action":{{"name":"{PERMISSION}"}}}}"#
    );
    let evaluation = Evaluation::parse(body.as_bytes()).expect("a valid evaluation");
    assert!(decide(&known, &store, "acme", "shop", &evaluation).await.expect("up"));
}

#[tokio::test]
async fn an_asker_needs_the_permission_a_tenant_and_a_name() {
    let may = ["orders:read", PERMISSION];
    assert_eq!(gate("acme", "machine", may.into_iter()), Ok("acme"));
    assert_eq!(gate("acme", "machine", ["orders:read"].into_iter()), Err(403));
    assert_eq!(gate("", "machine", may.into_iter()), Err(403));
    assert_eq!(gate("acme", "", may.into_iter()), Err(403));
    assert!(Evaluation::parse(&vec![b' '; MAX_BODY + 1]).is_none());
}
