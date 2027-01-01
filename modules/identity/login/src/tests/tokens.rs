//! Access tokens: the algorithm is ours, whatever the header says.

use crate::rules::access::{Signer, Subject, new_key};
use crate::secret::Secret;

fn signer(key: &Secret, previous: Option<&Secret>) -> Signer {
    Signer::new(key, previous, 900, "shop", None).expect("signer")
}

fn token(signer: &Signer) -> String {
    let permissions = ["orders:read".to_owned()];
    let who = Subject { user: "user", tenant: "acme", permissions: &permissions, epoch: 0, sid: "s", authenticated: None, key: None, client: None };
    signer.sign(&who, 1000, 60).expect("token").expose().to_owned()
}

fn with_header(token: &str, header: &str) -> String {
    let (_, rest) = token.split_once('.').expect("parts");
    format!("{}.{rest}", crate::crypto::b64(header.as_bytes()))
}

#[test]
fn a_token_says_who_until_it_expires() {
    let signer = signer(&new_key().expect("key"), None);
    let token = token(&signer);
    let claims = signer.verify(&token, 1001).expect("good");
    assert_eq!((claims.sub.as_str(), claims.tenant.as_str(), claims.exp), ("user", "acme", 1060));
    assert!(signer.verify(&token, 1060).is_none(), "expired");
    assert!(signer.verify(&token, 800).is_none(), "made far in the future");
}

#[test]
fn the_header_chooses_nothing() {
    let signer = signer(&new_key().expect("key"), None);
    let good = token(&signer);
    let kid = String::from_utf8(crate::crypto::unb64(good.split('.').next().expect("header")).expect("b64"))
        .expect("text");
    let kid = kid.split("\"kid\":\"").nth(1).and_then(|k| k.split('"').next()).expect("kid").to_owned();
    for header in [
        format!("{{\"alg\":\"none\",\"typ\":\"at+jwt\",\"kid\":\"{kid}\"}}"),
        format!("{{\"alg\":\"HS256\",\"typ\":\"at+jwt\",\"kid\":\"{kid}\"}}"),
        format!("{{\"alg\":\"ES256\",\"typ\":\"JWT\",\"kid\":\"{kid}\"}}"),
        "{\"alg\":\"ES256\",\"typ\":\"at+jwt\",\"kid\":\"other\"}".to_owned(),
        format!("{{\"alg\":\"ES256\",\"typ\":\"at+jwt\",\"kid\":\"{kid}\",\"jwk\":{{}}}}"),
    ] {
        assert!(signer.verify(&with_header(&good, &header), 1001).is_none(), "{header}");
    }
    let unsigned = format!("{}.", good.rsplit_once('.').expect("parts").0);
    assert!(signer.verify(&unsigned, 1001).is_none());
}

#[test]
fn a_changed_token_and_a_token_of_another_key_are_refused() {
    let one = signer(&new_key().expect("key"), None);
    let other = signer(&new_key().expect("key"), None);
    let good = token(&one);
    assert!(other.verify(&good, 1001).is_none());
    let mut parts: Vec<&str> = good.split('.').collect();
    let changed = crate::crypto::b64(b"{\"iss\":\"vector2-login\",\"aud\":\"shop\",\"sub\":\"boss\",\"tenant\":\"acme\",\"iat\":1000,\"exp\":1060,\"permissions\":[]}");
    parts[1] = &changed;
    assert!(one.verify(&parts.join("."), 1001).is_none());
}

#[test]
fn the_previous_key_still_verifies() {
    let old = new_key().expect("key");
    let new = new_key().expect("key");
    let before = token(&signer(&old, None));
    assert!(signer(&new, Some(&old)).verify(&before, 1001).is_some());
    assert!(signer(&new, None).verify(&before, 1001).is_none());
}
