use v2_sdk::Val;

use crate::settings::{Config, Pairs, local_path};

fn text(value: &str) -> Val {
    Val::from(value)
}

fn pairs(list: &[(&str, &str)]) -> Vec<Val> {
    list.iter().map(|(key, value)| Val::list([text(key), text(value)])).collect()
}

fn config(list: &[(&str, &str)]) -> Result<Config, String> {
    let pairs = Pairs::read("oidc", pairs(list)).expect("pairs");
    Config::from_pairs(pairs).map_err(|error| error.message().to_owned())
}

const API: [(&str, &str); 2] = [("issuer", "https://id.example"), ("audience", "orders")];
const COOKIE_KEY: &str = "0123456789abcdef0123456789abcdef";
const LOGIN: [(&str, &str); 5] = [
    ("issuer", "https://id.example"),
    ("client_id", "web"),
    ("redirect_uri", "https://app.example/auth/oidc/callback"),
    ("client_secret", "very-secret-value"),
    ("cookie_key", COOKIE_KEY),
];

#[test]
fn an_api_needs_only_issuer_and_audience() {
    let found = config(&API).expect("valid");
    assert_eq!(found.providers.len(), 1);
    assert!(found.cookie_key.is_none() && found.providers[0].login.is_none());
    assert!(config(&API[..1]).is_err());
    assert!(config(&API[1..]).is_err());
}

#[test]
fn a_login_needs_its_parts() {
    assert!(config(&LOGIN).is_ok());
    for left_out in ["redirect_uri", "client_secret", "cookie_key"] {
        let list: Vec<_> = LOGIN.into_iter().filter(|(key, _)| *key != left_out).collect();
        assert!(config(&list).is_err(), "{left_out}");
    }
    let mut same = LOGIN.to_vec();
    same.push(("audience", "web"));
    let message = config(&same).map(|_| ()).expect_err("refused");
    assert!(!message.contains("very-secret-value"));
}

#[test]
fn wrong_values_are_refused() {
    for extra in [
        ("algorithms", "[\"HS256\"]"),
        ("algorithms", "[\"none\"]"),
        ("jwks_uri", "http://id.example/keys"),
        ("tenants_typo", "x"),
    ] {
        let mut list = API.to_vec();
        list.push(extra);
        assert!(config(&list).is_err(), "{}", extra.0);
    }
    let mut short = pairs(&API);
    short.push(Val::list([text("max_age"), Val::from(2_i64)]));
    let short = Config::from_pairs(Pairs::read("oidc", short).expect("pairs"));
    assert!(short.is_err(), "max_age must be above refresh_interval");
    assert!(config(&[("issuer", "http://localhost:8080"), API[1]]).is_err(), "not in dev");
    assert!(config(&[("flavor", "dev"), ("issuer", "http://localhost:8080"), API[1]]).is_ok());
    let both = [API[0], API[1], ("tenant", "a"), ("tenant_claim", "b")];
    assert!(config(&both).is_err());
}

#[test]
fn an_address_must_be_proven_unless_the_app_says_otherwise() {
    let found = config(&API).expect("valid");
    assert!(found.providers[0].policy(None).require_email_verified);
    let mut off = pairs(&API);
    off.push(Val::list([text("require_email_verified"), Val::from(false)]));
    let off = Config::from_pairs(Pairs::read("oidc", off).expect("pairs")).expect("valid");
    assert!(!off.providers[0].policy(None).require_email_verified);
    assert!(!off.providers[0].policy(Some("web".into())).require_email_verified, "the ID token too");
    // A text is not a switch.
    let mut wrong = API.to_vec();
    wrong.push(("require_email_verified", "false"));
    let message = config(&wrong).map(|_| ()).expect_err("refused");
    assert!(message.contains("require_email_verified must be true or false"), "{message}");
}

#[test]
fn several_providers_come_as_entries() {
    let entry = |name: &str, list: &[(&str, &str)]| Val::list([text(name), Val::list(pairs(list))]);
    let read = |entries: Vec<Val>, top: &[(&str, &str)]| {
        let mut items = pairs(top);
        items.push(Val::list([text("entries"), Val::list(entries)]));
        Config::from_pairs(Pairs::read("oidc", items).expect("pairs"))
    };
    let google = [("kind", "oidc"), ("issuer", "https://g.example"), ("audience", "a"), ("tenant", "g")];
    let work = [("kind", "oidc"), ("issuer", "https://w.example"), ("audience", "a"), ("tenant", "w")];
    let open = [("kind", "oidc"), ("issuer", "https://w.example"), ("audience", "a")];
    assert!(read(vec![entry("google", &google), entry("work", &open)], &[]).is_err(), "any tenant");
    let found = read(vec![entry("google", &google), entry("work", &work)], &[("google", "{ kind = \"oidc\" }")])
        .expect("valid");
    assert_eq!(found.providers.len(), 2);
    assert_eq!(found.providers[0].policy(None).user_prefix, "google:");
    assert!(read(vec![entry("a", &google), entry("b", &google)], &[]).is_err(), "one issuer twice");
    assert!(read(vec![entry("google", &google)], &[("issuer", "https://x.example")]).is_err());
    // A sub-table without kind arrives as text only.
    assert!(config(&[API[0], API[1], ("work", "{ issuer = \"https://w.example\" }")]).is_err());
}

#[test]
fn several_logins_name_themselves_in_the_redirect_uri() {
    let read = |first: &str, second: &str| {
        let entry = |name: &str, issuer: &str, redirect: &str| {
            let list = [
                ("kind", "oidc"),
                ("issuer", issuer),
                ("tenant", name),
                ("client_id", "web"),
                ("client_secret", "s"),
                ("redirect_uri", redirect),
            ];
            Val::list([text(name), Val::list(pairs(&list))])
        };
        let mut items = pairs(&[("cookie_key", COOKIE_KEY)]);
        let entries = [entry("x", "https://x.example", first), entry("g", "https://g.example", second)];
        items.push(Val::list([text("entries"), Val::list(entries)]));
        Config::from_pairs(Pairs::read("oidc", items).expect("pairs"))
    };
    let base = "https://app.example/auth/oidc/callback";
    assert!(read(&format!("{base}?provider=x"), &format!("{base}?provider=g")).is_ok());
    assert!(read(base, &format!("{base}?provider=g")).is_err(), "one without a name");
    assert!(read(&format!("{base}?provider=g"), &format!("{base}?provider=x")).is_err(), "swapped");
}

#[test]
fn only_local_paths_are_return_paths() {
    assert!(local_path("/home?a=1"));
    for bad in ["", "home", "//evil.example", "/\\evil.example", "https://evil.example", "/a b", "/\t/evil"] {
        assert!(!local_path(bad), "{bad:?}");
    }
}
