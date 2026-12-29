//! What a module says about the start of the app and about callers: `[auth]`,
//! `ready` and `prepare` in module.toml.

use toml::{Table, Value};
use v2_security::guarded_name;

use crate::error::LoadError;

/// `[auth]`: the module says who the caller of a request is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthSpec {
    /// The service that turns a token into a caller, such as `identity.verify/1`.
    pub verify: String,
    /// The cookie that also holds the token, such as `__Host-access`.
    pub cookie: Option<String>,
    /// The service that says what an account may do today, such as
    /// `auth.rights/1`. Work that runs later keeps no more than that.
    pub rights: Option<String>,
    /// The keys of the module's section that are no secret and say how one
    /// signs in. `engine.auth/1` gives their values to a module that describes
    /// the app.
    pub tells: Vec<String>,
}

pub(crate) fn auth(root: &Table, place: &str, gives: &[String]) -> Result<Option<AuthSpec>, LoadError> {
    let fail = |message: String| LoadError::Manifest {
        place: place.into(),
        message,
    };
    let Some(value) = root.get("auth") else {
        return Ok(None);
    };
    let table = value
        .as_table()
        .ok_or_else(|| fail("auth must be an [auth] table".into()))?;
    let known = |key: &str| matches!(key, "verify" | "cookie" | "rights" | "tells");
    if let Some(key) = table.keys().find(|key| !known(key)) {
        let message = format!("[auth] has {key}, which is not a setting of it. Use verify, cookie, rights and tells.");
        return Err(fail(message));
    }
    let verify = table
        .get("verify")
        .and_then(Value::as_str)
        .ok_or_else(|| fail("[auth] needs verify, such as verify = \"identity.verify/1\"".into()))?;
    given(verify, "[auth] verify", gives, &fail)?;
    let cookie = match table.get("cookie") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|name| guarded_name(name))
                .ok_or_else(|| {
                    fail("[auth] cookie must be a cookie name that starts with __Host- or __Secure-, such as __Host-access".into())
                })?
                .to_owned(),
        ),
    };
    let rights = match table.get("rights") {
        None => None,
        Some(value) => {
            let name = value
                .as_str()
                .ok_or_else(|| fail("[auth] rights must be the name of a service, as a text".into()))?;
            given(name, "[auth] rights", gives, &fail)?;
            Some(name.to_owned())
        }
    };
    let tells = match table.get("tells") {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .and_then(|keys| keys.iter().map(|key| key.as_str().map(str::to_owned)).collect())
            .ok_or_else(|| fail("[auth] tells must be a list of setting names".into()))?,
    };
    Ok(Some(AuthSpec {
        tells,
        rights,
        verify: verify.to_owned(),
        cookie,
    }))
}

/// `ready` or `prepare`: a service that the engine calls at a start. It stands in
/// `[module]`, or above it at the top of the file.
pub(crate) fn start_service(
    root: &Table,
    module: &Table,
    key: &str,
    place: &str,
    gives: &[String],
) -> Result<Option<String>, LoadError> {
    let fail = |message: String| LoadError::Manifest {
        place: place.into(),
        message,
    };
    let value = match (module.get(key), root.get(key)) {
        (Some(_), Some(_)) => return Err(fail(format!("{key} is set twice. Keep one."))),
        (Some(value), None) | (None, Some(value)) => value,
        (None, None) => return Ok(None),
    };
    let name = value
        .as_str()
        .ok_or_else(|| fail(format!("{key} must be the name of a service, as a text")))?;
    given(name, key, gives, &fail)?;
    Ok(Some(name.to_owned()))
}

fn given(
    name: &str,
    what: &str,
    gives: &[String],
    fail: &impl Fn(String) -> LoadError,
) -> Result<(), LoadError> {
    if gives.iter().any(|service| service == name) {
        return Ok(());
    }
    Err(fail(format!(
        "{what} names {name}, which this module does not give. Add it to gives."
    )))
}

#[cfg(test)]
mod tests {
    use crate::manifest::parse;

    const HEAD: &str = "[module]\nname = \"a\"\nabout = \"x\"\ngives = [\"v/1\", \"r/1\"]\n";

    #[test]
    fn reads_auth_ready_and_prepare() {
        let text = format!("prepare = \"r/1\"\n{HEAD}ready = \"r/1\"\n[auth]\nverify = \"v/1\"\ncookie = \"__Host-access\"\nrights = \"r/1\"\n");
        let found = parse(&text, "module.toml").expect("valid");
        let auth = found.auth.expect("auth");
        assert_eq!((&*auth.verify, auth.cookie.as_deref()), ("v/1", Some("__Host-access")));
        assert_eq!(auth.rights.as_deref(), Some("r/1"));
        assert_eq!(found.ready.as_deref(), Some("r/1"));
        assert_eq!(found.prepare.as_deref(), Some("r/1"));
    }

    #[test]
    fn refuses_a_service_it_does_not_give_and_an_unguarded_cookie() {
        for added in [
            "[auth]\nverify = \"other/1\"\n",
            "[auth]\ncookie = \"__Host-a\"\n",
            "[auth]\nverify = \"v/1\"\ncookie = \"access\"\n",
            "[auth]\nverify = \"v/1\"\nmore = 1\n",
            "[auth]\nverify = \"v/1\"\nrights = \"other/1\"\n",
            "[auth]\nverify = \"v/1\"\nrights = 1\n",
            "ready = \"other/1\"\n",
            "prepare = 1\n",
        ] {
            assert!(parse(&format!("{HEAD}{added}"), "module.toml").is_err(), "{added}");
        }
    }
}
