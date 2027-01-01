//! What the module asks `login`: it has the accounts and the key.

use v2_sdk::{Ask, Error, Reply, Uses, Val};

/// What `login` said about itself at the start.
#[derive(Clone, Debug)]
pub(crate) struct Server {
    /// The public https address.
    pub(crate) issuer: String,
    /// Proofs of a key are taken (RFC 9449).
    pub(crate) dpop: bool,
    /// Tokens without such a proof are not given at all.
    pub(crate) bound_only: bool,
    /// Seconds a grant lives without a refresh, and at the most.
    pub(crate) idle: i64,
    pub(crate) longest: i64,
    /// `[login] name`: whom the access tokens are for.
    pub(crate) name: String,
}

pub(crate) struct Tokens {
    pub(crate) access: String,
    pub(crate) seconds: i64,
    pub(crate) id: Option<String>,
}

/// What a token is for.
pub(crate) struct For<'a> {
    pub(crate) tenant: &'a str,
    pub(crate) user: &'a str,
    pub(crate) epoch: i64,
    pub(crate) client: &'a str,
    pub(crate) scope: &'a [String],
    pub(crate) sid: &'a str,
    pub(crate) signed_in: i64,
    pub(crate) jkt: Option<&'a str>,
    pub(crate) left: i64,
    pub(crate) openid: bool,
    pub(crate) nonce: Option<&'a str>,
}

pub(crate) struct Login {
    told: Ask,
    account: Ask,
    token: Ask,
    program: Ask,
    end: Ask,
}

fn odd() -> Error {
    Error::failed("login", "the module login gave an answer of another form. Install both modules in the same version")
}

fn names(all: &[String]) -> Val {
    Val::list(all.iter().map(|one| Val::from(one.as_str())))
}

fn maybe(text: Option<&str>) -> Val {
    text.map_or(Val::Null, Val::from)
}

/// The items of a list. None: the answer is NULL.
fn items(reply: Reply) -> Result<Option<Vec<Val>>, Error> {
    match reply {
        Reply::Value(Val::List(items)) => Ok(Some(items)),
        Reply::Value(Val::Null) | Reply::Nothing => Ok(None),
        _ => Err(odd()),
    }
}

fn tokens(reply: Reply) -> Result<Option<Tokens>, Error> {
    let Some(items) = items(reply)? else { return Ok(None) };
    match <[Val; 3]>::try_from(items) {
        Ok([Val::Text(access), Val::Int(seconds), id]) => {
            let id = match id {
                Val::Text(id) => Some(id),
                Val::Null => None,
                _ => return Err(odd()),
            };
            Ok(Some(Tokens { access, seconds, id }))
        }
        _ => Err(odd()),
    }
}

impl Login {
    pub(crate) fn new(uses: Uses) -> Result<Self, Error> {
        Ok(Self { told: uses.ask(0)?, account: uses.ask(1)?, token: uses.ask(2)?, program: uses.ask(3)?, end: uses.ask(4)? })
    }

    /// Says what this module adds to the description of the server, and which programs
    /// act for themselves. Gives what `login` is set to, and whether it has cookies.
    pub(crate) async fn tell(
        &self,
        metadata: String,
        programs: impl Iterator<Item = (&str, &str, &[String])>,
    ) -> Result<(Option<Server>, bool), Error> {
        let programs = programs.map(|(name, tenant, permissions)| Val::list([Val::from(name), Val::from(tenant), names(permissions)]));
        let reply = self.told.ask(Val::list([Val::Text(metadata), Val::list(programs)])).await?;
        let items = items(reply)?.ok_or_else(odd)?;
        match <[Val; 6]>::try_from(items) {
            Ok([issuer, Val::Bool(cookies), Val::Text(dpop), Val::Int(idle), Val::Int(longest), Val::Text(name)]) => {
                let server = match issuer {
                    Val::Text(issuer) => Some(Server { issuer, dpop: dpop != "off", bound_only: dpop == "required", idle, longest, name }),
                    _ => None,
                };
                Ok((server, cookies))
            }
            _ => Err(odd()),
        }
    }

    /// The epoch of an account. None: it may not sign in.
    pub(crate) async fn epoch(&self, tenant: &str, user: &str) -> Result<Option<i64>, Error> {
        let reply = self.account.ask(Val::list([Val::from(tenant), Val::from(user)])).await?;
        match items(reply)?.as_deref() {
            None => Ok(None),
            Some([Val::Int(epoch), _]) => Ok(Some(*epoch)),
            Some(_) => Err(odd()),
        }
    }

    /// The tokens of a grant. None: the account ended it.
    pub(crate) async fn person(&self, what: &For<'_>) -> Result<Option<Tokens>, Error> {
        let args = [
            Val::from(what.tenant),
            Val::from(what.user),
            Val::Int(what.epoch),
            Val::from(what.client),
            names(what.scope),
            Val::from(what.sid),
            if what.signed_in > 0 { Val::Int(what.signed_in) } else { Val::Null },
            maybe(what.jkt),
            Val::Int(what.left),
            Val::Bool(what.openid),
            maybe(what.nonce),
        ];
        tokens(self.token.ask(Val::list(args)).await?)
    }

    pub(crate) async fn program(&self, name: &str, scope: &[String], sid: &str, jkt: Option<&str>) -> Result<Option<Tokens>, Error> {
        tokens(self.program.ask(Val::list([Val::from(name), names(scope), Val::from(sid), maybe(jkt)])).await?)
    }

    /// The access tokens with this name count no more.
    pub(crate) async fn end(&self, sid: &str) -> Result<(), Error> {
        self.end.ask(Val::list([Val::from(sid)])).await.map(drop)
    }
}
