# The module `oidc`: accounts of another server

`oidc` checks the signed tokens of an OpenID Connect or OAuth server: Google,
Keycloak, Entra, or your own 2.0 app with the module [`login`](login.md). It
asks that server only for its public keys, not for each request.

```sh
vector2 install oidc
```

## Two apps: one signs in, another trusts it

The first app has the accounts. `issuer` is its public address, and `name` says
whom the tokens are for:

```toml
[server]
http_tcp = true
cert = "certs/login.pem"
key = "certs/login.key"

[modules]
use = ["db", "sqlite", "login"]

[db]
kind = "sqlite"
name = "accounts.db"

[login]
issuer = "https://localhost:8443"
name = "shop-api"
sign_up = true
tenant = "acme"
permissions = ["orders:read"]
```

The second app has no accounts and no database. `issuer` and `audience` are the
two words of the first app:

```toml
[server]
http_tcp = true
port = 8444

[modules]
use = ["oidc"]

[oidc]
issuer = "https://localhost:8443"
audience = "shop-api"
ca = "certs/ca.pem"       # only for a certificate of your own authority
```

```python
from vector2 import App, Caller, query, unit


@unit
class Orders:
    @query(allow="orders:read")
    async def mine(self, caller: Caller) -> list[str]:
        return [caller.tenant, caller.user_id]


app = App(Orders)
```

A token from `POST https://localhost:8443/auth/login` now works at
`https://localhost:8444/orders/mine`, with the same tenant, user and
permissions.

Addresses of an issuer are `https`. Only in `dev`, plain `http` to localhost is
taken too. On one computer the two apps need a certificate that the second one
trusts; make your own authority and one certificate for `localhost`:

```sh
mkdir -p certs
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30 \
  -subj /CN=test-authority -addext keyUsage=critical,keyCertSign,cRLSign \
  -keyout certs/ca.key -out certs/ca.pem
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj /CN=localhost \
  -keyout certs/login.key -out certs/login.csr
printf 'subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\nauthorityKeyIdentifier=keyid\n' > certs/names
openssl x509 -req -in certs/login.csr -CA certs/ca.pem -CAkey certs/ca.key -CAcreateserial \
  -days 30 -extfile certs/names -out certs/login.pem
```

## Sign people in on your website (Google, Entra, Keycloak)

The people have accounts at the provider, and your app has none. Register the app there
as a "web application", with the address `https://YOUR-HOST/auth/oidc/callback`. It gives
you a client id and a secret:

```toml
[modules]
use = ["oidc"]

[oidc]
issuer = "https://accounts.google.com"
client_id = "1234.apps.googleusercontent.com"
redirect_uri = "https://shop.example/auth/oidc/callback"
tenant = "main"                 # everybody is in this tenant
after_login = "/home"           # a path of this app; "/" when left out
session_seconds = 3600          # from 60 to 86400
```

```sh
vector2 secrets set oidc.client_secret --flavor release    # from the provider
openssl rand -base64 32 | vector2 secrets set oidc.cookie_key --flavor release
```

There is nothing to write in Python. The module brings three routes:

| Route | What |
| --- | --- |
| `GET /auth/oidc/login` | a link to it on your page signs somebody in; `?return_to=/orders` brings them back to that page |
| `GET /auth/oidc/callback` | where the provider sends them back to; it checks the answer and sets the cookie |
| `POST /auth/oidc/logout` | ends the session in this browser; only a page of your app may ask |

After that your routes get the `Caller` as with any token. The cookie is sealed and no
script can read it. A command with the cookie needs the `Origin` of your app, so another
website cannot write for a signed-in person ([sessions.md](sessions.md)).

- **Who is it?** `user_id` is the claim `sub`, which never changes. `user_claim = "email"`
  reads better, but an address can move to another person. With it a token must say
  `email_verified = true`: one that says nothing, or says the address is unproven, is
  refused (401). Some providers never send this claim (Microsoft Entra). For them write
  `require_email_verified = false`: a token without the claim is then taken, one that
  says `false` is still refused, and the start warns you. Do it only when nobody can
  choose the address there.
- **What may they do?** `permissions_claim` names a claim of the provider. Most providers
  send none: then give roles in your app ([roles.md](roles.md#the-first-admin-of-a-tenant)).
- **Which company?** In place of `tenant` write `tenant_claim = "hd"` (Google) or `"tid"`
  (Entra). Anybody with an account at the provider can sign in, so list who may:
  `tenants = ["shop.example"]`.
- **Several providers:** `[oidc.google]` and `[oidc.entra]`, each with `kind = "oidc"`. The link
  is then `/auth/oidc/login?provider=google`, each `redirect_uri` ends with
  `?provider=google`, and a user is `google:SUB`, so two providers never share one.
- A session ends after `session_seconds`. Switching the account off at the provider stops
  the next sign-in, not the running session.
- With `audience` as well the same app also takes tokens of programs. It must differ from
  `client_id`.

## Bound tokens (DPoP)

With `dpop = "optional"` or `"required"` under `[oidc]` the app takes tokens that
the provider bound to a key of the client (`cnf.jkt`, RFC 9449) with a proof of
that key, and with `required` only those. With `off`, the default, such a token
is refused. Set `[security] dpop_origins` to the addresses that clients use. The
checks are those of [login.md](login.md#a-stolen-token-is-worthless-dpop).

## What the second app cannot know

- A logout, a new password or a switched-off account at the first app: the
  token works at the second one until it ends by itself (`access`, 15 minutes).
- API keys (`vk_...`) are no signed tokens: only the app that made them takes
  them.
- Each app that takes a token can send it on to another app with the same
  `audience`. Give apps that do not trust each other different `name`s.

## What the first app publishes

| Address | What |
| --- | --- |
| `/.well-known/jwks.json` | the public keys (RFC 7517), kept for 5 minutes by readers |
| `/.well-known/oauth-authorization-server` | the address of the keys (RFC 8414), only with `issuer` |

`[login] publish = false` switches both off. Any language can check the tokens
with these: ES256, `typ` `at+jwt`, and check `iss`, `aud` and `exp`. Without the
module [`oauth`](oauth.md) the document is for finding keys only: `/auth/login` is not an
OAuth token endpoint. With it, other programs get tokens too, and this app keeps the
limits of such a token, also when its own roles would give the person more.

In `dev` without `login.key` every start makes a new key, so the published key
changes at each start.
