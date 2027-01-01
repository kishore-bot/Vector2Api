//! Tokens for other programs, asked by the module `oauth`: it knows the clients and
//! what a person allowed them, this module has the accounts and the key. What such a
//! token may do is capped by its scope, so it never counts as the full account.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::{Map, Value};

use crate::fault::Fault;
use crate::flows::ended::keep_until;
use crate::rules::access::{Client, Person, Subject};
use crate::secret::Secret;
use crate::settings::Dpop;
use crate::state::State;

/// Before the name of a program that acts for itself. An account id is hex.
pub(crate) const PROGRAM: &str = "client:";

/// What the module `oauth` said at the start.
#[derive(Default)]
pub(crate) struct Outside(OnceLock<Told>);

#[derive(PartialEq)]
struct Told {
    /// More members for the metadata of the server.
    metadata: Map<String, Value>,
    /// Program to its tenant and permissions.
    programs: HashMap<String, (String, Vec<String>)>,
}

impl Outside {
    pub(crate) fn told(
        &self,
        metadata: Map<String, Value>,
        programs: HashMap<String, (String, Vec<String>)>,
    ) -> Result<(), Fault> {
        let told = Told { metadata, programs };
        // The same again is a second start of the same instance, in a test.
        match *self.0.get_or_init(|| Told { metadata: told.metadata.clone(), programs: told.programs.clone() }) == told {
            true => Ok(()),
            false => Err(Fault::internal("oauth spoke twice")),
        }
    }

    pub(crate) fn metadata(&self) -> Option<&Map<String, Value>> {
        self.0.get().map(|told| &told.metadata)
    }

    /// The permissions of a program of this tenant, for work that runs later.
    pub(crate) fn rights(&self, tenant: &str, user: &str) -> Option<Vec<String>> {
        let (home, permissions) = self.0.get()?.programs.get(user.strip_prefix(PROGRAM)?)?;
        (home == tenant).then(|| permissions.clone())
    }
}

/// What the person allowed, and to whom.
pub(crate) struct Grant<'a> {
    pub(crate) tenant: &'a str,
    pub(crate) user: &'a str,
    /// Of the account when it allowed this. A newer one has ended the grant.
    pub(crate) epoch: i64,
    pub(crate) client: &'a str,
    pub(crate) scope: &'a [String],
    /// The public name of the grant. To end it is to end its tokens.
    pub(crate) sid: &'a str,
    pub(crate) authenticated: Option<i64>,
    pub(crate) key: Option<&'a str>,
    /// What the grant still lives.
    pub(crate) left: i64,
}

#[derive(Debug)]
pub(crate) struct Given {
    pub(crate) access: Secret,
    pub(crate) seconds: i64,
    /// For `openid`: who signed in.
    pub(crate) id: Option<Secret>,
}

const UNBOUND: Fault = Fault::Proof("This app gives tokens only to a key: send a DPoP proof (header DPoP).");

fn bound(state: &State, key: Option<&str>) -> Result<(), Fault> {
    match (state.config.dpop, key) {
        (Dpop::Required, None) => Err(UNBOUND),
        (Dpop::Off, Some(_)) => Err(Fault::internal("a key for a token without DPoP")),
        _ => Ok(()),
    }
}

/// The epoch of the account of a caller, and its name. None: it may not sign in.
pub(crate) async fn account(state: &State, tenant: &str, user: &str) -> Result<Option<(i64, String)>, Fault> {
    let found = state.store.account(user).await?;
    Ok(found.filter(|a| a.active() && a.tenant == tenant).map(|a| (a.epoch, a.username)))
}

/// The tokens of a grant. None: the account is off, gone, or has ended its sessions
/// since (a new password, "log out everywhere").
pub(crate) async fn person(state: &State, grant: &Grant<'_>, openid: bool, nonce: Option<&str>) -> Result<Option<Given>, Fault> {
    bound(state, grant.key)?;
    let found = state.store.account(grant.user).await?;
    let Some(account) = found.filter(|a| a.active() && a.tenant == grant.tenant && a.epoch == grant.epoch) else {
        return Ok(None);
    };
    let now = state.now();
    let seconds = state.config.access.min(grant.left);
    if seconds <= 0 {
        return Ok(None);
    }
    let client = Client { id: grant.client, scope: grant.scope };
    let who = Subject {
        user: &account.id,
        tenant: &account.tenant,
        permissions: &account.permissions,
        epoch: account.epoch,
        sid: grant.sid,
        authenticated: grant.authenticated,
        key: grant.key,
        client: Some(client),
    };
    let access = state.signer.sign(&who, now, seconds)?;
    let named = Person { user: &account.id, tenant: &account.tenant, username: &account.username };
    let id = match openid {
        true => Some(state.signer.sign_person(&named, grant.client, grant.authenticated, nonce, now, seconds)?),
        false => None,
    };
    Ok(Some(Given { access, seconds, id }))
}

/// The token of a program that acts for itself. None: no such program.
pub(crate) fn program(state: &State, name: &str, scope: &[String], sid: &str, key: Option<&str>) -> Result<Option<Given>, Fault> {
    bound(state, key)?;
    let told = state.outside.0.get();
    let Some((tenant, permissions)) = told.and_then(|told| told.programs.get(name)) else {
        return Ok(None);
    };
    let user = format!("{PROGRAM}{name}");
    let who = Subject {
        user: &user,
        tenant,
        permissions,
        epoch: 0,
        sid,
        authenticated: None,
        key,
        client: Some(Client { id: name, scope }),
    };
    let seconds = state.config.access;
    let access = state.signer.sign(&who, state.now(), seconds)?;
    Ok(Some(Given { access, seconds, id: None }))
}

/// The access tokens of this grant end: here at once, on other workers as after a logout.
pub(crate) async fn end(state: &State, sid: &str) -> Result<(), Fault> {
    let until = keep_until(state);
    state.store.note_ended(sid, until).await?;
    state.ended.add_session(sid, until);
    Ok(())
}
