//! The rules and the settings. The flows are tested over HTTP with a real database, in
//! `tests/python/test_oauth.py`.

use v2_sdk::Val;

use crate::rules::{self, Redirect, challenge, proves, scope_of, typed, user_code};
use crate::settings::{Client, Config};
use crate::web::{Params, Twice, encoded};

const SECRET: &str = "0123456789abcdef0123456789abcdef0123";
const PHONE: &str = r#"{ phone = { redirect = ["https://shop.example/callback"], permissions = ["orders:read"] } }"#;

fn config(clients: &str, more: &[(&str, Val)]) -> Result<Config, String> {
    let mut items = vec![("login_page".to_owned(), Val::from("/login")), ("clients".to_owned(), Val::from(clients))];
    items.extend(more.iter().map(|(key, value)| ((*key).to_owned(), value.clone())));
    Config::read(items).map_err(|error| error.message().to_owned())
}

fn client(permissions: &[&str], tenant: Option<&str>) -> Client {
    Client {
        name: "phone".into(),
        redirect: Vec::new(),
        permissions: permissions.iter().map(|one| (*one).to_owned()).collect(),
        secret: None,
        tenant: tenant.map(str::to_owned),
    }
}

#[test]
fn a_redirect_is_the_same_text_or_another_port_of_this_computer() {
    let known = Redirect::read("https://shop.example/callback").expect("good");
    assert!(known.takes("https://shop.example/callback"));
    for other in [
        "https://shop.example/callback/",
        "https://shop.example/Callback",
        "https://shop.example/callback?x=1",
        "https://shop.example/callback#x",
        "https://shop.example:443/callback",
        "https://shop.example.evil.example/callback",
        "https://shop.example@evil.example/callback",
        "http://shop.example/callback",
        "https://shop.example/callback/../other",
        "https://shop.example/%63allback",
        "",
    ] {
        assert!(!known.takes(other), "{other}");
    }
    let here = Redirect::read("http://127.0.0.1/callback").expect("good");
    for port in ["", ":1", ":49152", ":65535"] {
        assert!(here.takes(&format!("http://127.0.0.1{port}/callback")), "{port}");
    }
    for other in [
        "http://127.0.0.1:0/callback",
        "http://127.0.0.1:99999/callback",
        "http://127.0.0.1:80@evil.example/callback",
        "http://127.0.0.1.evil.example/callback",
        "http://localhost/callback",
        "http://[::1]/callback",
        "http://127.0.0.1/other",
        "http://127.0.0.1:8/callback?x",
        "https://127.0.0.1/callback",
        "http://127.0.0.1:8/callback\r\nx: y",
    ] {
        assert!(!here.takes(other), "{other}");
    }
    assert!(Redirect::read("http://[::1]:8/x").expect("good").takes("http://[::1]:9/x"));
}

#[test]
fn a_redirect_that_gives_a_code_away_stops_the_start() {
    for bad in [
        "http://shop.example/callback",
        "http://localhost/callback",
        "https://",
        "https://a@b/",
        "https://*.shop.example/",
        "https://shop.example/#x",
        "javascript:alert(1)",
        "data:text/html,x",
        "shop:/callback",
        "https://shop.example/a b",
        "/callback",
        "",
    ] {
        assert!(Redirect::read(bad).is_err(), "{bad}");
    }
    let error = config(&PHONE.replace("https://shop.example", "http://shop.example"), &[]).err().expect("refused");
    assert_eq!(error, "[oauth.clients.phone] redirect must be https, or http on 127.0.0.1 or [::1]");
}

