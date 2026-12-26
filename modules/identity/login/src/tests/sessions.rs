//! Login and refresh tokens.

use super::helpers::{PASSWORD, rig, run};
use crate::fault::{FAILED_LOGIN, Fault};
use crate::flows::{session, sign_in};
use crate::secret::Secret;

async fn attempt(rig: &super::helpers::Rig, name: &str, password: &str) -> Result<(), Fault> {
    sign_in::log_in(&rig.state, name, &Secret::new(password.into()), "", None).await.map(drop)
}

#[test]
fn a_refresh_token_works_once_and_reuse_ends_the_session() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let first = rig.log_in("ann").await;
        let second = session::refresh(&rig.state, first.refresh.expose()).await.expect("next");
        assert!(session::refresh(&rig.state, first.refresh.expose()).await.is_err(), "used");
        assert!(session::refresh(&rig.state, second.refresh.expose()).await.is_err(), "session ended");
        assert!(rig.store.data().sessions.is_empty());
    });
}

#[test]
fn two_refreshes_at_once_never_both_win() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let token = rig.log_in("ann").await.refresh;
        let (a, b) = tokio::join!(
            session::refresh(&rig.state, token.expose()),
            session::refresh(&rig.state, token.expose())
        );
        assert!(a.is_ok() != b.is_ok());
    });
}

#[test]
fn an_old_session_and_a_new_password_end_refreshing() {
    run(async {
        let rig = rig(&[("refresh", "60s".into())]);
        let ann = rig.account("ann", &[]).await;
        let token = rig.log_in("ann").await.refresh;
        rig.pass(61);
        assert!(session::refresh(&rig.state, token.expose()).await.is_err());
        let token = rig.log_in("ann").await.refresh;
        let old = Secret::new(PASSWORD.into());
        let new = Secret::new("another long password".into());
        let fresh = sign_in::change_password(&rig.state, &super::helpers::caller(&ann), &old, &new, None)
            .await
            .expect("changed");
        assert!(session::refresh(&rig.state, token.expose()).await.is_err(), "the other session ended");
        assert!(session::refresh(&rig.state, fresh.refresh.expose()).await.is_ok());
    });
}

#[test]
fn every_failed_login_is_the_same_answer() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let off = rig.account("bob", &[]).await;
        crate::flows::admin::set_enabled(&rig.state, "acme", &off.id, false).await.expect("off");
        let refused = Err(Fault::Forbidden(FAILED_LOGIN));
        assert_eq!(attempt(&rig, "ann", "wrong password 1").await, refused);
        assert_eq!(attempt(&rig, "nobody", PASSWORD).await, refused);
        assert_eq!(attempt(&rig, "not a name!", PASSWORD).await, refused);
        assert_eq!(attempt(&rig, "bob", PASSWORD).await, refused);
        assert_eq!(attempt(&rig, "ann", PASSWORD).await, Ok(()));
    });
}

#[test]
fn an_old_hash_is_made_new_at_the_login() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        rig.store.data().accounts.get_mut(&ann.id).expect("there").password =
            "scrypt$32768$8$1$AAECAwQFBgcICQoLDA0ODw==$xy6UCICz8Vv/P6JqOkkUD4DOmhxN0tXSe6sQAUBxupQ=".into();
        rig.log_in("ann").await;
        assert!(rig.store.data().accounts[&ann.id].password.starts_with("$argon2id$"));
        rig.log_in("ann").await;
    });
}

#[test]
fn tokens_and_hashes_are_not_printed() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let tokens = rig.log_in("ann").await;
        let printed = format!("{tokens:?} {ann:?} {:?}", rig.state.config);
        assert!(!printed.contains(tokens.refresh.expose()));
        assert!(!printed.contains(tokens.access.expose()));
        assert!(!printed.contains("argon2"));
    });
}
