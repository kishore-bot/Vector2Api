//! Each check broken once.

use crate::{Accepted, Address, ClientKey, Claims, Expect, Fault, MAX_PROOF, NONCE_LIFE, NonceKey, b64, check, token_hash};

const NOW: i64 = 1_800_000_000;
const TOKEN: &[u8] = b"an.access.token";

pub(super) fn claims(url: &'static str) -> Claims<'static> {
    Claims { method: "GET", url, token: Some(TOKEN), nonce: None, now: NOW }
}

struct Case {
    key: ClientKey,
    origins: Vec<String>,
    jkt: String,
}

impl Case {
    fn new() -> Self {
        let key = ClientKey::new().unwrap();
        let jkt = key.thumbprint();
        Self { key, origins: vec!["https://api.example.com".into()], jkt }
    }

    fn expect<'a>(&'a self, now: i64, nonce: Option<&'a NonceKey>) -> Expect<'a> {
        Expect {
            method: "GET",
            address: Address::Public(&self.origins),
            path: "/orders",
            token: Some(TOKEN),
            bound: Some(&self.jkt),
            now,
            nonce,
        }
    }

    fn run(&self, proof: &str) -> Result<Accepted, Fault> {
        check(proof.as_bytes(), &self.expect(NOW, None))
    }

    fn header(&self) -> String {
        format!(r#"{{"typ":"dpop+jwt","alg":"ES256","jwk":{}}}"#, self.key.jwk())
    }

    fn body(&self) -> String {
        format!(
            r#"{{"jti":"j1","htm":"GET","htu":"https://api.example.com/orders","iat":{NOW},"ath":"{}"}}"#,
            token_hash(TOKEN)
        )
    }

    /// The proof with one part of the header or body replaced.
    fn changed(&self, from: &str, to: &str) -> Result<Accepted, Fault> {
        let (header, body) = (self.header(), self.body());
        assert!(header.contains(from) || body.contains(from), "{from}");
        let proof = self.key.sign(&header.replace(from, to), &body.replace(from, to)).unwrap();
        self.run(&proof)
    }
}

#[test]
fn a_good_proof_passes() {
    let case = Case::new();
    let proof = case.key.proof(&claims("https://api.example.com/orders")).unwrap();
    let accepted = case.run(&proof).unwrap();
    assert_eq!(accepted.jkt, case.jkt);
    assert_eq!(accepted.until, NOW + 61);
    // Another proof of the same key has another name.
    let second = case.key.proof(&claims("https://api.example.com/orders")).unwrap();
    assert_ne!(case.run(&second).unwrap().once, accepted.once);
    // The query and the fragment do not count, and the address is normalised.
    case.changed("https://api.example.com/orders", "HTTPS://Api.Example.Com:443/orders?a=1#b").unwrap();
}

#[test]
fn every_check_refuses_its_fault() {
    let case = Case::new();
    let other = ClientKey::new().unwrap();
    let wrong = |from: &str, to: &str, fault: Fault| {
        assert_eq!(case.changed(from, to).unwrap_err(), fault, "{from} -> {to}");
    };
    wrong("dpop+jwt", "JWT", Fault::Type);
    wrong("ES256", "none", Fault::Algorithm);
    wrong("ES256", "HS256", Fault::Algorithm);
    wrong("ES256", "RS256", Fault::Algorithm);
    wrong(r#""typ""#, r#""crit":["x"],"typ""#, Fault::Algorithm);
    wrong(r#""typ""#, r#""b64":false,"typ""#, Fault::Algorithm);
    wrong(r#""kty":"EC""#, r#""kty":"oct""#, Fault::Key);
    wrong(r#""crv":"P-256""#, r#""crv":"P-384""#, Fault::Key);
    wrong(r#""kty""#, r#""d":"AAAA","kty""#, Fault::Key);
    wrong(r#""kty""#, r#""d":null,"kty""#, Fault::Key);
    wrong(r#""jti":"j1""#, r#""jti":"""#, Fault::Claims);
    wrong(r#""jti":"j1","#, "", Fault::Claims);
    wrong(r#""jti":"j1""#, &format!(r#""jti":"{}""#, "j".repeat(257)), Fault::Claims);
    wrong(r#""jti":"j1""#, r#""jti":"j1","jti":"j2""#, Fault::Claims);
    wrong(r#""htm":"GET""#, r#""htm":"POST""#, Fault::Method);
    wrong(r#""htm":"GET""#, r#""htm":"get""#, Fault::Method);
    wrong("example.com/orders", "example.com/orders2", Fault::Address);
    wrong("api.example.com", "evil.example.com", Fault::Address);
    wrong("https://api", "http://api", Fault::Address);
    wrong(&NOW.to_string(), &(NOW - 61).to_string(), Fault::Time);
    wrong(&NOW.to_string(), &(NOW + 61).to_string(), Fault::Time);
    wrong(&NOW.to_string(), "1e300", Fault::Time);
    wrong(&token_hash(TOKEN), &token_hash(b"other"), Fault::TokenHash);
    wrong(&format!(r#","ath":"{}""#, token_hash(TOKEN)), "", Fault::TokenHash);
    // A clock of the client that differs, within the window.
    case.changed(&NOW.to_string(), &(NOW - 60).to_string()).unwrap();
    case.changed(&NOW.to_string(), &(NOW + 60).to_string()).unwrap();
    // Signed by another key than the one in the header.
    let forged = other.sign(&case.header(), &case.body()).unwrap();
    assert_eq!(case.run(&forged).unwrap_err(), Fault::Signature);
    // A thief with the token and a key of his own.
    let thief = other.proof(&claims("https://api.example.com/orders")).unwrap();
    assert_eq!(case.run(&thief).unwrap_err(), Fault::Binding);
}

#[test]
fn forms_that_are_not_one_signed_jwt_are_refused() {
    let case = Case::new();
    let good = case.key.proof(&claims("https://api.example.com/orders")).unwrap();
    let parts: Vec<&str> = good.split('.').collect();
    let unsigned = format!("{}.{}.", parts[0], parts[1]);
    assert_eq!(case.run(&unsigned).unwrap_err(), Fault::Signature);
    for bad in ["", "a", "a.b", "a.b.c.d", "!.!.!", &format!("{good}, {good}"), &"a".repeat(MAX_PROOF + 1)] {
        assert_eq!(case.run(bad).unwrap_err(), Fault::Form, "{bad:.20}");
    }
    // A changed body under the old signature.
    let body = case.body().replace("j1", "j9");
    let swapped = format!("{}.{}.{}", parts[0], b64(body.as_bytes()), parts[2]);
    assert_eq!(case.run(&swapped).unwrap_err(), Fault::Signature);
}

#[test]
fn a_nonce_takes_the_place_of_the_clock_of_the_client() {
    let case = Case::new();
    let key = NonceKey::from_secret(b"one secret of all workers");
    let other = NonceKey::from_secret(b"another secret");
    let nonce = key.make(NOW);
    let proof = |nonce: Option<&str>, iat: i64| {
        let claims = Claims { nonce, now: iat, ..claims("https://api.example.com/orders") };
        case.key.proof(&claims).unwrap()
    };
    let run = |proof: &str, now: i64| check(proof.as_bytes(), &case.expect(now, Some(&key)));
    // The clock of the client is a day wrong: the nonce counts.
    let accepted = run(&proof(Some(&nonce), NOW - 86_400), NOW).unwrap();
    assert_eq!(accepted.until, NOW + NONCE_LIFE + 1);
    run(&proof(Some(&nonce), NOW), NOW + NONCE_LIFE).unwrap();
    // A machine whose clock is a little behind the one that made the nonce.
    run(&proof(Some(&nonce), NOW), NOW - 30).unwrap();
    for (nonce, now) in [
        (None, NOW),
        (Some(nonce.clone()), NOW + NONCE_LIFE + 1),
        (Some(nonce.clone()), NOW - 31),
        (Some(other.make(NOW)), NOW),
        (Some("made-up".into()), NOW),
        (Some(key.make(i64::MAX)), NOW),
    ] {
        assert_eq!(run(&proof(nonce.as_deref(), NOW), now).unwrap_err(), Fault::Nonce, "{now}");
    }
}

#[test]
fn in_dev_only_an_address_of_this_computer_counts() {
    let case = Case::new();
    let run = |url: &'static str| {
        let proof = case.key.proof(&claims(url)).unwrap();
        check(proof.as_bytes(), &Expect { address: Address::ThisComputer, ..case.expect(NOW, None) }).map(drop)
    };
    run("https://localhost:8443/orders").unwrap();
    run("http://127.0.0.1/orders").unwrap();
    run("https://[::1]:9/orders").unwrap();
    for other in ["https://api.example.com/orders", "https://localhost.evil.example/orders", "https://localhost/other"] {
        assert_eq!(run(other).unwrap_err(), Fault::Address, "{other}");
    }
}
