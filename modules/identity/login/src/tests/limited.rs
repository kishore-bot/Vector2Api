//! An API key (or a caller of which the engine does not say) cannot touch the
//! account. One test for each path.

use super::helpers::{PASSWORD, Rig, caller, rig, run};
use crate::fault::Fault;
use crate::flows::api_keys::{self, NewKey};
use crate::flows::{Caller, admin, passkeys, session, sign_in, two_step};
use crate::secret::Secret;

async fn limited() -> (Rig, Caller) {
    let rig = rig(&[]);
    let ann = rig.account("ann", &[]).await;
    let key = Caller { limited: true, ..caller(&ann) };
    (rig, key)
}

fn password() -> Secret {
    Secret::new(PASSWORD.into())
}

fn refused<T>(result: Result<T, Fault>) {
    assert!(matches!(result, Err(Fault::Forbidden("An API key or another program cannot do this. Log in."))));
}

macro_rules! refuses {
    ($($name:ident: |$rig:ident, $key:ident| $call:expr;)*) => {
        $(#[test]
        fn $name() {
            run(async {
                let ($rig, $key) = limited().await;
                refused($call.await);
            });
        })*
    };
}

refuses! {
    log_out_all: |rig, key| session::log_out_all(&rig.state, &key);
    change_password: |rig, key| sign_in::change_password(&rig.state, &key, &password(), &password(), "", None, None);
    create_a_key: |rig, key| api_keys::create(
        &rig.state, &key, &password(), "", NewKey { name: "k", permissions: &[], expires_in: "" }, None);
    list_keys: |rig, key| api_keys::list(&rig.state, &key);
    remove_a_key: |rig, key| api_keys::remove(&rig.state, &key, "id");
    remove_all_keys: |rig, key| api_keys::remove_all(&rig.state, &key);
    passkey_options: |rig, key| passkeys::register_options(&rig.state, &key, &password(), "", None);
    add_a_passkey: |rig, key| passkeys::register(&rig.state, &key, "p", "", "");
    list_passkeys: |rig, key| passkeys::list(&rig.state, &key);
    remove_a_passkey: |rig, key| passkeys::remove(&rig.state, &key, "id");
    start_two_step: |rig, key| two_step::start(&rig.state, &key, &password(), None);
    confirm_two_step: |rig, key| two_step::confirm(&rig.state, &key, "000000", None);
    stop_two_step: |rig, key| two_step::stop(&rig.state, &key, &password(), "000000", None);
}

#[test]
fn accounts_are_managed_without_a_key_and_in_the_own_tenant() {
    run(async {
        let (_rig, key) = limited().await;
        refused(admin::tenant_of(Some(&key), None));
        let session = Caller { limited: false, ..key };
        assert_eq!(admin::tenant_of(Some(&session), None).as_deref(), Ok("acme"));
        assert!(admin::tenant_of(Some(&session), Some("other")).is_err());
        assert!(admin::tenant_of(None, None).is_err());
        assert_eq!(admin::tenant_of(None, Some("other")).as_deref(), Ok("other"));
    });
}
