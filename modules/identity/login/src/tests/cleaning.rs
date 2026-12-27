//! What is over is removed, a block at a time.

use super::helpers::{START, rig, run};
use super::memory::BLOCK;
use crate::flows::ended::read_ended;
use crate::store::Session;

#[test]
fn expired_sessions_go_in_blocks() {
    run(async {
        let rig = rig(&[]);
        for at in 0..BLOCK + 10 {
            let session = Session {
                authenticated: 0,
                id: at.to_string(),
                user: "gone".into(),
                digest: String::new(),
                epoch: 0,
                expires: START - 1,
                ends: START - 1,
            };
            rig.store.data().sessions.insert(session.id.clone(), session);
        }
        rig.state.store.clean(START).await.expect("cleaned");
        assert_eq!(rig.store.data().sessions.len(), 10);
        rig.state.store.clean(START).await.expect("cleaned");
        assert!(rig.store.data().sessions.is_empty());
    });
}

#[test]
fn an_ended_account_is_kept_as_long_as_a_token_can_live() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        crate::flows::admin::delete(&rig.state, "acme", &ann.id).await.expect("gone");
        rig.pass(86400);
        rig.state.store.clean(rig.state.now()).await.expect("cleaned");
        read_ended(&rig.state).await;
        assert!(rig.state.ended.refuses(&ann.id, 0));
        rig.pass(121);
        rig.state.store.clean(rig.state.now()).await.expect("cleaned");
        read_ended(&rig.state).await;
        assert!(!rig.state.ended.refuses(&ann.id, 0));
        assert!(rig.store.data().ended.is_empty());
    });
}
