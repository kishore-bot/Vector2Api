# The module `login`: your own accounts

Accounts, passwords (argon2id), access tokens (JWT, ES256), refresh tokens, API
keys, two-step login, passkeys and password reset. It is all done in Rust; your
code only says who may call what. For accounts of another provider (Google,
Keycloak, Entra) use `oidc`: [oidc.md](oidc.md). To let other programs use these
accounts, add `oauth`: [oauth.md](oauth.md).

## A whole app

```sh
vector2 install db sqlite login
```

`vector.toml`:

```toml
[server]
http_tcp = true             # so that curl can reach it

[modules]
use = ["db", "sqlite", "login"]

[db]
kind = "sqlite"
name = "shop.db"

[login]
sign_up = true              # anybody may make an account ...
tenant = "acme"             # ... in this tenant
permissions = ["orders:read"]
api_keys = true
```

`app.py`:

```python
from vector2 import App, Caller, command, query, unit


@unit
class Orders:
    @query(allow="orders:read")
    async def mine(self, caller: Caller) -> list[str]:
        return [caller.tenant, caller.user_id]

    @command(allow="orders:write")
    async def clear(self) -> str:
        return "cleared"


app = App(Orders)
```

Start it with `vector2 dev`: it makes the tables too. For a server,
record them with `vector2 db generate`, commit the files, and run
`vector2 migrate --flavor release` there. No handler reads a token: the engine checks it in
Rust before your method runs. Without a token the answer is 401, without the
permission 403.

## Use it

Make an account and keep the two tokens (`-k` because `dev` makes its own
certificate):

```sh
B=https://localhost:8443
curl -sk -X POST $B/auth/sign-up -H 'content-type: application/json' \
  -d '{"username": "ann", "password": "correct horse battery"}' > tokens.json
ACCESS=$(python -c 'import json; print(json.load(open("tokens.json"))["access_token"])')
REFRESH=$(python -c 'import json; print(json.load(open("tokens.json"))["refresh_token"])')
```

Call your routes with the access token:

```sh
curl -sk $B/auth/me -H "authorization: Bearer $ACCESS"
curl -sk $B/orders/mine -H "authorization: Bearer $ACCESS"
curl -sk -o /dev/null -w '%{http_code}\n' -X POST $B/orders/clear -H "authorization: Bearer $ACCESS"   # 403
```

The access token works for 15 minutes. The refresh token works once and gives
the next pair. A refresh token that is used twice ends the session:

```sh
curl -sk -X POST $B/auth/refresh -H 'content-type: application/json' \
  -d "{\"refresh_token\": \"$REFRESH\"}" > tokens.json
curl -sk -o /dev/null -w '%{http_code}\n' -X POST $B/auth/refresh \
  -H 'content-type: application/json' -d "{\"refresh_token\": \"$REFRESH\"}"   # 403: used before
```

Log in again, make an API key for a script, and log out:

```sh
curl -sk -X POST $B/auth/login -H 'content-type: application/json' \
  -d '{"username": "ann", "password": "correct horse battery"}' > tokens.json
ACCESS=$(python -c 'import json; print(json.load(open("tokens.json"))["access_token"])')
REFRESH=$(python -c 'import json; print(json.load(open("tokens.json"))["refresh_token"])')
curl -sk -X POST $B/auth/keys -H "authorization: Bearer $ACCESS" -H 'content-type: application/json' \
  -d '{"name": "script", "password": "correct horse battery", "permissions": ["orders:read"]}'
curl -sk -o /dev/null -w '%{http_code}\n' -X POST $B/auth/logout -H 'content-type: application/json' \
  -d "{\"refresh_token\": \"$REFRESH\"}"   # 204
```

The key (`vk_...`) is shown only once. Send it as `authorization: Bearer vk_...`.
It never does more than its owner may, and it cannot change the account.

- `permissions` are names that you have yourself now: from the account (`[login]
  permissions`, or given to this user) or from a [role](roles.md). Another name is
  refused with 422. Write the permissions, not the name of the role.
- Each use asks again what the owner may do. Take a role away, and the key loses what
  it had from it; give it back, and the key has it again.
- With several workers a new key is known to all of them within 5 seconds: until then
  another worker may answer 401. A removed key stops within 10 seconds.

## The routes

