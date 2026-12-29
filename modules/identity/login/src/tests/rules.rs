//! The rules without a store, with the vectors of the official texts.

use argon2::{Algorithm, Argon2, AssociatedData, ParamsBuilder, Version};

use crate::rules::password::{self, Cost, MEMORY_KIB, ROUNDS};
use crate::rules::{lockout, seal, totp, username};
use crate::secret::Secret;

const COST: Cost = Cost { memory_kib: MEMORY_KIB, rounds: ROUNDS };

#[test]
fn argon2id_as_in_rfc_9106() {
    let mut params = ParamsBuilder::new();
    params.m_cost(32).t_cost(3).p_cost(4).output_len(32);
    params.data(AssociatedData::new(&[4; 12]).expect("data"));
    let params = params.build().expect("params");
    let argon = Argon2::new_with_secret(&[3; 8], Algorithm::Argon2id, Version::V0x13, params).expect("secret");
    let mut tag = [0; 32];
    argon.hash_password_into(&[1; 32], &[2; 16], &mut tag).expect("hash");
    assert_eq!(
        crate::crypto::hex(&tag),
        "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659"
    );
}

#[test]
fn a_hash_checks_its_password_only() {
    let stored = password::hash("correct horse battery", COST).expect("hash");
    assert!(stored.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
    let right = password::check("correct horse battery", &stored, COST);
    assert!(right.matches && !right.rehash);
    assert!(!password::check("correct horse batterY", &stored, COST).matches);
    let raised = Cost { rounds: 3, ..COST };
    assert!(password::check("correct horse battery", &stored, raised).rehash);
}

#[test]
fn a_scrypt_hash_of_1_0_0_is_read_and_is_due() {
    // Made with `hashlib.scrypt` and the parameters of 1.0.0.
    let stored = "scrypt$32768$8$1$AAECAwQFBgcICQoLDA0ODw==$xy6UCICz8Vv/P6JqOkkUD4DOmhxN0tXSe6sQAUBxupQ=";
    let checked = password::check("correct horse battery", stored, COST);
    assert!(checked.matches && checked.rehash);
    assert!(!password::check("wrong horse battery", stored, COST).matches);
}

#[test]
fn a_damaged_or_too_expensive_hash_never_matches() {
    for stored in [
        "",
        "plain",
        "$argon2id$v=19$m=99999999,t=2,p=1$c2FsdHNhbHQ$AAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "scrypt$1048576$8$1$AAECAwQFBgcICQoLDA0ODw==$xy6UCICz8Vv/P6JqOkkUD4DOmhxN0tXSe6sQAUBxupQ=",
    ] {
        assert!(!password::check("correct horse battery", stored, COST).matches);
    }
}

#[test]
fn password_rules() {
    assert!(password::check_policy("short").is_err());
    assert!(password::check_policy("twelve chars").is_ok());
    assert!(password::check_policy(&"a".repeat(1025)).is_err());
}

#[test]
fn usernames_have_one_stored_form() {
    assert_eq!(username::normalize("  Ann@Example.ORG ").as_deref(), Some("ann@example.org"));
    assert_eq!(username::normalize("Straße").as_deref(), Some("strasse"));
    for bad in ["", " ", "-ann", "ann lee", "a\u{0}b"] {
        assert_eq!(username::normalize(bad), None, "{bad:?}");
    }
    assert_eq!(username::normalize(&"a".repeat(65)), None);
}

#[test]
fn totp_as_in_rfc_6238() {
    let secret = b"12345678901234567890";
    for (time, code) in [
        (59, 94_287_082),
        (1_111_111_109, 7_081_804),
        (1_111_111_111, 14_050_471),
        (1_234_567_890, 89_005_924),
        (2_000_000_000, 69_279_037),
        (20_000_000_000, 65_353_130),
    ] {
        assert_eq!(totp::code_at(secret, time / totp::PERIOD, 8), code, "at {time}");
    }
}

#[test]
fn a_totp_step_counts_once_and_only_near_now() {
    let secret = b"12345678901234567890";
    assert_eq!(totp::matching_step(secret, "287082", 59, 0), Some(1));
    assert_eq!(totp::matching_step(secret, "287082", 59, 1), None);
    assert_eq!(totp::matching_step(secret, "287082", 200, 0), None);
    assert_eq!(totp::matching_step(secret, "28708", 59, 0), None);
    assert_eq!(totp::base32(secret), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
}

#[test]
fn a_sealed_secret_opens_only_where_it_belongs_and_with_its_key() {
    let key = Secret::new("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=".into());
    let other = Secret::new("Hx4dHBsaGRgXFhUUExIREA8ODQwLCgkIBwYFBAMCAQA=".into());
    let sealer = seal::Sealer::new(&key, None).expect("key");
    let sealed = sealer.seal(b"secret", "totp:a").expect("sealed");
    assert_eq!(sealer.open(&sealed, "totp:a").expect("open").as_slice(), b"secret");
    assert!(sealer.open(&sealed, "totp:b").is_none());
    assert!(seal::Sealer::new(&other, None).expect("key").open(&sealed, "totp:a").is_none());
    let rotated = seal::Sealer::new(&other, Some(&key)).expect("keys");
    assert!(rotated.open(&sealed, "totp:a").is_some());
}

#[test]
fn a_secret_is_not_printed() {
    let secret = Secret::new("hunter2hunter2".into());
    assert!(!format!("{secret:?}").contains("hunter2"));
}

#[test]
fn the_lock_grows_and_has_a_top() {
    let policy = lockout::PAIR;
    assert_eq!(lockout::delay(policy, 4), 0);
    assert_eq!(lockout::delay(policy, 5), 60);
    assert_eq!(lockout::delay(policy, 6), 120);
    assert_eq!(lockout::delay(policy, 500), policy.most);
}
