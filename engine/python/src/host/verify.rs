//! Asks the modules of `[auth]` who sends a token. It runs on the network thread
//! of a request, so a module must answer at once, and what it answers is checked
//! here because a module is only half trusted. No token is ever logged.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use v2_abi::{Answer, Cell, Value, shape};
use v2_loader::{Kind, Set};
use v2_security::{
    Binding, Identity, IdentityAuthenticator, MAX_NAME, MAX_PERMISSIONS, Refusal, TokenCache, token_key,
    valid_permission,
};

/// The most modules that may say who a caller is.
pub(super) const MAX_AUTH_MODULES: usize = 4;

/// Seconds between two log lines about wrong answers, so a flood of tokens does
/// not become a flood of lines.
const LOG_EVERY: u64 = 10;

/// What a module answered, and for how long the engine may keep it.
type Found = (Identity, Duration);

pub(super) struct ModuleAuth {
    set: Weak<Set>,
    /// Module name and service number, in the order of `[modules] use`.
    doors: Box<[(Box<str>, u32)]>,
    cache: TokenCache,
    started: Instant,
    /// The second after `started` from which the next line is written.
    quiet_until: AtomicU64,
}

impl ModuleAuth {
    pub fn new(set: Weak<Set>, doors: Vec<(Box<str>, u32)>) -> Self {
        Self {
            set,
            doors: doors.into(),
            cache: TokenCache::default(),
            started: Instant::now(),
            quiet_until: AtomicU64::new(0),
        }
    }

    /// The first module that knows the token wins. One that cannot judge makes it
    /// a 503, unless another one says yes.
    fn ask(&self, token: &[u8]) -> Result<Found, Refusal> {
        let set = self.set.upgrade().ok_or(Refusal::Unavailable)?;
        let items = [Cell::bytes(token).map_err(|_| Refusal::Unknown)?];
        let args = Cell::list(&items).map_err(|_| Refusal::Unknown)?;
        let mut refusal = Refusal::Unknown;
        for (module, service) in &self.doors {
            match set.call_now(*service, &args) {
                Ok(answer) => match read(&answer, v2_loader::test_now()) {
                    Ok(found) => return Ok(found),
                    Err(why) => {
                        self.log(module, why);
                        refusal = Refusal::Unavailable;
                    }
                },
                Err(error) if error.kind == Kind::Refused => {
                    match &*error.code {
                        "E_UNAVAILABLE" => refusal = Refusal::Unavailable,
                        "E_RAN_OUT" if refusal == Refusal::Unknown => refusal = Refusal::RanOut,
                        _ => {}
                    }
                }
                Err(error) => {
                    // Only the code: a message of a module could hold the token.
                    self.log(
                        module,
                        match &*error.code {
                            "later" => "it answers later; the service must answer at once",
                            _ => "it failed",
                        },
                    );
                    refusal = Refusal::Unavailable;
                }
            }
        }
        Err(refusal)
    }

    fn log(&self, module: &str, why: &str) {
        let now = self.started.elapsed().as_secs();
        let next = self.quiet_until.load(Relaxed);
        if now < next
            || self
                .quiet_until
                .compare_exchange(next, now + LOG_EVERY, Relaxed, Relaxed)
                .is_err()
        {
            return;
        }
        v2_loader::write_log(
            v2_abi::level::ERROR,
            &format!("the module {module} could not say who a caller is: {why}. The request was not let in."),
        );
    }
}

impl IdentityAuthenticator for ModuleAuth {
    fn verify(&self, token: &[u8]) -> Result<Arc<Identity>, Refusal> {
        // The cache ends with the clock of a test, so a token that ended is asked about again.
        let (key, now) = (token_key(token), v2_loader::test_instant());
        if let Some(identity) = self.cache.get(&key, now) {
            return Ok(identity);
        }
        let (identity, left) = self.ask(token)?;
        let identity = Arc::new(identity);
        self.cache.put(key, identity.clone(), left, now);
        Ok(identity)
    }
}

/// Reads `[tenant, user, permissions, cap or NULL, until]`, as a sixth value the
/// time of the login (`auth_time`) or NULL, and as a seventh what the token needs
/// (DPoP): NULL, the thumbprint of its key, or `true` for "only as a cookie".
pub(super) fn read(answer: &Answer, now: SystemTime) -> Result<Found, &'static str> {
    if answer.shape() != shape::CELL {
        return Err("the answer is not a list");
    }
    read_value(answer.cell(), now)
}

