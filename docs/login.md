# The module `login`: your own accounts

Accounts, passwords (argon2id), access tokens (JWT, ES256), refresh tokens, API
keys, two-step login, passkeys and password reset. It is all done in Rust; your
code only says who may call what. For accounts of another provider (Google,
Keycloak, Entra) use `oidc`: [oidc.md](oidc.md).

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

## The routes

| Route | Body | Needs |
| --- | --- | --- |
| `POST /auth/sign-up` | `username`, `password` | `sign_up = true` |
| `POST /auth/confirm` | `token`, `password` | `confirm_mail = true` |
| `POST /auth/login` | `username`, `password`, `code` (two-step) | |
| `POST /auth/refresh`, `/auth/logout` | `refresh_token` | |
| `POST /auth/logout-all` | | a login |
| `POST /auth/password` | `old`, `new` | a login |
| `POST /auth/password/forgot`, `/reset` | `username` / `token`, `password` | `reset_url` and mail |
| `GET /auth/me` | | a caller |
| `POST`, `GET`, `DELETE /auth/keys` (`?id=`), `DELETE /auth/keys/all` | `name`, `password`, `permissions`, `expires_in` | `api_keys = true` |
| `POST /auth/totp`, `/totp/confirm`, `/totp/off` | `password` / `code` | `totp = true` |
| `/auth/passkeys...` | WebAuthn answers | `passkeys = "shop.example.com"` |

A website keeps the tokens in cookies instead: [sessions.md](sessions.md).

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
- After a password change with two-step login on, log in again: the code was
  not given.
- `@command` and `@query` take `fresh=`; for a stream or a `@session` use the
  list in `[security]`. A session asks when it opens, and again at each later
  check of its caller.
- Work in the background and calls between services of a split app, which do not
  carry the token, never pass.
- With `oidc`, the provider's `auth_time` claim counts; its website sessions
  never pass.
- A website on another host reads the header only if `[cors]` exposes it.

## When a session ends

Logout, "log out everywhere", a new password, switching an account off and
deleting it also end its access tokens: every worker refuses them within about
10 seconds. A password reset removes the API keys too; passkeys stay.

## Settings

| `[login]` | Default | |
| --- | --- | --- |
| `access`, `idle`, `refresh` | `"15m"`, `"7d"`, `"30d"` | life of an access token, of an unused session, of any session |
| `name` | `"vector2"` | the `aud` of the tokens |
| `issuer` | | the public address, such as `"https://login.example.com"`: the `iss` of the tokens |
| `publish` | `true` | serve the public keys, for other servers ([oidc.md](oidc.md)) |
| `totp`, `api_keys`, `sign_up`, `cookie`, `confirm_mail` | `false` | |
| `database` | `[db]` | which database entry |

## The signing key

In `dev` without a key every start signs with a new key, so old tokens stop.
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
- Change `login.data` with `login.previous_data` as long as old rows are there.