| Route | Body | Needs |
| --- | --- | --- |
| `POST /auth/sign-up` | `username`, `password` | `sign_up = true` |
| `POST /auth/confirm` | `token`, `password` | `confirm_mail = true` |
| `POST /auth/login` | `username`, `password`, `code` (two-step) | |
| `POST /auth/refresh`, `/auth/logout` | `refresh_token` | |
| `POST /auth/logout-all` | | a login |
| `POST /auth/password` | `old`, `new`, `code` (two-step) | a login |
| `POST /auth/password/forgot`, `/reset` | `username` / `token`, `password` | `reset_url` and mail |
| `GET /auth/me` | | a caller |
| `POST`, `GET`, `DELETE /auth/keys` (`?id=`), `DELETE /auth/keys/all` | `name`, `password`, `code` (two-step), `permissions`, `expires_in` | `api_keys = true` |
| `POST /auth/totp`, `/totp/confirm`, `/totp/off` | `password` / `code` | `totp = true` |
| `POST /auth/passkeys/options` | `password`, `code` (two-step) | a login, `passkeys = "shop.example.com"` |
| `POST`, `GET`, `DELETE /auth/passkeys` (`?id=`) | `name`, `client_data`, `attestation` | a login |
| `POST /auth/passkeys/login/options`, `/auth/passkeys/login` | WebAuthn answers | |

A website keeps the tokens in cookies instead: [sessions.md](sessions.md).

## Which request asks for a code

With two-step login on, a stolen access token and the password are not enough to
add a way into the account or to take it over:

| Request | Password | `code` |
| --- | --- | --- |
| `POST /auth/login` | yes | yes |
| `POST /auth/keys` (a new API key) | yes | yes |
| `POST /auth/password` | the old one | yes |
| `POST /auth/passkeys/options` (a new passkey, which logs in without a code) | yes | yes |
| `POST /auth/totp/off` | yes | yes |

`code` is of the app, or a recovery code. It works once, as at the login, and
wrong ones lock in the same way. It is checked after the password, so a wrong
password uses no code up. Without it the answer is 403, "Give the code of your
authenticator app too, in `code`.": ask the person and send the request again.
Without two-step login nothing is asked. When two-step login is switched on after
passkey options were given, ask for new ones.

API keys and passkeys log in without a code. `POST /auth/totp` says how many the
account has (`api_keys`, `passkeys`): show it, so a person who switches two-step
login on can remove those they do not know.

