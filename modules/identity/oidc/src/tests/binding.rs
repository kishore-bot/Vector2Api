//! `dpop` of a provider: what the engine asks for with a token.

use v2_sdk::Val;

use crate::settings::Dpop;
use crate::verify::binding;

const KEY: &str = "0ZcOCORZNYy-DWpqq30jZyJGHTN0d2HglBV3uiguA4I";

#[test]
fn a_bound_token_is_never_taken_without_its_proof() {
    let key = || Some(KEY.to_owned());
    assert_eq!(binding(Dpop::Off, None).ok(), Some(Val::Null));
    assert!(binding(Dpop::Off, key()).is_err());
    for mode in [Dpop::Optional, Dpop::Required] {
        assert_eq!(binding(mode, key()).ok(), Some(Val::from(KEY)));
    }
    assert_eq!(binding(Dpop::Optional, None).ok(), Some(Val::Null));
    assert_eq!(binding(Dpop::Required, None).ok(), Some(Val::Bool(true)));
}
