//! Bounded verification of configured OIDC access tokens.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::signature;
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use v2_core::{Identity, MAX_PERMISSIONS, valid_permission};

const MAX_TOKEN: usize = 8192;
const MAX_JWKS: usize = 256 * 1024;
const MAX_KEYS: usize = 64;
const MAX_IDENTIFIER: usize = 256;
const INVALID_CONFIG: &str =
    "Check issuer, audience, algorithms, clock skew, JWKS max age and claim names";
const INVALID_JWKS: &str = "Check the issuer's JWKS response and public signing keys";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Algorithm {
    RS256,
    ES256,
}

impl Algorithm {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "RS256" => Some(Self::RS256),
            "ES256" => Some(Self::ES256),
            _ => None,
        }
    }
}

enum Key {
    Rsa { n: Vec<u8>, e: Vec<u8> },
    Ec([u8; 65]),
}

impl Key {
    fn verifies(&self, alg: Algorithm, message: &[u8], sig: &[u8]) -> bool {
        match (self, alg) {
            (Self::Rsa { n, e }, Algorithm::RS256) => signature::RsaPublicKeyComponents { n, e }
                .verify(&signature::RSA_PKCS1_2048_8192_SHA256, message, sig)
                .is_ok(),
            (Self::Ec(point), Algorithm::ES256) => {
                signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, point)
                    .verify(message, sig)
                    .is_ok()
            }
            _ => false,
        }
    }
}

struct JwtObject(HashMap<String, Value>);

impl<'de> Deserialize<'de> for JwtObject {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;

        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = JwtObject;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JWT object with unique names")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<JwtObject, M::Error> {
                let mut fields = HashMap::new();
                while let Some((name, value)) = map.next_entry()? {
                    if fields.insert(name, value).is_some() {
                        return Err(de::Error::custom("duplicate JWT field name"));
                    }
                }
                Ok(JwtObject(fields))
            }
        }

        deserializer.deserialize_map(ObjectVisitor)
    }
}

fn includes_audience(value: &Value, audience: &str) -> bool {
    match value {
        Value::String(value) => value == audience,
        Value::Array(values) => {
            values.iter().all(Value::is_string)
                && values.iter().any(|value| value.as_str() == Some(audience))
        }
        _ => false,
    }
}

fn permissions(claim: Option<&Value>) -> Option<Vec<String>> {
    let names: Vec<&str> = match claim {
        None => return Some(Vec::new()),
        Some(Value::String(value)) => value
            .split(' ')
            .filter(|name| !name.is_empty())
            .take(MAX_PERMISSIONS + 1)
            .collect(),
        Some(Value::Array(values)) if values.len() <= MAX_PERMISSIONS => {
            values.iter().map(Value::as_str).collect::<Option<_>>()?
        }
        _ => return None,
    };
    (names.len() <= MAX_PERMISSIONS && names.iter().all(|name| valid_permission(name)))
        .then(|| names.into_iter().map(str::to_owned).collect())
}

#[derive(Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct Jwk {
    kty: String,
    #[serde(default, deserialize_with = "present")]
    kid: Option<String>,
    #[serde(default, deserialize_with = "present")]
    alg: Option<String>,
    #[serde(default, rename = "use", deserialize_with = "present")]
    use_: Option<String>,
    #[serde(default, deserialize_with = "present")]
    key_ops: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    crv: Option<String>,
    #[serde(default, deserialize_with = "present")]
    n: Option<String>,
    #[serde(default, deserialize_with = "present")]
    e: Option<String>,
    #[serde(default, deserialize_with = "present")]
    x: Option<String>,
    #[serde(default, deserialize_with = "present")]
    y: Option<String>,
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

fn valid_identifier(value: &str) -> bool {
    value.len() <= MAX_IDENTIFIER
        && !value.trim().is_empty()
        && !value.chars().any(char::is_control)
}

fn decode_field(field: Option<String>) -> Result<Vec<u8>, &'static str> {
    URL_SAFE_NO_PAD
        .decode(field.ok_or(INVALID_JWKS)?)
        .map_err(|_| INVALID_JWKS)
}