Removing an API key or a passkey (`DELETE /auth/keys`, `/auth/keys/all`,
`/auth/passkeys`) needs a login of the last 5 minutes, so a stolen token cannot
take your ways in. An older login gets the 401 of [a fresh login](#a-fresh-login-for-dangerous-routes):
log in again and repeat the request. A new password counts as a login. An API key
cannot remove one.

A new password, with or without two-step login, ends every other session and
gives this device a new one. API keys and passkeys stay: the answer says how many
keys there are (`api_keys`), and `DELETE /auth/keys/all` removes them.

## Accounts from your own code

```python
from dataclasses import dataclass

from vector2 import Secret, command, unit
from vector2.login import Accounts


@dataclass
class NewMember:
    username: str
    password: Secret


@unit
class Team:
    accounts: Accounts

    @command(allow="team:manage")
    async def add(self, body: NewMember) -> str:
        user = await self.accounts.create(body.username, body.password, permissions=["orders:read"])
        return user.id
```

Add `Team` to your app: `app = App(Orders, Team)`.

## Somebody is locked out

Who has the password of an account without two-step login can switch it on and
lock the owner out. A password reset keeps two-step login. An admin switches it
off with `accounts.stop_two_step(user_id)` (`Accounts`, as above; a request acts
in its own tenant only). The secret and the recovery codes go, and every session ends. API keys and
passkeys stay: look at them with `passkeys`, and remove them with `remove_keys` and
`remove_passkeys`. The second one ends every session too, because one of them may
have begun with a passkey of a thief.
When somebody else knows the password, let the person reset it first.

## A mail when the login changes

With the module `mail`, the owner of an account gets a mail when two-step login
is switched on or off, a passkey is added or removed (both also by an admin), an API
key is made, or the password is changed or reset. It says what happened, when,
and what to do if it was not them. It holds no password, code, key or address,
and no name of a key or passkey (the mail after a reset lists the passkeys that
stay, by name). At most 5 mails of one kind a day go to one account.
`change_mails = false` stops these mails. The mail after a reset always goes. A mail that
cannot be sent does not undo the change.

The mail goes to the username. Without the module `mail`, or when the username
is not a mail address (a plain name), no mail is sent: the log gets a line at
`info` with the id of the account. An app that configures no logging writes only
warnings and errors, so that line shows once your logging lets `info` through
([logs.md](logs.md)).

`change_mails` in `[login]` is `true` by default.

## A fresh login for dangerous routes

A token lives on through refreshes for up to 30 days. A route that moves money
should ask more: that the person typed the password, or used the passkey, a
moment ago (step-up, RFC 9470).

```python
from vector2 import command, unit


@unit
class Money:
    @command(fresh="5m")
    async def close_account(self) -> str:
        return "closed"

    @command(allow="money:send")
    async def send(self) -> str:
        return "sent"
```

A permission can ask for it too, for every route that has it in `allow=` (of
the app and of modules). The start stops when background work, or the step of a
module around a route with another permission, asks for such a permission: the
age of a login cannot be checked there. A check that your own code or a
module makes by itself (such as `caller.can(...)`) does not look at the age.

```toml
[security]
fresh = ["money:send=5m"]
```

An older login gets 401 with the header
`WWW-Authenticate: Bearer error="insufficient_user_authentication", ..., max_age="300"`.
The client asks for the password or passkey again, sends it to `/auth/login`
(or `/auth/passkeys/login`), and repeats the request with the new token. A
refresh does not help: it keeps the time of the login (`auth_time` in the
token).

- API keys and the fixed `tokens=` of dev stand for no login: they never pass.
- `@command` and `@query` take `fresh=`; for a stream or a `@session` use the
  list in `[security]`. A session asks when it opens, and again at each later
  check of its caller; a stream asks only when it opens.
- Work in the background and calls between services of a split app, which do not
  carry the token, never pass.
- With `oidc`, the provider's `auth_time` claim counts; its website sessions
  never pass.
- A website on another host reads the header only if `[cors]` exposes it.

## When a session ends

Logout, "log out everywhere", a new password, switching an account off and
deleting it also end its access tokens: every worker refuses them within about
10 seconds. The same holds for a removed API key. A password reset removes the API
keys too; passkeys stay.

What is open ends too, within about 15 seconds: a `@stream` or a long download is broken
off, a `@session` closes. So does it when the caller loses the permission of the route. An
access token that only ran out is no such end for a stream or a download: it may go on for
15 minutes more, so a long answer of an AI is not cut in the middle. An API key and a
website session of `oidc` that run out end it at once.

## A stolen token is worthless (DPoP)

A bearer token works for whoever holds it. With DPoP (RFC 9449) a token is
bound to a key that only the client has, and every request proves that it has
that key: a short signed text (the *proof*) in the header `DPoP`.

### What is bound, checked and refused

| What | Rule | RFC 9449 |
| --- | --- | --- |
| Access token | A login, sign-up, refresh or password change with a proof puts `cnf.jkt`, the thumbprint of the key (RFC 7638), into the token; the answer says `"token_type": "DPoP"` | 5, 6.1 |
| Refresh token | Its session is bound to the same key. Without a proof of that key a refresh or a logout is refused, and nothing is used up and no session ends | 5 |
| How it is sent | A bound token only as `Authorization: DPoP <token>`. As `Bearer`, as a cookie or as a WebSocket protocol it is refused. An unbound token with `DPoP` is refused | 7.1, 7.2 |
| The header | Exactly one `DPoP` header, one signed JWT of at most 4096 bytes | 4.3 (1-3) |
| `typ`, `alg`, `jwk` | `dpop+jwt`; `ES256` only (no `none`, no HMAC); a public P-256 key without `d`; no `crit`, no `b64` | 4.2, 4.3 (4, 5, 7), 11.6 |
| Signature | Checked with that key | 4.3 (6) |
| `htm` | The method of the request | 4.3 (8) |
| `htu` | A public address of the app and the path, without query and fragment, both in the normal form of RFC 3986. The `Host` header is never trusted | 4.3 (9) |
| Age | `iat` at most 60 s before or after the server clock; with a nonce, the nonce is at most 300 s old and `iat` does not count | 4.3 (11), 11.1 |
| `ath` | The SHA-256 of the access token that is sent | 4.2, 4.3 (12) |
| Key | The thumbprint of `jwk` is the `cnf.jkt` of the token | 4.3 (12), 6.1 |
| Single use | A `jti` of a key is taken once on a machine, by all its workers | 11.1 |
| Nonce | Optional. A missing or old one gets `use_dpop_nonce` and the header `DPoP-Nonce` | 8, 9, 11.3 |

All of it is checked in Rust before anything of the route runs. A protected
route answers 401 with `WWW-Authenticate: DPoP error="...", algs="ES256"`; a
request for tokens answers 400 with `invalid_dpop_proof` or `use_dpop_nonce`.

### Switch it on

```toml
[login]
dpop = "optional"                  # "off" (default), "optional" or "required"

[security]
dpop_origins = ["https://api.example.com"]   # the addresses that clients use
dpop_nonce = true                            # optional, see below
```

| `dpop` | |
| --- | --- |
| `off` | No proof is read. A token that was bound before is refused |
| `optional` | A client that sends a proof gets bound tokens; others work as before |
| `required` | Tokens in an answer body are given only to a key, and unbound ones are refused in a header. A login from before, without a key, cannot be refreshed: switch on `optional` first |

- `dpop_origins` is what `htu` is compared with, also behind a proxy. Without it
  the address of `[login] issuer` counts. Outside `dev` the start stops when
  there is neither. In `dev` any address of this computer counts.
- With `cookie = true` a browser keeps working with cookies, also with
  `required`: those tokens are not bound, and count only as cookies. A browser
  that sends a proof gets bound tokens in the body instead.
- API keys stay as they are: `Authorization: Bearer vk_...`, never bound.
- An app with `oidc` takes bound tokens with `dpop = "optional"` or
  `"required"` in `[oidc]` (or in each `[oidc.NAME]`), and the same
  `dpop_origins`. With `off` it refuses them.
- `GET /.well-known/oauth-authorization-server` lists
  `dpop_signing_alg_values_supported`.

The nonce is made of the time and an HMAC, so every worker checks it without a
store. It stops a client that makes proofs in advance (RFC 9449, 11.2) and does
not need the clock of the client. With several machines, give all of them one
key for it, or a client is asked again at every machine:

```sh
openssl rand -base64 32 | vector2 secrets set security.dpop_nonce_key --flavor release
```

### What goes where

| Way in | With a bound token |
| --- | --- |
| Routes, module routes, GraphQL, gRPC, MCP over HTTP | The same checks as above |
| `@session`, WebSocket, WebTransport | A client that can set headers sends `Authorization: DPoP` and a proof with `htm` `GET` and an `https` `htu` when it opens. The later checks of the caller look at the token, not at a proof |
| A browser page that opens a WebSocket | Refused: a page can give a token only as a protocol, and no proof with it. Use a cookie session there |
| A token inside a GraphQL `connection_init` | Refused, as every token there |
| `public=True` routes without a caller | Read no token at all |

### In a browser

The key is made with `extractable: false`: no script can read the private key,
also not an injected one. Keep the `CryptoKeyPair` in IndexedDB to survive a
reload.

```js
const text = new TextEncoder();
const b64 = (bytes) => btoa(String.fromCharCode(...new Uint8Array(bytes)))
  .replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");
const part = (value) => b64(text.encode(JSON.stringify(value)));

export function newKey() {
  return crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, false, ["sign", "verify"]);
}

export async function proof(key, method, url, { token, nonce } = {}) {
  const { kty, crv, x, y } = await crypto.subtle.exportKey("jwk", key.publicKey);
  const header = { typ: "dpop+jwt", alg: "ES256", jwk: { kty, crv, x, y } };
  const { origin, pathname } = new URL(url);
  const claims = { jti: crypto.randomUUID(), htm: method, htu: origin + pathname,
                   iat: Math.floor(Date.now() / 1000) };
  if (token) claims.ath = b64(await crypto.subtle.digest("SHA-256", text.encode(token)));
  if (nonce) claims.nonce = nonce;
  const signed = `${part(header)}.${part(claims)}`;
  const how = { name: "ECDSA", hash: "SHA-256" };
  const signature = await crypto.subtle.sign(how, key.privateKey, text.encode(signed));
  return `${signed}.${b64(signature)}`;
}

let nonce;

// One request with a new proof. A server that asks for its nonce gets it once more.
export async function send(key, url, { method = "GET", token, body } = {}) {
  for (let again = false; ; again = true) {
    const headers = { DPoP: await proof(key, method, url, { token, nonce }) };
    if (token) headers.Authorization = `DPoP ${token}`;
    if (body) headers["Content-Type"] = "application/json";
    const answer = await fetch(url, { method, headers, body: body && JSON.stringify(body) });
    const next = answer.headers.get("DPoP-Nonce");
    if (!next || again || answer.ok) return answer;
    nonce = next;
  }
}
```

```text
const key = await newKey();
const login = await send(key, `${API}/auth/login`, { method: "POST", body: { username, password } });
const tokens = await login.json();
await send(key, `${API}/orders/mine`, { token: tokens.access_token });
await send(key, `${API}/auth/refresh`, { method: "POST", body: { refresh_token: tokens.refresh_token } });
```

### In tests and with `vector2 call`

`vector2.testing.DpopKey` makes proofs for a test that sends real requests:

```python
from vector2.testing import DpopKey

key = DpopKey()
header = key.proof("GET", "https://api.example.com/orders/mine", token="the access token")
```

`vector2 call` sends proofs when `VECTOR2_DPOP_KEY` names a file: the key is
made there at the first use, for your user alone. The token in `VECTOR_TOKEN`
is then sent as `DPoP`, so it must be bound to that key.

### What an attacker can still do

- Run code in the client (XSS, malware): it can use the key while it is there,
  and can make proofs for later unless `dpop_nonce` is on (RFC 9449, 11.4).
- **Several machines:** the used proofs are kept on each machine. Somebody who
  captures a whole request (token and proof, so TLS or a log was broken) can
  send it once to each other machine: within about a minute, with the nonce
  within 5 minutes. The same request: its method and address.
- The same after all processes of a machine were started new, within that time.
  Without a `dpop_nonce_key` a new start also ends the old nonces.
- A proof signs the method, address and token, not the body or other headers
  (11.7). That is the work of TLS.
- With `optional`, a client that sends no proof has no protection; a refresh
  token of such a session is bound to whoever refreshes it with a proof first.
- Cookies and API keys are not bound.
- Another server that reads your public keys but does not check DPoP takes a
  bound token as a bearer token (7.2).

The used proofs need up to about 50 MB and hold, per machine, roughly 6000
requests with a proof per second (about 2500 with the nonce); these two numbers
are worked out from the size of the table, not measured. When there is no room a
request gets 503; a proof is never forgotten early. The 401 that asks for a new
login (`fresh=`) names `Bearer` in its challenge, also for a bound token.

## Settings

| `[login]` | Default | |
| --- | --- | --- |
| `access`, `idle`, `refresh` | `"15m"`, `"7d"`, `"30d"` | life of an access token, of an unused session, of any session |
| `name` | `"vector2"` | the `aud` of the tokens |
| `issuer` | | the public address, such as `"https://login.example.com"`: the `iss` of the tokens |
| `publish` | `true` | serve the public keys, for other servers ([oidc.md](oidc.md)) |
| `dpop` | `"off"` | tokens bound to a key of the client, see above |
| `totp`, `api_keys`, `sign_up`, `cookie`, `confirm_mail` | `false` | |
| `change_mails` | `true` | a mail to the owner when the login changes (needs `mail`) |
| `database` | `[db]` | which database entry |

## The signing key

In `dev` without a key every start signs with a new key, so old tokens stop. Each
worker makes its own: to try several workers set the key in `dev` too.
Every other flavor needs one. Make it and store it, sealed, in `secrets.toml`:

```sh
vector2 secrets init --flavor release
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -outform DER | base64 -w0
vector2 secrets set login.key --flavor release     # paste the line above
```

With `totp = true` also set `login.data` (`openssl rand -base64 32`).

### A new key, without a stop

```sh
openssl rand -base64 32 | vector2 secrets set login.data --flavor release   # once
vector2 db generate && vector2 migrate --flavor release
vector2 login rotate-key --flavor release
```

`rotate-key` puts a new private key into the database, sealed with
`login.data`. Every worker reads it within 5 seconds and publishes it; it signs
after 330 seconds, when other servers have it too (`--in 1h` waits longer, at
least `10s`). The old public key stays until the last token that it signed has
ended. Nothing restarts. Only one new key can wait at a time.

A key that leaked: `vector2 login rotate-key --now`. The new key signs at once
and every older access token stops at this app. An app with `oidc` keeps the
leaked public key until it reads the keys again (`refresh_interval`, 5 minutes),
and takes tokens signed with it until then: restart those apps at once; clients get new ones with their refresh
token. Then take `login.key` and `login.previous` out of the leaked state: set a
new `login.key` at the next deploy.

- From the first `rotate-key` on, the keys in the database sign. `login.key` is
  still needed to start, and checks tokens until the last one of it ended.
- Keep the database safe: whoever can delete rows of `v2_signing_keys` brings
  `login.key` back.
- While a worker cannot read the database it keeps the keys that it has, so it
  learns of `--now` only afterwards.
- A new `login.data`: keep the old one as `login.previous_data`. The two-step secret
  of a person moves to the new key when they log in with a code of their app. Take
  `previous_data` out when everybody did; for somebody who did not, a login gives 500
  until an admin calls `stop_two_step`.
