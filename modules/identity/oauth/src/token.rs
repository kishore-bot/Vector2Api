//! `POST /oauth/token` and `POST /oauth/revoke`: what programs ask.

use serde_json::json;
use v2_sdk::Error;

use crate::ask::{For, Tokens};
use crate::authorize::{openid, ours};
use crate::rules::{hash, name, proves, public, scope_of, still};
use crate::settings::Client;
use crate::state::{Fault, State, refresh_parts, refresh_token};
use crate::store::{CODE, Code, DEVICE_KIND, Grant, REUSED};
use crate::web::{Params, Refusal, Request, Web, fits};

const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const OVER: Refusal = Refusal("invalid_grant", "it is wrong, used, too old, or the person ended it. Ask the person again");
const TWICE: Refusal = Refusal("invalid_request", "a parameter stands there twice");
const UNKNOWN: Refusal = Refusal("invalid_client", "the client or its secret is wrong");

/// The client that sends the request. One with a secret must prove it, in the header or
/// in the form, not in both (RFC 6749, section 2.3).
pub(crate) fn client_of<'a>(state: &'a State, request: &Request, form: &Params) -> Result<&'a Client, Refusal> {
    let basic = request.basic().map_err(|()| UNKNOWN)?;
    let (id, secret) = (form.one("client_id").map_err(|_| TWICE)?, form.one("client_secret").map_err(|_| TWICE)?);
    let (id, secret) = match &basic {
        Some(_) if secret.is_some() => return Err(Refusal("invalid_request", "send the secret once, in the header or in the form")),
        Some((name, _)) if id.is_some_and(|id| id != name) => return Err(UNKNOWN),
        Some((name, secret)) => (Some(name.as_str()), Some(secret.as_str())),
        None => (id, secret),
    };
    let client = id.and_then(|id| state.client(id)).ok_or(UNKNOWN)?;
    match (&client.secret, secret) {
        (Some(own), Some(given)) if fits(own, given) => Ok(client),
        // A client without a secret that sends one is set up wrong: say it.
        (None, None) => Ok(client),
        _ => Err(UNKNOWN),
    }
}

fn answer(tokens: &Tokens, scope: &str, refresh: Option<&str>, bound: bool) -> Web {
    let mut body = json!({
        "access_token": tokens.access,
        "token_type": if bound { "DPoP" } else { "Bearer" },
        "expires_in": tokens.seconds,
        "scope": scope,
    });
    for (name, value) in [("refresh_token", refresh), ("id_token", tokens.id.as_deref())] {
        if let Some(value) = value {
            body[name] = value.into();
        }
    }
    Web::json(200, &body)
}

pub(crate) async fn token(state: &State, request: &Request) -> Result<Web, Fault> {
    let server = state.server()?;
    let form = request.form().ok_or(Refusal("invalid_request", "send a form (application/x-www-form-urlencoded)"))?;
    if form.doubled("resource") {
        return Err(TWICE.into());
    }
    let client = client_of(state, request, &form)?;
    if !form.all("resource").all(|resource| ours(server, resource)) {
        return Err(Refusal("invalid_target", "tokens of this server are for this server only").into());
    }
    let jkt = request.proven.as_deref().filter(|_| server.dpop);
    if server.bound_only && jkt.is_none() {
        return Err(Refusal("invalid_dpop_proof", "this server gives tokens only to a key: send a DPoP proof").into());
    }
    let get = |name| form.one(name).map_err(|_| TWICE);
    match get("grant_type")? {
        Some("authorization_code") if !client.redirect.is_empty() => {
            let (code, verifier) = (get("code")?, get("code_verifier")?);
            let (Some(code), Some(verifier)) = (code, verifier) else {
                return Err(Refusal("invalid_request", "send code, code_verifier and redirect_uri").into());
            };
            by_code(state, client, code, verifier, get("redirect_uri")?, jkt).await
        }
        Some("refresh_token") if client.tenant.is_none() => {
            let token = get("refresh_token")?.ok_or(Refusal("invalid_request", "send refresh_token"))?;
            by_refresh(state, client, token, get("scope")?, jkt).await
        }
        Some("client_credentials") if client.tenant.is_some() => {
            let scope = scope_of(client, get("scope")?).ok_or(Refusal("invalid_scope", "this client may not ask for that"))?;
            let tokens = state.login.program(&client.name, &scope, &name()?, jkt).await?.ok_or(UNKNOWN)?;
            // No refresh token: the program can ask again (RFC 6749, section 4.4.3).
            Ok(answer(&tokens, &scope.join(" "), None, jkt.is_some()))
        }
        Some(DEVICE_GRANT) if state.config.device && client.tenant.is_none() && client.redirect.is_empty() => {
            let code = get("device_code")?.ok_or(Refusal("invalid_request", "send device_code"))?;
            by_device(state, client, code, jkt).await
        }
        Some("authorization_code" | "refresh_token" | "client_credentials" | DEVICE_GRANT) => {
            Err(Refusal("unauthorized_client", "this client does not get tokens in this way").into())
        }
        Some(_) => Err(Refusal("unsupported_grant_type", "this server does not know that grant_type").into()),
        None => Err(Refusal("invalid_request", "send grant_type").into()),
    }
}