#[test]
fn a_wrong_client_says_what_to_write() {
    assert!(config(PHONE, &[]).is_ok());
    let program = |more: &str| format!(r#"{{ nightly = {{ permissions = ["orders:read"]{more} }} }}"#);
    let secret = format!(r#", secret = true, vault = "{SECRET}""#);
    assert!(config(&program(&format!(r#", tenant = "acme"{secret}"#)), &[]).is_ok());
    for (clients, word) in [
        ("{ }".to_owned(), "1 to 64 clients"),
        (program(""), "needs redirect"),
        (program(r#", tenant = "acme""#), "secret = true"),
        (program(r#", tenant = "acme", secret = true"#), "vector2 secrets set oauth.nightly.secret"),
        (program(r#", tenant = "acme", secret = true, vault = "short""#), "32 to 1024"),
        (program(&format!(r#", tenant = "acme", vault = "{SECRET}""#)), "does not say secret = true"),
        (program(&format!(r#", tenant = "acme", redirect = ["https://a.example/"]{secret}"#)), "Make two clients"),
        (program(r#", tenant = "acme", secret = "abc""#), "true or false"),
        (program(r#", scopes = []"#), "scopes is not known"),
        (PHONE.replace("orders:read", "orders read"), "cannot be a scope"),
        (PHONE.replace("orders:read", "openid"), "OpenID Connect"),
        (PHONE.replace("phone", "\"ph one\""), "letters, digits"),
        ("{ phone = 1 }".to_owned(), "must be a section"),
    ] {
        let error = config(&clients, &[]).err().unwrap_or_else(|| panic!("{clients}"));
        assert!(error.contains(word), "{word}: {error}");
        assert!(!error.contains(SECRET), "{error}");
    }
    let device = r#"{ tv = { permissions = ["orders:read"] } }"#;
    assert!(config(device, &[]).is_err() && config(device, &[("device", Val::Bool(true))]).is_ok());
    for page in ["", "login", "//evil.example", "https://evil.example/", "/a\\b", "/a b"] {
        let items = vec![("login_page".to_owned(), Val::from(page)), ("clients".to_owned(), Val::from(PHONE))];
        assert!(Config::read(items).is_err(), "{page:?}");
    }
}

#[test]
fn a_scope_is_only_what_the_client_has() {
    let phone = client(&["orders:read", "orders:write"], None);
    let of = |asked| scope_of(&phone, asked).map(|scope| scope.join(" "));
    assert_eq!(of(None).as_deref(), Some("orders:read orders:write"));
    assert_eq!(of(Some("orders:read openid orders:read profile")).as_deref(), Some("orders:read openid"));
    for wrong in ["orders:delete", "orders", "orders:read admin", "profile"] {
        assert_eq!(of(Some(wrong)), None, "{wrong}");
    }
    let nightly = client(&["orders:read"], Some("acme"));
    assert_eq!(scope_of(&nightly, Some("openid")), None, "there is no person");
    assert_eq!(scope_of(&client(&[], None), None), None);
}

#[test]
fn what_the_settings_took_away_is_gone_also_from_what_was_allowed() {
    let phone = client(&["orders:read"], None);
    assert_eq!(rules::still(&phone, "orders:read orders:write openid"), ["orders:read", "openid"]);
    assert!(rules::still(&phone, "orders:write").is_empty());
}

#[test]
fn the_proof_is_that_of_the_rfc() {
    // RFC 7636, appendix B.
    let (verifier, asked) = ("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk", "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    assert!(challenge(asked) && proves(verifier, asked));
    assert!(!proves(asked, asked), "plain is not taken");
    assert!(!proves(&verifier[..42], asked) && !proves(&"a".repeat(129), asked) && !proves("", asked));
    for bad in ["", "a", &asked[..42], "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-c=", &"a".repeat(44)] {
        assert!(!challenge(bad), "{bad}");
    }
}

#[test]
fn a_user_code_is_read_as_people_type_it() {
    let code = user_code().expect("random");
    assert_eq!((code.len(), code.as_bytes()[4]), (9, b'-'));
    assert_eq!(typed(&code.to_lowercase().replace('-', " ")).as_deref(), Some(code.as_str()));
    assert_eq!(typed("wdjb mjht").as_deref(), Some("WDJB-MJHT"));
    for wrong in ["", "WDJB-MJH", "WDJB-MJHTT", "WDJA-MJHT", "WDJB-MJH0", "\u{130}DJB-MJHT"] {
        assert_eq!(typed(wrong), None, "{wrong}");
    }
}

#[test]
fn parameters_are_read_once_and_strictly() {
    let params = Params::read("a=1&b=%2Fx%20y+z&c=&a=2&d").expect("form");
    assert_eq!((params.one("a"), params.one("b")), (Err(Twice), Ok(Some("/x y z"))));
    assert_eq!((params.one("c"), params.one("d"), params.one("e")), (Ok(None), Ok(None), Ok(None)));
    assert!(params.doubled("") && !params.doubled("a"));
    for bad in ["a=%", "a=%2", "a=%zz", "a=%ff", "a=%0d%0aLocation:x", "%00=1"] {
        assert!(Params::read(bad).is_none(), "{bad}");
    }
    let text = "a b&c=d/\u{e9}?#%+";
    assert_eq!(Params::read(&format!("x={}", encoded(text))).expect("form").one("x"), Ok(Some(text)));
    assert!(rules::local("/login?x=1") && !rules::local("//x") && !rules::local("/\\x"));
}
