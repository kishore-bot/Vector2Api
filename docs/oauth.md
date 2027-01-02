# The module `oauth`: your app as the login server of other apps

With `oauth` other programs get access to your app in the name of a person, without ever
seeing a password: an app on a phone, a website of a partner, an AI agent, a television,
or a script of your own. And another app can let people sign in with the account that
they have in yours. It is OAuth 2.0 with OpenID Connect, on top of the accounts of
[`login`](login.md).

To let people sign in to your app with Google or Entra you need [`oidc`](oidc.md), not
this module.

```sh
vector2 install db sqlite login oauth
```

## Set it up

```toml
[server]
http_tcp = true

[modules]
use = ["db", "sqlite", "login", "oauth"]

[db]
kind = "sqlite"
name = "shop.db"

[login]
issuer = "https://login.example.com"      # the public address of this app
cookie = true                             # people sign in with a browser
origins = ["https://login.example.com"]
sign_up = true
tenant = "acme"
permissions = ["orders:read", "orders:write"]

[oauth]
login_page = "/login"                     # your page; people come back from it
device = true                             # only when you need it, see below

[oauth.clients.phone]                     # an app with people
redirect = ["https://shop.example/callback", "http://127.0.0.1/callback"]
permissions = ["orders:read"]

[oauth.clients.partner]                   # a website with a server of its own
redirect = ["https://partner.example/auth/callback"]
secret = true
permissions = ["orders:read"]

[oauth.clients.nightly]                   # a program without a person
secret = true
tenant = "acme"
permissions = ["orders:read"]

[oauth.clients.tv]                        # a device without a browser
permissions = ["orders:read"]
```

```sh
openssl rand -base64 32 | vector2 secrets set oauth.partner.secret --flavor dev
openssl rand -base64 32 | vector2 secrets set oauth.nightly.secret --flavor dev
```

Your routes stay as they are. A token of a program is checked like any other:

```python
from vector2 import App, Caller, query, unit


@unit
class Orders:
    @query(allow="orders:read")
    async def mine(self, caller: Caller) -> list[str]:
        return [caller.tenant, caller.user_id]


app = App(Orders)
```

## Which kind of client

| The program | Write | It gets tokens with |
| --- | --- | --- |
| An app on a phone, in a browser or on a computer | `redirect` | a page that asks the person (code flow with PKCE) |
| A website with a server | `redirect` and `secret = true` | the same, and its secret |
| A program without a person | `tenant` and `secret = true` | its secret alone (client credentials) |
| A television, a terminal | no `redirect`, and `[oauth] device = true` | a short code that the person types elsewhere |

- `redirect` lists each address in full. It must be `https`, or `http` on `127.0.0.1` or
  `[::1]`, where the program may take any port. `localhost` and `*` are refused.
- An app that runs in a browser on another address also needs that address in
  [`[cors] origins`](cors.md), to ask for its tokens.
- `permissions` is the most that the client can ask for. The name of a permission is also
  the name of the scope.

## Your login page

Somebody who is not signed in is sent to `login_page?return_to=...`. Sign them in with
`POST /auth/login` and send them back to `return_to`. Only go to a path that starts with
`/oauth/`: the address of your page can be written by anybody.

```html
<form id="login">
  <input name="username" autocomplete="username" required>
  <input name="password" type="password" autocomplete="current-password" required>
  <button>Sign in</button>
</form>
<script>
  const form = document.getElementById("login");
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const sent = JSON.stringify(Object.fromEntries(new FormData(form)));
    const reply = await fetch("/auth/login", {
      method: "POST", headers: {"content-type": "application/json"}, body: sent,
    });
    const to = new URLSearchParams(location.search).get("return_to") ?? "/";
    if (reply.ok) location.assign(to.startsWith("/oauth/") ? to : "/");
  });
</script>
```

- The address also has `prompt=login` when the client wants a new login. Ask for the
  password then, also of somebody who is signed in, or they are sent in a circle.
- An access cookie lasts 15 minutes. Call `POST /auth/web/refresh` first when your page
  opens, so that people who are signed in do not see the form.

Then the module shows its own page: which program, where its answer goes, and what it
will be able to do. The person is asked each time.

## What a token may do

- Never more than the person allowed, and never more than the person may do at that
  moment. With [roles](roles.md) the role counts, inside these limits. Take the role
  away and the program loses it too.