async fn by_code(
    state: &State,
    client: &Client,
    code: &str,
    verifier: &str,
    redirect: Option<&str>,
    jkt: Option<&str>,
) -> Result<Web, Fault> {
    let (id, now) = (hash(code), state.now());
    let Some(row) = state.store.take(&id, CODE, "", 0, now).await? else {
        // Used before: one of the two that had it is a thief, so what it gave ends.
        // The mark first: the other one looks for it after it has stored its grant, so
        // whichever is later ends it.
        if state.store.mark_reused(&id, CODE).await?
            && let Some(spent) = state.store.spent(&id, CODE).await?
        {
            state.end_grant(&spent.about).await?;
        }
        return Err(OVER.into());
    };
    // It is used up now, also when it does not fit: no second guess.
    let fits = row.client == client.name
        && redirect == Some(row.redirect.as_str())
        && proves(verifier, &row.challenge)
        && (row.jkt.is_none() || row.jkt.as_deref() == jkt);
    if !fits {
        return Err(OVER.into());
    }
    first(state, &row, jkt, now).await
}

/// The first tokens of a person for a program.
async fn first(state: &State, row: &Code, jkt: Option<&str>, now: i64) -> Result<Web, Fault> {
    // Of a code: its name was chosen with it, so that a second use finds the grant.
    let id = (row.kind == CODE).then(|| row.about.clone());
    let who = (row.user.as_str(), row.tenant.as_str(), row.epoch);
    let (grant, refresh) =
        state.new_grant(id, &row.client, who, row.scope.clone(), jkt.map(str::to_owned), row.signed_in, now)?;
    let scope: Vec<String> = grant.scope.split(' ').map(str::to_owned).collect();
    let tokens = tokens_of(state, &grant, &scope, row.nonce.as_deref(), now).await?.ok_or(OVER)?;
    if !state.store.add_grant(&grant, now).await? {
        return Err(Refusal("invalid_grant", "this person gave access to too many programs").into());
    }
    // The same code at the same moment on another worker: it found no grant to end then.
    let reused = async || Ok::<_, Error>(state.store.spent(&row.id, CODE).await?.is_none_or(|row| row.step == REUSED));
    if row.kind == CODE && reused().await? {
        state.end_grant(&grant.id).await?;
        return Err(OVER.into());
    }
    Ok(answer(&tokens, &grant.scope, Some(&refresh), jkt.is_some()))
}

/// The tokens of a grant as it is now, for this scope.
async fn tokens_of(
    state: &State,
    grant: &Grant,
    scope: &[String],
    nonce: Option<&str>,
    now: i64,
) -> Result<Option<Tokens>, Error> {
    let sid = public(&grant.id);
    let what = For {
        tenant: &grant.tenant,
        user: &grant.user,
        epoch: grant.epoch,
        client: &grant.client,
        scope,
        sid: &sid,
        signed_in: grant.signed_in,
        jkt: grant.jkt.as_deref(),
        left: grant.expires.min(grant.ends) - now,
        openid: openid(&scope.join(" ")),
        nonce,
    };
    state.login.person(&what).await
}