impl Jwk {
    fn signing_key(self, algorithms: &[Algorithm]) -> Result<Option<(String, Key)>, &'static str> {
        let Some(kid) = self.kid else {
            return Ok(None);
        };
        if self.use_.as_deref().is_some_and(|value| value != "sig")
            || self.key_ops.as_deref().is_some_and(|ops| ops != ["verify"])
        {
            return Ok(None);
        }
        let key = match (self.kty.as_str(), self.alg.as_deref(), self.crv.as_deref()) {
            ("RSA", None | Some("RS256"), None) if algorithms.contains(&Algorithm::RS256) => {
                let n = decode_field(self.n)?;
                let e = decode_field(self.e)?;
                if !(256..=1024).contains(&n.len())
                    || n[0] == 0
                    || (n.len() == 256 && n[0] < 128)
                    || !(1..=5).contains(&e.len())
                    || e[0] == 0
                {
                    return Err(INVALID_JWKS);
                }
                Key::Rsa { n, e }
            }
            ("EC", None | Some("ES256"), Some("P-256"))
                if algorithms.contains(&Algorithm::ES256) =>
            {
                let x = decode_field(self.x)?;
                let y = decode_field(self.y)?;
                if x.len() != 32 || y.len() != 32 {
                    return Err(INVALID_JWKS);
                }
                let mut point = [0; 65];
                point[0] = 4;
                point[1..33].copy_from_slice(&x);
                point[33..].copy_from_slice(&y);
                Key::Ec(point)
            }
            _ => return Ok(None),
        };
        if !valid_identifier(&kid) {
            return Err(INVALID_JWKS);
        }
        Ok(Some((kid, key)))
    }
}

struct KeySet {
    keys: HashMap<String, Key>,
    installed: Instant,
}

pub(crate) struct Verifier {
    issuer: String,
    audience: String,
    tenant_claim: String,
    user_claim: String,
    permissions_claim: String,
    algorithms: Vec<Algorithm>,
    clock_skew: u64,
    max_age: Duration,
    key_set: RwLock<Option<Arc<KeySet>>>,
    refresh: AtomicBool,
}

