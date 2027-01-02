//! A verified caller as an owned identity, and who turns a token into one.

use std::any::Any;
use std::fmt;
use std::sync::{Arc, OnceLock};

use crate::access::Access;

/// Most permission names accepted for a caller.
pub const MAX_PERMISSIONS: usize = 64;

/// Most bytes of a tenant or a user name from a part that is not the engine.
pub const MAX_NAME: usize = 256;

/// Permission names are nonempty and bounded, without whitespace or controls.
pub fn valid_permission(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// What a token needs besides itself (DPoP, RFC 9449).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Binding {
    /// Nothing: a bearer token.
    #[default]
    Free,
    /// A proof of the key with this thumbprint (`cnf.jkt`), with every request.
    Key(Box<str>),
    /// Not bound, in an app that asks for bound tokens: it counts only as the
    /// cookie of a browser, never in a header.
    CookieOnly,
}

/// The verified tenant, subject and permissions of one caller. It is shared by all
/// requests of that caller behind an `Arc`.
pub struct Identity {
    pub tenant: String,
    pub user_id: String,
    /// The names in the token, before the cap. Roles are found by these.
    permissions: Vec<String>,
    /// For a credential that may do less than its owner, such as an API key:
    /// only these names count, whatever the token and the roles give.
    cap: Option<Vec<String>>,
    /// The cap is only a ceiling: the caller is not a limited credential.
    full: bool,
    /// Made from what was stored with background work, not from a token.
    work: bool,
    /// A fixed token of `tokens=`, which only `dev` takes.
    fixed: bool,
    /// When the person last proved who they are (`auth_time`), in seconds since
    /// 1970. `None`: not known, so never recent.
    authenticated: Option<i64>,
    binding: Binding,
    /// `permissions` inside `cap`, worked out once so no request does it.
    counted: Option<Vec<String>>,
    /// Who counts for a rate when the user has no name, such as one fixed token.
    account: Option<[u8; 32]>,
    /// What the host made for this identity once, such as its Python object.
    kept: OnceLock<Box<dyn Any + Send + Sync>>,
}

impl Identity {
    pub fn new(
        tenant: String,
        user_id: String,
        permissions: Vec<String>,
        cap: Option<Vec<String>>,
    ) -> Self {
        let counted = cap.as_ref().map(|cap| {
            let mut counted = permissions.clone();
            counted.retain(|name| cap.contains(name));
            counted
        });
        Self {
            tenant,
            user_id,
            permissions,
            cap,
            full: false,
            work: false,
            fixed: false,
            authenticated: None,
            binding: Binding::Free,
            counted,
            account: None,
            kept: OnceLock::new(),
        }
    }

    /// What the token needs with every request.
    pub fn with_binding(mut self, binding: Binding) -> Self {
        self.binding = binding;
        self
    }

    pub fn binding(&self) -> &Binding {
        &self.binding
    }

    /// The time of the login that the token stands for.
    pub fn with_authenticated(mut self, at: Option<i64>) -> Self {
        self.authenticated = at;
        self
    }

    /// When the person last proved who they are, in seconds since 1970.
    pub fn authenticated(&self) -> Option<i64> {
        self.authenticated
    }

    /// Whether the login was at most `max_age` seconds before `now`. A time far
    /// ahead of `now` is not believed.
    pub fn logged_in_within(&self, max_age: u32, now: i64) -> bool {
        const AHEAD: i64 = 60;
        self.authenticated.is_some_and(|at| {
            let age = now.saturating_sub(at);
            (-AHEAD..=i64::from(max_age)).contains(&age)
        })
    }

    /// Counts rates and seats for this account and not for tenant and user.
    pub fn with_account(mut self, account: [u8; 32]) -> Self {
        self.account = Some(account);
        self
    }

    /// The cap still counts for every permission, but the caller does not count as
    /// a limited credential. For work of a full account that must not get more than
    /// what was stored with it.
    pub fn of_full_account(mut self) -> Self {
        self.full = true;
        self
    }

    /// The caller of a fixed token: what it stores for itself would stay when the
    /// token is gone.
    pub fn of_fixed(mut self) -> Self {
        self.fixed = true;
        self
    }

    pub fn fixed(&self) -> bool {
        self.fixed
    }

    /// The names were stored with background work. They may hold what a role
    /// gave then, so `claims` gives none of them.
    pub fn of_work(mut self) -> Self {
        self.work = true;
        self
    }

    pub fn from_work(&self) -> bool {
        self.work
    }

    /// What a token itself says, for a check that asks the roles of this moment.
    pub fn claims(&self) -> &[String] {
        if self.work { &[] } else { &self.permissions }
    }

    pub fn account(&self) -> Option<&[u8; 32]> {
        self.account.as_ref()
    }

    /// The names in the token. A cap is not applied: use `counted` for that.
    pub fn claimed(&self) -> &[String] {
        &self.permissions
    }

    pub fn cap(&self) -> Option<&[String]> {
        self.cap.as_deref()
    }

    /// The names that count without roles.
    pub fn counted(&self) -> &[String] {
        self.counted.as_deref().unwrap_or(&self.permissions)
    }

