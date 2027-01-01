//! Settings, prices, mandates and the answer of a settlement.

use serde_json::json;
use v2_sdk::Val;

use crate::ap2::{checkout_id, verify};
use crate::facilitator::settled;
use crate::repo::Settled;
use crate::settings::PaySettings;
use crate::store;
use crate::tests::fake::{pairs, settings, sign, sign_text, signer};
use crate::wire;
use crate::work::methods;

#[test]
fn release_refuses_a_test_network_and_plain_http() {
    let make = |network, flavor, url| PaySettings::from_pairs(pairs(network, flavor, url));
    assert!(make("eip155:8453", "release", "https://f.invalid").is_ok());
    assert!(make("eip155:84532", "release", "https://f.invalid").is_err());
    assert!(make("eip155:999999", "release", "https://f.invalid").is_err());
    assert!(make("eip155:84532", "", "https://f.invalid").is_err());
    assert!(make("eip155:84532", "dev", "http://127.0.0.1:9").is_ok());
    assert!(make("eip155:8453", "release", "http://127.0.0.1:9").is_err());
    assert!(make("eip155:8453", "dev", "http://example.invalid").is_err());
    assert!(make("base-sepolia", "dev", "https://f.invalid").is_err());
    assert!(PaySettings::from_pairs(Vec::new()).is_ok_and(|off| !off.on()));
}

#[test]
fn prices_are_exact_and_above_zero() {
    assert_eq!(wire::units("0.01", 6), Some(10_000));
    assert_eq!(wire::units("2", 6), Some(2_000_000));
    for wrong in ["0", "-1", "1e3", ".5", "0.0000001", ""] {
        assert_eq!(wire::units(wrong, 6), None, "{wrong}");
    }
    let option = |key: &str, value: &str| Val::list([Val::from(key), Val::from(value)]);
    let work = |price| {
        let options = Val::list([option("price", price), option("allow", "")]);
        Val::list([Val::list([Val::Int(3), Val::from("A.make"), options, Val::from("{}"), Val::from("")])])
    };
    assert_eq!(methods(&work("1"), 6).expect("good")["A.make"].units, 1_000_000);
    assert!(methods(&work("free"), 6).is_err());
}

#[test]
fn only_a_clear_answer_of_settle_counts() {
    let pending = json!({"success": false, "errorReason": "settlement_pending", "transaction": "0x1"});
    for unclear in [json!({}), json!({"success": "true"}), pending, json!({"success": false, "transaction": "0x1"})] {
        assert!(matches!(settled(&unclear), Settled::Unknown), "{unclear}");
    }
    assert!(matches!(settled(&json!({"success": true, "transaction": "0x1"})), Settled::Yes { .. }));
    assert!(matches!(settled(&json!({"success": false, "transaction": ""})), Settled::No(_)));
}

#[test]
fn a_mandate_is_for_one_checkout_amount_and_time() {
    let (pair, key) = signer();
    let checkout = checkout_id(&settings(), "A.make", 10_000);
    let good = json!({"vct": "mandate.payment.1", "exp": 100, "transaction_id": checkout,
                      "payment_amount": {"amount": 10_000, "currency": "USD"}});
    let token = sign(&pair, &good);
    assert!(verify(&key, &token, &checkout, 10_000, 50).is_ok());
    assert!(verify(&key, &token, &checkout, 10_000, 200).is_err());
    assert!(verify(&key, &token, &checkout_id(&settings(), "A.other", 10_000), 10_000, 50).is_err());
    assert!(verify(&key, &token, &checkout, 20_000, 50).is_err());
    assert!(verify(&key, &format!("{token}~"), &checkout, 10_000, 50).is_err());
}

#[test]
fn the_table_and_functions_pass_the_checks_of_the_database_module() {
    let made = v2_db_use::Schema::new("payments", &store::tables(), &store::functions());
    assert!(made.is_ok(), "{:?}", made.err());
}

#[test]
fn keep_days_says_until_when_and_what_is_old_enough() {
    let day = crate::person::DAY;
    // 2026-12-27 00:00 UTC.
    let made = 20_814 * day;
    assert!(crate::person::kept(10, made).contains("kept until 2027-01-06"));
    let now = made + 10 * day;
    assert!(made <= crate::retention::before(now, 10));
    assert!(made > crate::retention::before(now - 1, 10));
    let with = |value| {
        let mut all = pairs("eip155:8453", "release", "https://f.invalid");
        all.push(("keep_days".to_owned(), Val::Int(value)));
        PaySettings::from_pairs(all)
    };
    assert!(with(3650).is_ok_and(|found| found.keep_days == Some(3650)));
    assert!(with(0).is_err());
}

#[test]
fn a_receipt_loses_the_payer_and_keeps_the_transaction() {
    let receipt = wire::encode(&json!({"success": true, "transaction": "0x1", "payer": "0x33"}));
    let left = crate::retention::without_payer(&receipt).and_then(|left| wire::decode(&left)).expect("json");
    assert_eq!(left, json!({"success": true, "transaction": "0x1"}));
    assert_eq!(crate::retention::without_payer("not one"), None);
}

/// 20 tokens of 18 decimals are more atomic units than 64 bits hold.
#[test]
fn a_mandate_may_name_more_units_than_64_bits_hold() {
    let (pair, key) = signer();
    let units = 20_000_000_000_000_000_000_u128;
    let checkout = checkout_id(&settings(), "A.make", units);
    let claims = format!(
        r#"{{"vct":"mandate.payment.1","exp":100,"transaction_id":"{checkout}","payment_amount":{{"amount":{units}}}}}"#
    );
    let token = sign_text(&pair, &claims);
    assert_eq!(verify(&key, &token, &checkout, units, 50).err(), None);
    assert!(verify(&key, &token, &checkout, units + 1, 50).is_err());
}