fn read_value(value: Value<'_>, now: SystemTime) -> Result<Found, &'static str> {
    let shape = "the answer is not [tenant, user, permissions, cap, until] with maybe the login time";
    let Value::List(items) = value else {
        return Err(shape);
    };
    let [tenant, user, permissions, cap, until, more @ ..] = items else {
        return Err(shape);
    };
    let (at, bound) = match more {
        [] => (None, None),
        [at] => (Some(at), None),
        [at, bound] => (Some(at), Some(bound)),
        _ => return Err(shape),
    };
    let authenticated = match at.map(Cell::get) {
        None | Some(Value::Null) => None,
        Some(Value::Int(at)) => Some(at),
        Some(_) => return Err("the time of the login is not a number of seconds"),
    };
    let binding = match bound.map(Cell::get) {
        None | Some(Value::Null) => Binding::Free,
        Some(Value::Bool(true)) => Binding::CookieOnly,
        Some(Value::Text(jkt)) if v2_dpop::is_thumbprint(jkt) => Binding::Key(jkt.into()),
        Some(_) => return Err("the binding of the token is not NULL, a key thumbprint or true"),
    };
    let tenant = name(tenant.get()).ok_or("the tenant is not a text of 1 to 256 bytes")?;
    let user = name(user.get()).ok_or("the user is not a text of 1 to 256 bytes")?;
    let permissions = names(permissions.get()).ok_or("the permissions are not up to 64 valid names")?;
    let cap = match cap.get() {
        Value::Null => None,
        other => Some(names(other).ok_or("the cap is not NULL or up to 64 valid names")?),
    };
    let Value::Int(until) = until.get() else {
        return Err("until is not a number of seconds");
    };
    // `until` says only how long the answer may be kept. The module decides yes or
    // no, and may still say yes a little after the end of a token, for clocks that
    // differ. Such an answer counts for this request and is not kept.
    let since = now.duration_since(UNIX_EPOCH).map_err(|_| "the clock is before 1970")?;
    let until = Duration::from_secs(u64::try_from(until).unwrap_or(0));
    let left = until.saturating_sub(since);
    let identity = Identity::new(tenant, user, permissions, cap)
        .with_authenticated(authenticated)
        .with_binding(binding);
    Ok((identity, left))
}

fn name(value: Value<'_>) -> Option<String> {
    let Value::Text(text) = value else {
        return None;
    };
    let fits = text.len() <= MAX_NAME && !text.trim().is_empty() && !text.chars().any(char::is_control);
    fits.then(|| text.to_owned())
}

fn names(value: Value<'_>) -> Option<Vec<String>> {
    let Value::List(items) = value else {
        return None;
    };
    if items.len() > MAX_PERMISSIONS {
        return None;
    }
    items
        .iter()
        .map(|item| match item.get() {
            Value::Text(text) if valid_permission(text) => Some(text.to_owned()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(tenant: &str, user: &str, permissions: &[&str], cap: Option<&[&str]>, until: i64) -> Result<Found, &'static str> {
        let cells = |names: &[&'static str]| names.iter().map(|name| Cell::text(name).unwrap()).collect::<Vec<_>>();
        let leak = |text: &str| -> &'static str { Box::leak(text.to_owned().into_boxed_str()) };
        let permissions: Vec<_> = cells(&permissions.iter().map(|name| leak(name)).collect::<Vec<_>>());
        let cap = cap.map(|cap| cells(&cap.iter().map(|name| leak(name)).collect::<Vec<_>>()));
        let items = [
            Cell::text(tenant).unwrap(),
            Cell::text(user).unwrap(),
            Cell::list(&permissions).unwrap(),
            cap.as_deref().map_or(Cell::NULL, |cap| Cell::list(cap).unwrap()),
            Cell::int(until),
        ];
        let list = Cell::list(&items).unwrap();
        read_value(list.get(), UNIX_EPOCH + Duration::from_secs(100))
    }

    #[test]
    fn a_good_answer_has_a_cap_that_counts_and_an_end() {
        let (identity, left) = check("t", "u", &["a", "b"], Some(&["b"]), 160).unwrap();
        assert_eq!(left, Duration::from_secs(60));
        assert!(identity.limited() && identity.permits("b") && !identity.permits("a"));
        assert!(!check("t", "u", &[], None, 101).unwrap().0.limited());
        // An end that is over: a yes for this request, and nothing to keep.
        for past in [100, 3, -1] {
            assert_eq!(check("t", "u", &[], None, past).unwrap().1, Duration::ZERO);
        }
    }

    #[test]
    fn a_wrong_answer_is_never_a_yes() {
        let long = "x".repeat(MAX_NAME + 1);
        let many = ["a"; MAX_PERMISSIONS + 1];
        assert!(check("", "u", &[], None, 160).is_err());
        assert!(check("t", " ", &[], None, 160).is_err());
        assert!(check("t\n", "u", &[], None, 160).is_err());
        assert!(check(&long, "u", &[], None, 160).is_err());
        assert!(check("t", "u", &many, None, 160).is_err());
        assert!(check("t", "u", &["a b"], None, 160).is_err());
        assert!(check("t", "u", &[], Some(&[""]), 160).is_err());
        let short = [Cell::text("t").unwrap()];
        assert!(read_value(Cell::list(&short).unwrap().get(), UNIX_EPOCH).is_err());
    }
}
