//! The time of the login (`auth_time`), which `fresh=` of a route asks for.

use std::time::Instant;

use v2_sdk::{Reply, Val};

use super::helpers::{PASSWORD, START, Rig, caller, rig, run};
use super::two_step::{code, unbase32};
use crate::flows::session::{self, Tokens};
use crate::flows::{sign_in, two_step};
use crate::secret::Secret;
use crate::services::verify::judge;

fn login_time(rig: &Rig, tokens: &Tokens) -> Val {
    match judge(&rig.state, tokens.access.expose(), Instant::now()).expect("accepted") {
        Reply::Value(Val::List(items)) => items.get(5).cloned().expect("a sixth value"),
        other => panic!("not a list: {other:?}"),
    }
}

#[test]
fn a_refresh_keeps_the_time_of_the_login_and_a_new_login_moves_it() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let first = rig.log_in("ann").await;
        assert_eq!(login_time(&rig, &first), Val::Int(START));
        rig.pass(600);
        let next = session::refresh(&rig.state, first.refresh.expose(), None).await.expect("refreshed");
        assert_eq!(login_time(&rig, &next), Val::Int(START));
        assert_eq!(login_time(&rig, &rig.log_in("ann").await), Val::Int(START + 600));
    });
}

#[test]
fn a_new_password_counts_as_a_login() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let new = Secret::new("another horse battery".into());
        let old = Secret::new(PASSWORD.into());
        rig.pass(10);
        let tokens = sign_in::change_password(&rig.state, &caller(&ann), &old, &new, "", None, None).await.expect("changed");
        assert_eq!(login_time(&rig, &tokens), Val::Int(START + 10));

        let ben = rig.account("ben", &[]).await;
        let started = two_step::start(&rig.state, &caller(&ben), &old, None).await.expect("started");
        let app = unbase32(started.secret.expose());
        two_step::confirm(&rig.state, &caller(&ben), &code(&app, &rig), None).await.expect("on");
        rig.pass(crate::rules::totp::PERIOD);
        let now = code(&app, &rig);
        let tokens = sign_in::change_password(&rig.state, &caller(&ben), &old, &new, &now, None, None).await.expect("changed");
        assert_eq!(login_time(&rig, &tokens), Val::Int(rig.state.now()), "password and code were given");
    });
}
