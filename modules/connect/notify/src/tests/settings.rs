//! The keys of SMS and push.

use v2_sdk::Val;

use crate::provider::Providers;
use crate::settings::NotifySettings;

fn read(pairs: &[(&str, &str)]) -> Result<NotifySettings, String> {
    let pairs = pairs.iter().map(|(key, value)| ((*key).to_owned(), Val::from(*value))).collect();
    NotifySettings::from_pairs(pairs).map_err(|error| error.message().to_owned())
}

#[test]
fn an_address_of_a_provider_is_only_for_dev_and_this_computer() {
    for key in ["sms_url", "push_url", "push_token_url"] {
        assert!(read(&[("flavor", "dev"), (key, "http://127.0.0.1:9000")]).is_ok());
        for (flavor, url) in [
            ("release", "http://127.0.0.1:9000"),
            ("uat", "http://127.0.0.1:9000"),
            ("", "http://localhost"),
            ("dev", "https://example.com"),
            ("dev", "http://127.0.0.1.example.com"),
            ("dev", "http://127.0.0.1:80@example.com"),
        ] {
            assert!(read(&[("flavor", flavor), (key, url)]).is_err(), "{key} {flavor} {url}");
        }
    }
}

#[test]
fn a_way_is_set_up_whole_or_not_at_all_and_no_error_says_a_key() {
    let sid = "AC00000000000000000000000000000000";
    let none = Providers::open(&read(&[]).unwrap().gateways).unwrap();
    assert!(none.sms.is_none() && none.push.is_none());
    let half = read(&[("sms_account", sid), ("sms_token", "hush-hush")]).unwrap();
    let why = Providers::open(&half.gateways).err().unwrap();
    assert!(why.message().contains("sms_sender") && !why.message().contains("hush"));
    let bad = read(&[("push_project", "acme-app"), ("push_client_email", "a@b"), ("push_private_key", "hush-hush")]);
    let why = Providers::open(&bad.unwrap().gateways).err().unwrap();
    assert!(why.message().contains("PEM") && !why.message().contains("hush"));
    assert!(read(&[("sms_account", "AC/../x")]).is_err());
    assert!(read(&[("push_project", "../x")]).is_err());
}