async fn by_refresh(
    state: &State,
    client: &Client,
    token: &str,
    scope: Option<&str>,
    jkt: Option<&str>,
) -> Result<Web, Fault> {
    let (id, old) = refresh_parts(token).ok_or(OVER)?;
    let grant = state.store.grant(id).await?.ok_or(OVER)?;
    // Nothing is used up and nothing ends: whoever has only a part cannot throw the owner out.
    if grant.client != client.name || (grant.jkt.is_some() && grant.jkt.as_deref() != jkt) {
        return Err(OVER.into());
    }
    let whole = still(client, &grant.scope);
    if whole.is_empty() {
        state.end_grant(id).await?;
        return Err(OVER.into());
    }
    let less: Option<Vec<String>> = scope.map(|asked| asked.split(' ').filter(|name| !name.is_empty()).map(str::to_owned).collect());
    if less.as_ref().is_some_and(|less| less.is_empty() || !less.iter().all(|name| whole.contains(name))) {
        return Err(Refusal("invalid_scope", "the person did not allow that").into());
    }
    let now = state.now();
    let (next, new) = refresh_token(id)?;
    let expires = (now + state.server()?.idle).min(grant.ends);
    if !state.store.rotate(id, &old, &new, now, expires).await? {
        // A token that was used before, or made up: the grant ends.
        state.end_grant(id).await?;
        return Err(OVER.into());
    }
    let grant = Grant { expires, ..grant };
    let Some(tokens) = tokens_of(state, &grant, less.as_ref().unwrap_or(&whole), None, now).await? else {
        state.end_grant(id).await?;
        return Err(OVER.into());
    };
    let scope = less.unwrap_or(whole).join(" ");
    Ok(answer(&tokens, &scope, Some(&next), grant.jkt.is_some()))
}

async fn by_device(state: &State, client: &Client, code: &str, jkt: Option<&str>) -> Result<Web, Fault> {
    let (id, now) = (hash(code), state.now());
    let row = state.store.device(&id).await?.filter(|row| row.client == client.name).ok_or(OVER)?;
    if row.expires <= now {
        return Err(Refusal("expired_token", "the code is too old. Start again").into());
    }
    match row.step {
        1 => {
            let row = state.store.take(&id, DEVICE_KIND, "", 1, now).await?.ok_or(OVER)?;
            first(state, &row, jkt, now).await
        }
        2 => Err(Refusal("access_denied", "the person refused").into()),
        _ => {
            let hurried = now - row.polled < row.gap;
            let gap = if hurried { (row.gap + crate::device::GAP).min(60) } else { row.gap };
            state.store.polled(&id, now, gap).await?;
            Err(match hurried {
                true => Refusal("slow_down", "wait five seconds longer between two questions"),
                false => Refusal("authorization_pending", "the person has not answered yet"),
            }
            .into())
        }
    }
}

/// `POST /oauth/revoke` (RFC 7009): the grant of a refresh token ends, with its access
/// tokens. A token that is not known is no fault.
pub(crate) async fn revoke(state: &State, request: &Request) -> Result<Web, Fault> {
    let form = request.form().ok_or(Refusal("invalid_request", "send a form (application/x-www-form-urlencoded)"))?;
    let client = client_of(state, request, &form)?;
    let token = form.one("token").map_err(|_| TWICE)?.ok_or(Refusal("invalid_request", "send token"))?;
    let Some((id, digest)) = refresh_parts(token) else {
        // An access token has three parts. It ends with its grant, or by itself in minutes.
        return match token.split('.').count() {
            3 => Err(Refusal("unsupported_token_type", "send the refresh token: its access tokens end with it").into()),
            _ => Ok(Web::empty(200)),
        };
    };
    if let Some(grant) = state.store.grant(id).await?
        && grant.client == client.name
        && crate::rules::same(&grant.digest, &digest)
    {
        state.end_grant(id).await?;
    }
    Ok(Web::empty(200))
}