impl Verifier {
    /// Start with an empty key set and an explicit asymmetric algorithm allowlist.
    pub(crate) fn new(
        issuer: String,
        audience: String,
        algorithms: Vec<String>,
        clock_skew: u64,
        max_age: u64,
        claim_names: [String; 3],
    ) -> Result<Self, &'static str> {
        let [tenant_claim, user_claim, permissions_claim] = claim_names;
        if issuer.trim().is_empty()
            || audience.trim().is_empty()
            || algorithms.is_empty()
            || algorithms.len() > 2
            || clock_skew > 60
            || max_age == 0
            || !valid_identifier(&tenant_claim)
            || !valid_identifier(&user_claim)
            || !valid_identifier(&permissions_claim)
        {
            return Err(INVALID_CONFIG);
        }
        let mut allowed = Vec::with_capacity(algorithms.len());
        for name in algorithms {
            let algorithm = Algorithm::from_name(&name).ok_or(INVALID_CONFIG)?;
            if allowed.contains(&algorithm) {
                return Err(INVALID_CONFIG);
            }
            allowed.push(algorithm);
        }
        Ok(Self {
            issuer,
            audience,
            tenant_claim,
            user_claim,
            permissions_claim,
            algorithms: allowed,
            clock_skew,
            max_age: Duration::from_secs(max_age),
            key_set: RwLock::new(None),
            refresh: AtomicBool::new(false),
        })
    }

    /// Validate and replace the complete provider snapshot atomically.
    pub(crate) fn replace(&self, jwks: &[u8]) -> Result<(), &'static str> {
        if jwks.len() > MAX_JWKS {
            return Err(INVALID_JWKS);
        }
        let jwks: Jwks = serde_json::from_slice(jwks).map_err(|_| INVALID_JWKS)?;
        if jwks.keys.len() > MAX_KEYS {
            return Err(INVALID_JWKS);
        }
        let mut keys = HashMap::with_capacity(jwks.keys.len());
        for jwk in jwks.keys {
            if let Some((kid, key)) = jwk.signing_key(&self.algorithms)?
                && keys.insert(kid, key).is_some()
            {
                return Err(INVALID_JWKS);
            }
        }
        let mut key_set = self.key_set.write().map_err(|_| INVALID_JWKS)?;
        *key_set = Some(Arc::new(KeySet {
            keys,
            installed: Instant::now(),
        }));
        Ok(())
    }

    /// Verify a compact token and return the configured identity and permissions.
    pub(crate) fn verify(&self, token: &[u8]) -> Option<Identity> {
        if token.len() > MAX_TOKEN {
            return None;
        }
        let mut segments = token.split(|b| *b == b'.');
        let header = segments.next()?;
        let payload = segments.next()?;
        let sig = segments.next()?;
        if segments.next().is_some() {
            return None;
        }
        let signed = &token[..header.len() + 1 + payload.len()];
        let JwtObject(header) =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header).ok()?).ok()?;
        let algorithm = Algorithm::from_name(header.get("alg")?.as_str()?)?;
        let kid = header.get("kid")?.as_str()?;
        if !self.algorithms.contains(&algorithm)
            || !valid_identifier(kid)
            || ["crit", "jku", "jwk", "x5u", "x5c"]
                .iter()
                .any(|field| header.contains_key(*field))
            || header
                .get("b64")
                .is_some_and(|value| value.as_bool() != Some(true))
            || header.get("typ").is_some_and(|typ| {
                !["JWT", "at+jwt", "application/at+jwt"]
                    .iter()
                    .any(|allowed| {
                        typ.as_str()
                            .is_some_and(|typ| typ.eq_ignore_ascii_case(allowed))
                    })
            })
        {
            return None;
        }
        let signature = URL_SAFE_NO_PAD.decode(sig).ok()?;
        if match algorithm {
            Algorithm::RS256 => !(256..=1024).contains(&signature.len()),
            Algorithm::ES256 => signature.len() != 64,
        } {
            return None;
        }
        let JwtObject(claims) =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
        let expiration = claims.get("exp")?.as_u64()?;
        let not_before = match claims.get("nbf") {
            Some(value) => Some(value.as_u64()?),
            None => None,
        };
        let subject = claims.get("sub")?.as_str()?;
        let tenant = claims.get(&self.tenant_claim)?.as_str()?;
        let user = claims.get(&self.user_claim)?.as_str()?;
        if claims.get("iss")?.as_str()? != self.issuer
            || !includes_audience(claims.get("aud")?, &self.audience)
            || !valid_identifier(subject)
            || !valid_identifier(tenant)
            || !valid_identifier(user)
        {
            return None;
        }
        let current = self.key_set.read().ok()?.clone();
        let found = current
            .as_deref()
            .filter(|set| set.installed.elapsed() < self.max_age)
            .and_then(|set| set.keys.get(kid).map(|key| (set, key)));
        let Some((set, key)) = found else {
            self.refresh.store(true, Ordering::Relaxed);
            return None;
        };
        if !key.verifies(algorithm, signed, &signature) {
            return None;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        if set.installed.elapsed() >= self.max_age
            || expiration <= now
            || not_before.is_some_and(|not_before| {
                not_before > now.saturating_add(self.clock_skew) || not_before >= expiration
            })
        {
            return None;
        }
        Some(Identity {
            tenant: tenant.to_owned(),
            user_id: user.to_owned(),
            permissions: permissions(claims.get(&self.permissions_claim))?,
            cap: None,
        })
    }

    /// Consume the coalesced request to refresh for a missing or expired key.
    pub(crate) fn take_refresh(&self) -> bool {
        self.refresh.swap(false, Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
    use serde_json::{Value, json};

    use super::*;

    const ISSUER: &str = "https://issuer.example";
    const AUDIENCE: &str = "orders";

    fn verifier() -> Verifier {
        Verifier::new(
            ISSUER.into(),
            AUDIENCE.into(),
            vec!["ES256".into(), "RS256".into()],
            20,
            60,
            ["tenant".into(), "sub".into(), "permissions".into()],
        )
        .unwrap()
    }

    fn key(kid: &str) -> (EcdsaKeyPair, Value) {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        let point = pair.public_key().as_ref();
        let jwk = json!({
            "kid": kid, "kty": "EC", "crv": "P-256", "use": "sig", "key_ops": ["verify"],
            "x": URL_SAFE_NO_PAD.encode(&point[1..33]),
            "y": URL_SAFE_NO_PAD.encode(&point[33..])
        });
        (pair, jwk)
    }

    fn header(kid: &str) -> Value {
        json!({"alg": "ES256", "kid": kid, "typ": "at+jwt"})
    }

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn claims() -> Value {
        let now = now();
        json!({
            "iss": ISSUER, "aud": AUDIENCE, "exp": now + 300, "nbf": now - 1,
            "tenant": "tenant-a", "sub": "alice"
        })
    }

    fn sign(pair: &EcdsaKeyPair, header: &str, claims: &str) -> String {
        let signed = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header),
            URL_SAFE_NO_PAD.encode(claims)
        );
        let signature = pair.sign(&SystemRandom::new(), signed.as_bytes()).unwrap();
        format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature.as_ref()))
    }

    #[test]
    fn jwt_checks_signature_claims_and_header() {
        let verifier = verifier();
        let (pair, jwk) = key("one");
        let (other, _) = key("other");
        let header = header("one");
        let claims = claims();
        verifier
            .replace(json!({"keys": [jwk]}).to_string().as_bytes())
            .unwrap();
        let verify = |pair, header: &Value, claims: &Value| {
            verifier.verify(sign(pair, &header.to_string(), &claims.to_string()).as_bytes())
        };
        let identity = Some(Identity {
            tenant: "tenant-a".into(),
            user_id: "alice".into(),
            permissions: Vec::new(),
            cap: None,
        });
        assert_eq!(verify(&pair, &header, &claims), identity);
        assert_eq!(verify(&other, &header, &claims), None);
        assert!(!verifier.take_refresh());

        let mut extra_audience = claims.clone();
        extra_audience["aud"] = json!(["another", AUDIENCE]);
        assert_eq!(verify(&pair, &header, &extra_audience), identity);
        extra_audience["nbf"] = json!(now() + 10);
        assert_eq!(verify(&pair, &header, &extra_audience), identity);

        for (field, value) in [
            ("iss", json!("https://other.example")),
            ("aud", json!(["other"])),
            ("aud", json!([AUDIENCE, 1])),
            ("exp", json!(now())),
            ("nbf", json!(now() + 60)),
            ("exp", json!("9999999999")),
            ("nbf", json!(1.5)),
            ("nbf", json!(null)),
            ("tenant", json!("")),
            ("sub", json!("a".repeat(257))),
        ] {
            let mut changed = claims.clone();
            changed[field] = value;
            assert_eq!(verify(&pair, &header, &changed), None, "{field}");
        }
        for field in ["iss", "aud", "exp", "tenant", "sub"] {
            let mut changed = claims.clone();
            changed.as_object_mut().unwrap().remove(field);
            assert_eq!(verify(&pair, &header, &changed), None, "{field}");
        }
        let mut no_nbf = claims.clone();
        no_nbf.as_object_mut().unwrap().remove("nbf");
        assert_eq!(verify(&pair, &header, &no_nbf), identity);

        for (field, value) in [
            ("alg", json!("none")),
            ("alg", json!("HS256")),
            ("jku", json!("https://other.example/jwks")),
            ("jwk", json!({})),
            ("x5u", json!("https://other.example/cert")),
            ("x5c", json!([])),
            ("crit", json!(null)),
            ("b64", json!(false)),
            ("typ", json!(null)),
        ] {
            let mut changed = header.clone();
            changed[field] = value;
            assert_eq!(verify(&pair, &changed, &claims), None, "{field}");
        }
        let mut extra_header = header.clone();
        extra_header["cty"] = json!("application/json");
        extra_header["b64"] = json!(true);
        assert_eq!(verify(&pair, &extra_header, &claims), identity);

        let duplicate_header = r#"{"alg":"ES256","kid":"unknown","kid":"one"}"#;
        assert_eq!(
            verifier.verify(sign(&pair, duplicate_header, &claims.to_string()).as_bytes()),
            None
        );
        let duplicate_claims = claims.to_string().replacen('{', r#"{"tenant":"other","#, 1);
        assert_eq!(
            verifier.verify(sign(&pair, &header.to_string(), &duplicate_claims).as_bytes()),
            None
        );
        let duplicate_unknown = claims
            .to_string()
            .replacen('{', r#"{"foo":0,"f\u006fo":1,"#, 1);
        assert_eq!(
            verifier.verify(sign(&pair, &header.to_string(), &duplicate_unknown).as_bytes()),
            None
        );
        let mut oversized_claims = claims.clone();
        oversized_claims["extra"] = json!("x".repeat(MAX_TOKEN));
        assert_eq!(verify(&pair, &header, &oversized_claims), None);
    }

    #[test]
    fn jwt_maps_provider_identity_claims_and_still_requires_subject() {
        let tenant_claim = "https://issuer.example/my-tenant";
        let user_claim = "https://issuer.example/user-id";
        let permissions_claim = "scp";
        let verifier = Verifier::new(
            ISSUER.into(),
            AUDIENCE.into(),
            vec!["ES256".into()],
            20,
            60,
            [
                tenant_claim.into(),
                user_claim.into(),
                permissions_claim.into(),
            ],
        )
        .unwrap();
        let (pair, jwk) = key("one");
        verifier
            .replace(json!({"keys": [jwk]}).to_string().as_bytes())
            .unwrap();
        let header = header("one").to_string();
        let verify =
            |claims: &Value| verifier.verify(sign(&pair, &header, &claims.to_string()).as_bytes());
        let mut claims = claims();
        claims.as_object_mut().unwrap().remove("tenant");
        claims[tenant_claim] = json!("provider-tenant");
        claims[user_claim] = json!("provider-user");
        claims[permissions_claim] = json!("orders:read orders:create");
        claims["permissions"] = json!(["orders:admin"]);
        assert_eq!(
            verify(&claims),
            Some(Identity {
                tenant: "provider-tenant".into(),
                user_id: "provider-user".into(),
                permissions: vec!["orders:read".into(), "orders:create".into()],
                cap: None,
            })
        );
        for field in ["sub", tenant_claim, user_claim] {
            let mut missing = claims.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert_eq!(verify(&missing), None, "{field}");
            let mut invalid = claims.clone();
            invalid[field] = json!(99);
            assert_eq!(verify(&invalid), None, "{field}");
        }
    }

    #[test]
    fn jwt_permissions_are_bounded_and_require_strings() {
        let verifier = verifier();
        let (pair, jwk) = key("one");
        verifier
            .replace(json!({"keys": [jwk]}).to_string().as_bytes())
            .unwrap();
        let header = header("one").to_string();
        let verify = |claim: Value| {
            let mut claims = claims();
            claims["permissions"] = claim;
            verifier.verify(sign(&pair, &header, &claims.to_string()).as_bytes())
        };
        let allowed = verify(json!(["orders:read", "orders:create"])).unwrap();
        assert_eq!(allowed.permissions, ["orders:read", "orders:create"]);
        assert_eq!(
            verify(json!([])).map(|identity| identity.permissions),
            Some(Vec::new())
        );
        for bad in [
            json!(true),
            json!(["orders:read", 1]),
            json!([""]),
            json!(["orders:read orders:create"]),
            json!("orders:read\torders:create"),
            json!(["x".repeat(257)]),
            json!(vec!["x"; MAX_PERMISSIONS + 1]),
            json!("x ".repeat(MAX_PERMISSIONS + 1)),
        ] {
            assert_eq!(verify(bad), None);
        }
    }

    #[test]
    fn jwt_disallowed_algorithm_never_requests_a_key() {
        let verifier = Verifier::new(
            ISSUER.into(),
            AUDIENCE.into(),
            vec!["RS256".into()],
            20,
            60,
            ["tenant".into(), "sub".into(), "permissions".into()],
        )
        .unwrap();
        let (pair, jwk) = key("one");
        verifier
            .replace(json!({"keys": [jwk]}).to_string().as_bytes())
            .unwrap();
        let token = sign(&pair, &header("one").to_string(), &claims().to_string());
        assert_eq!(verifier.verify(token.as_bytes()), None);
        assert!(!verifier.take_refresh());
    }

    #[test]
    fn jwt_rotation_and_expiration_fail_closed() {
        let verifier = verifier();
        let (first, jwk_first) = key("first");
        let (second, jwk_second) = key("second");
        let claims = claims().to_string();
        let first_token = sign(&first, &header("first").to_string(), &claims);
        let second_token = sign(&second, &header("second").to_string(), &claims);
        let install =
            |keys: Vec<Value>| verifier.replace(json!({"keys": keys}).to_string().as_bytes());
        assert!(install(vec![jwk_first.clone()]).is_ok());
        assert!(verifier.verify(first_token.as_bytes()).is_some());
        for _ in 0..2 {
            assert_eq!(verifier.verify(second_token.as_bytes()), None);
        }
        assert!(verifier.take_refresh());
        assert!(!verifier.take_refresh());

        assert!(install(vec![jwk_first.clone(), jwk_first.clone()]).is_err());
        assert!(verifier.replace(&[b'x'; MAX_JWKS + 1]).is_err());
        assert!(install(vec![jwk_first; MAX_KEYS + 1]).is_err());
        assert!(verifier.verify(first_token.as_bytes()).is_some());

        assert!(install(vec![jwk_second.clone()]).is_ok());
        assert_eq!(verifier.verify(first_token.as_bytes()), None);
        assert!(verifier.verify(second_token.as_bytes()).is_some());
        {
            let mut current = verifier.key_set.write().unwrap();
            let set = Arc::get_mut(current.as_mut().unwrap()).unwrap();
            set.installed -= verifier.max_age;
        }
        assert_eq!(verifier.verify(second_token.as_bytes()), None);
        assert!(install(vec![jwk_second]).is_ok());
        assert!(verifier.verify(second_token.as_bytes()).is_some());
        assert!(install(vec![]).is_ok());
        assert_eq!(verifier.verify(second_token.as_bytes()), None);
    }
}