    pub fn permits(&self, permission: &str) -> bool {
        self.counted().iter().any(|name| name == permission)
    }

    /// A limited credential, which must not reach what belongs to the full account.
    pub fn limited(&self) -> bool {
        self.cap.is_some() && !self.full
    }

    /// What `keep` put here.
    pub fn kept<T: Any>(&self) -> Option<&T> {
        self.kept.get()?.downcast_ref()
    }

    /// Keeps one value with the identity. Only the first one stays.
    pub fn keep<T: Any + Send + Sync>(&self, value: T) {
        let _ = self.kept.set(Box::new(value));
    }
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity")
            .field("tenant", &self.tenant)
            .field("user_id", &self.user_id)
            .field("permissions", &self.permissions)
            .field("cap", &self.cap)
            .finish_non_exhaustive()
    }
}

/// An identity as it counts for one request: with the roles of the route, if any.
#[derive(Debug, Clone)]
pub struct Verified {
    pub identity: Arc<Identity>,
    pub access: Option<Arc<Access>>,
}

impl Verified {
    pub fn new(identity: Arc<Identity>) -> Self {
        Self {
            identity,
            access: None,
        }
    }

    pub fn tenant(&self) -> &str {
        &self.identity.tenant
    }

    pub fn user(&self) -> &str {
        &self.identity.user_id
    }

    pub fn limited(&self) -> bool {
        self.identity.limited()
    }

    /// The permissions that count for this request: token, roles, then cap.
    pub fn permissions(&self) -> impl Iterator<Item = &str> {
        let access = self.access.as_deref();
        let roles = access.map(|access| access.permissions.iter().map(|name| &**name));
        let token = match access {
            Some(_) => &[][..],
            None => self.identity.counted(),
        };
        roles
            .into_iter()
            .flatten()
            .chain(token.iter().map(String::as_str))
    }
}

/// Why a token gives no identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not a caller. The client gets a 401.
    Unknown,
    /// A good token whose time ran out, and nothing else. The client gets the same 401; an
    /// answer that it began before may be sent to its end.
    RanOut,
    /// Cannot be judged now. The client gets a 503, never a 401 and never a yes.
    Unavailable,
}

/// Turns a bearer token into an owned identity, or refuses it. It runs on the
/// network thread of a request, so it must not wait.
pub trait IdentityAuthenticator: Send + Sync + 'static {
    fn verify(&self, token: &[u8]) -> Result<Arc<Identity>, Refusal>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(names: &[&str]) -> Vec<String> {
        names.iter().map(|&name| name.into()).collect()
    }

    #[test]
    fn a_cap_limits_what_counts_and_what_python_would_see() {
        let identity = Identity::new(
            "t".into(),
            "u".into(),
            text(&["a", "b"]),
            Some(text(&["b", "c"])),
        );
        assert_eq!(identity.counted(), text(&["b"]));
        assert!(identity.permits("b") && !identity.permits("a") && !identity.permits("c"));
        assert!(identity.limited());
        let who = Verified::new(Arc::new(identity));
        assert_eq!(who.permissions().collect::<Vec<_>>(), ["b"]);

        let full = Identity::new("t".into(), "u".into(), text(&["a"]), None);
        assert!(!full.limited() && full.permits("a"));
    }

    #[test]
    fn a_full_account_keeps_its_cap_but_is_not_limited() {
        let identity = Identity::new("t".into(), "u".into(), text(&["a", "b"]), Some(text(&["b"])))
            .of_full_account();
        assert!(!identity.limited());
        assert!(identity.permits("b") && !identity.permits("a"));
        assert_eq!(identity.cap(), Some(&text(&["b"])[..]));
    }

    #[test]
    fn only_a_recent_login_is_recent() {
        let identity = |at| Identity::new("t".into(), "u".into(), Vec::new(), None).with_authenticated(at);
        assert!(identity(Some(100)).logged_in_within(300, 400));
        assert!(!identity(Some(100)).logged_in_within(300, 401));
        assert!(identity(Some(460)).logged_in_within(300, 400), "a clock a little ahead");
        assert!(!identity(Some(461)).logged_in_within(300, 400));
        assert!(!identity(Some(i64::MIN)).logged_in_within(u32::MAX, i64::MAX));
        assert!(!identity(None).logged_in_within(u32::MAX, 0), "unknown is never recent");
    }

    #[test]
    fn stored_work_claims_nothing() {
        let identity = Identity::new("t".into(), "u".into(), text(&["a"]), Some(text(&["a"])));
        assert_eq!(identity.claims(), text(&["a"]));
        let work = identity.of_work();
        assert!(work.from_work() && work.claims().is_empty());
        assert_eq!(work.counted(), text(&["a"]));
    }

    #[test]
    fn an_identity_keeps_one_value() {
        let identity = Identity::new("t".into(), "u".into(), Vec::new(), None);
        assert_eq!(identity.kept::<u8>(), None);
        identity.keep(1_u8);
        identity.keep(2_u8);
        assert_eq!(identity.kept::<u8>(), Some(&1));
    }
}
