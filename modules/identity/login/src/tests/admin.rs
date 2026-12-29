//! What the app's code does with accounts.

use super::helpers::{PASSWORD, rig, run};
use crate::flows::{admin, session};
use crate::secret::Secret;

#[test]
fn another_tenant_is_not_touched() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        assert!(admin::user(&rig.state, "other", &ann.id).await.is_err());
        assert!(admin::delete(&rig.state, "other", &ann.id).await.is_err());
        assert!(admin::set_enabled(&rig.state, "other", &ann.id, false).await.is_err());
        assert!(admin::set_permissions(&rig.state, "other", &ann.id, &["x".into()]).await.is_err());
        assert!(admin::remove_keys(&rig.state, "other", &ann.id).await.is_err());
        assert!(admin::passkeys(&rig.state, "other", &ann.id).await.is_err());
    });
}

#[test]
fn deleting_ends_sessions_and_keys() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let token = rig.log_in("ann").await.refresh;
        admin::delete(&rig.state, "acme", &ann.id).await.expect("gone");
        assert!(session::refresh(&rig.state, token.expose(), None).await.is_err());
        assert!(rig.store.data().sessions.is_empty());
    });
}

#[test]
fn a_name_is_taken_once_in_the_whole_app() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let password = Secret::new(PASSWORD.into());
        assert!(admin::create(&rig.state, "other", "ANN", &password, &[]).await.is_err());
        assert!(admin::create(&rig.state, "acme", "bob", &Secret::new("short".into()), &[]).await.is_err());
        assert!(admin::create(&rig.state, "acme", "bob", &password, &["a b".into()]).await.is_err());
    });
}