- It is not the person. It cannot change the password, make API keys, sign the person out
  or allow another program.
- The program can read its token, and the token holds the names of all permissions of the
  person (`v2_held`), also those it may not use: your other apps find roles by them. So put
  nothing private into the name of a permission or role.
- A program without a person is the caller `client:NAME` in its tenant.
- Take a permission out of the settings of a client, and it is gone at its next refresh,
  also where people had allowed it.
- An access token works for `[login] access` (15 minutes). The refresh token works once
  and gives the next pair. One that is used twice ends the access of that program, so a
  program that does several things at once refreshes in one place.
- "Log out everywhere", a new password, and an account that is switched off or deleted end
  the access of every program. Other workers learn it within about 10 seconds.
- A program gives its access back with `POST /oauth/revoke` and its refresh token.

## What the other side needs

Most libraries need only the issuer, `https://login.example.com`. They read the rest from
`/.well-known/oauth-authorization-server` or `/.well-known/openid-configuration`.

| Address | What |
| --- | --- |
| `GET /oauth/authorize` | asks the person; needs `code_challenge` with `S256`, for every client |
| `POST /oauth/token` | `authorization_code`, `refresh_token`, `client_credentials`, device code |
| `POST /oauth/revoke` | ends the access of a refresh token |
| `POST /oauth/device_authorization`, `GET /oauth/device` | sign in on a device; only with `device = true` |
| `/.well-known/jwks.json` | the public keys |

Tokens are signed with `ES256`. An OpenID Connect library that takes only `RS256` must be
told. Tried with Authlib 1.10.

With the scope `openid` the answer has an `id_token` too: `sub`, `preferred_username`,
`tenant`, and `auth_time`. Another Vector2 app signs people in with it like this:

```toml
[oidc]
issuer = "https://login.example.com"
client_id = "partner"
redirect_uri = "https://partner.example/auth/oidc/callback"
```

A program without a person is the easiest with the [module `http`](http.md#your-app-signs-in-by-itself).

## AI agents (MCP)

An agent signs in like any other program, and the person sees what it will be able to do.
Make a client for it, and say in [`[mcp]`](mcp.md) that this app is the login server:

```toml
[oauth.clients.agent]
redirect = ["http://127.0.0.1/callback"]
permissions = ["orders:read"]

[mcp]
tools = ["Orders.mine"]
resource = "https://login.example.com/mcp"
authorization_servers = ["https://login.example.com"]
```

Give the agent the address of `/mcp` and the client id `agent`. Tried with the official
Python client (`mcp` 2.4.1).

- The endpoint and the login server must be the same app: a token for the address of
  another server is refused (`invalid_target`).
- The client must take its answer at `127.0.0.1` and not at the name `localhost`, and you
  must be able to enter a client id. A client that wants to register itself, or to name
  itself with a web address, is not served yet.

## Sign in on a device

The device shows a code, and the person types it at `/oauth/device` in a browser. The weak
point is the person: somebody can send them a code by mail or chat and get into their
account. The page says so, a code lives for ten minutes, and it belongs to the first
person who opens it. Still, switch `device` on only for programs that cannot open a browser.

## Bound tokens (DPoP)

With `[login] dpop = "optional"` a client that sends a proof to `/oauth/token` gets
tokens that only its key can use. With `"required"` every client must. MCP clients send
no proof, so they need `"optional"`.

## When something does not work

| You see | Why |
| --- | --- |
| A page "This link does not work" | the client is not known, or the address is not exactly one of `redirect`. Nothing is sent to an address that you did not write |
| `invalid_request` about `code_challenge` | the library does not send PKCE. Switch it on |
| `invalid_grant` | a code or refresh token is used, too old (a code: 60 seconds), of another client, or the person ended the access. Ask the person again |
| `invalid_client` (401) | the secret is wrong, or the client has none and sends one |
| `invalid_scope` | the client asks for more than its `permissions` |
| The start stops: `[login] issuer` | the public address is missing, or it is not `https` |

Update the apps that trust your tokens with `oidc` first: an older one does not know the
limits of a program, and with roles of its own it could give it more.

## Not here

The implicit and the password flow (they are unsafe), open registration of clients, a
page where people see and end the access of programs, and `userinfo`.
