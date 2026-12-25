# 🔑 Login

Accounts in your database and ready routes. The engine checks every token before any Python runs.

> [!NOTE]
> New in 0.4.0. It replaces `[auth]` (tokens of another provider) and `tokens=`; an app has one of them.

## One file

```python
from vector2 import App, provider
from vector2.login import Login, SignIn

from features.orders.unit import Orders


@provider
def login() -> Login:
    return Login(sign_up=True, tenant="acme", cookie=True, origins=("https://shop.example.com",),
                 access="15m", refresh="30d")


app = App(Orders, SignIn, provide=[login])
```

`provide=[login]` is not needed when the function is in the module of a unit.

Then make a signing key and the tables:

```sh
python -m vector2.login.new_key          # prints a key
vector secrets set login.key             # paste it
vector db generate && vector db apply
```

In dev without a key, the app makes one for this run and warns. Other flavors stop without a key.
To change keys, store the old one as `login.previous` and the new one as `login.key`.
The migrations are for PostgreSQL; elsewhere use `db.create_tables(*vector2.login.stored.MODELS)`.

### All options of `Login`

| Option | Default | Meaning |
| --- | --- | --- |
| `sign_up` | `False` | Anybody may make an account |
| `tenant` | `None` | The tenant of every new user. Without it, write a [`Membership`](#who-gets-which-tenant) |
| `cookie` | `False` | Tokens in cookies, for a website. Needs `origins` |
| `origins` | `()` | The websites that may use the cookies and passkeys, such as `https://shop.example.com`. Always `https`, no path |
| `access` | `"15m"` | How long an access token works: 30 seconds to 1 day. `s`, `m`, `h` or `d` |
| `refresh` | `"30d"` | How long a session lasts: 1 minute to 366 days |
| `api_keys` | `False` | Turns on `/auth/keys` |
| `totp` | `False` | Allows two-step login. Needs `TwoStepSignIn` and `login.data` |
| `passkeys` | `""` | The host name that passkeys belong to. Needs `PasskeySignIn` and `origins` |

A wrong value stops the app at its start, with a text that says what is wrong.

### All keys in the vault

| Key | For | Make it with |
| --- | --- | --- |
| `login.key` | Signs the access tokens | `python -m vector2.login.new_key` |
| `login.previous` | Still accepted after a key change. Remove it after the `access` time | the old `login.key` |
| `login.data` | Encrypts the two-step secrets | `python -m vector2.login.new_key data` |
| `login.previous_data` | Still opens what the older key encrypted | the old `login.data` |

### The calls

```sh
export CURL_CA_BUNDLE=.vector/cert.pem                   # in dev. Set [server] http_tcp = true for a curl without HTTP/3
U=https://localhost:8443/auth
J="content-type: application/json"

curl $U/login -H "$J" -d '{"username":"ann","password":"correct horse battery"}'
# {"expires_in":900,"access_token":"eyJ...","refresh_token":"23fe..."}

curl $U/me -H "authorization: Bearer $ACCESS"
curl $U/refresh -H "$J" -d "{\"refresh_token\":\"$REFRESH\"}"   # keep the new pair, the old one is used up
curl $U/logout  -H "$J" -d "{\"refresh_token\":\"$REFRESH\"}"
```

## Routes of `SignIn`

| Route | Body | Does |
| --- | --- | --- |
| `POST /auth/sign-up` | `username`, `password`, `invite` | New account, logged in |
| `POST /auth/login` | `username`, `password` | New session |
| `POST /auth/refresh` | `refresh_token` | New access and refresh token |
| `POST /auth/logout` | `refresh_token` | Ends this session |
| `POST /auth/logout-all` | | Ends all sessions |
| `POST /auth/password` | `old`, `new` | New password, ends the other sessions |
| `GET /auth/me` | | The account and its permissions |
| `POST /auth/keys`, `GET /auth/keys`, `DELETE /auth/keys/{id}` | `name`, `password`, `permissions`, `expires_in` | API keys, with `Login(api_keys=True)`. A new key asks for the password again |

With `cookie=True` the body of refresh and logout is `{}`.

## Who gets which tenant

`Login(tenant="acme")` puts every new user in one tenant. Else write a `Membership`:

```python
@provider
class Teams(Membership):
    access: Access

    async def tenant(self, new: SignUp) -> str:
        if new.invite != "a-secret-that-you-check":
            raise Forbidden("you need an invite")
        return "acme"

    async def joined(self, user: User) -> None:        # a failure removes the account
        await self.access.first_admin(user.tenant, user.id, Admin)

    async def permissions(self, user: User) -> list[str]:  # names in the token, or role names
        return ["orders:read"]
```

The body never names the tenant. Stored roles of [access](access.md) work for these users.

## Tokens

- **Access token**: a JWT signed with ES256, 15 minutes by default. It cannot be taken back before that:
  log out and a new password end the sessions, not a token that is already out.
- **Refresh token**: works once. Only a hash is stored. A used one that comes back ends its session,
  so two requests with the same token at once never both win. A client must not refresh twice in parallel.
- `refresh` counts from the login, not from the last use.

## Cookies

`cookie=True` puts the tokens in `__Host-` cookies (Secure, HttpOnly, SameSite) and not in the answer.
Every method but GET and HEAD with a cookie needs an `Origin` that is in `origins`, also behind a proxy.
A request with an `Authorization` header never uses the cookie. A `GET` or a WebSocket that names another
`Origin` is refused too.

In the page, no code ever sees a token:

```js
const post = (path, body = {}) => fetch("https://api.example.com" + path, {
  method: "POST",
  credentials: "include",                                  // send and keep the cookies
  headers: {"content-type": "application/json"},
  body: JSON.stringify(body),
});

await post("/auth/login", {username, password});
let answer = await post("/orders", {product: "pen"});
if (answer.status === 401 && (await post("/auth/refresh")).ok) {
  answer = await post("/orders", {product: "pen"});        // the access token was over
}
```

If the page and the API have different host names, both must belong to the same site, such as
`shop.example.com` and `api.example.com`, and CORS must allow the page:

```toml
[cors]
origins = ["https://shop.example.com"]
credentials = true
```

Refresh once at a time: two tabs that send the same refresh cookie at once end the session. Let one tab do it,
for example with `navigator.locks.request("refresh", ...)`, and look first whether another tab was faster.

## API keys

A key starts with `vk_`, is shown once, and is sent as a bearer token. It acts for its owner with at most
the permissions it was given, and never with a role that the owner lost. A key cannot change the password,
make keys or log out. A change counts in other workers after 5 seconds. If the database is down, keys
get a 503 after about 10 seconds; signed tokens keep working.

A key also loses what `Membership.permissions` no longer gives its owner, within 5 seconds. If your
`Membership` has that method, each worker calls it once for every owner of a key every 5 seconds, so keep it
quick: thousands of owners are too many. If it fails for one owner, only their keys stop.

A job or event listener that a key starts knows the user, but not the rights of the user's stored roles.

## Two-step login

```python
Login(totp=True, ...)                       # and App(Orders, SignIn, TwoStepSignIn)
```

```sh
python -m vector2.login.new_key data        # prints a key
vector secrets set login.data               # encrypts the secrets in the database
```

| Route | Body | Does |
| --- | --- | --- |
| `POST /auth/totp` | `password` | A secret and the `otpauth://` address for a QR code |
| `POST /auth/totp/confirm` | `code` | Turns it on. Returns 10 recovery codes, once |
| `POST /auth/totp/off` | `password`, `code` | Turns it off |

Then `/auth/login` takes `code` too. A right password without it is refused with the message
`vector2.login.CODE_NEEDED`. No code works twice, and wrong codes lock the account like wrong passwords.
Sessions that are already open stay open.

## Passkeys

```python
Login(passkeys="shop.example.com", origins=("https://shop.example.com",), ...)   # and PasskeySignIn
```

| Route | Body | Does |
| --- | --- | --- |
| `POST /auth/passkeys/options` | `password` | Challenge for a new passkey |
| `POST /auth/passkeys` | `name`, `client_data`, `attestation` | Stores it |
| `GET /auth/passkeys`, `DELETE /auth/passkeys/{id}` | | The passkeys of the user |
| `POST /auth/passkeys/login/options` | | Challenge for a login |
| `POST /auth/passkeys/login` | `credential_id`, `client_data`, `authenticator_data`, `signature` | New session |

All bytes are base64url. In the browser ask with `residentKey: "required"` (a login names no passkey, so the
device has to remember it), `userVerification: "required"`, `attestation: "none"` and `pubKeyCredParams`
-7 and -8. A passkey is the whole login: it needs no password and no code.
A challenge works once and for 5 minutes.

## Forgot password

```python
App(Orders, SignIn, PasswordReset, MailOutbox)   # needs [mail], PostgreSQL and `vector jobs run`
```

```toml
[password_reset]
url = "https://shop.example.com/reset"      # your page. The token comes after "#token="
```

`POST /auth/password/forgot` with `username` gives the same answer for every name; a job sends the mail,
when the name is a mail address. `POST /auth/password/reset` with `token` and `password` works once, within
30 minutes, and ends all sessions. The database keeps only a hash of the token, but the mail that waits in the
job queue holds the link until it is sent, or longer when sending fails. **API keys and passkeys stay**: after a stolen account, remove them.

## Your own unit

```python
@unit
class Team:
    accounts: Accounts

    @command(path="/members", allow=TeamCan.MANAGE)
    async def add(self, caller: Caller, body: Credentials) -> User:
        return await self.accounts.create(caller.tenant, body.username, body.password.reveal())
```

Also: `sign_up`, `log_in`, `refresh`, `log_out`, `log_out_all`, `change_password`, `user`.

## What an attacker can learn

A failed login is the same answer and takes the same time for a wrong password, an unknown name and a
locked account. **Sign-up is not like that**: it says that a name is taken. Names are unique in the whole
app, over all tenants. If that matters, turn sign-up off and invite by mail.

## Limits

- Five wrong passwords lock the account for 15 minutes. The count is per worker and in memory, so with
  4 workers an attacker gets up to 20 tries. Someone can also lock another user on purpose.
- Sign-up, login and refresh take 60 calls per minute from one address. Behind a proxy, name it in
  [`[proxy]`](routing-and-web.md#-the-clients-address), else all users share it.
- At most 4 password hashes run at once in a worker.

## Not built

- Deleting an account. `UserData.erase` empties your own tables, not those of the login.
- Mail confirmation, and another text for the reset mail.
- SMS codes, passkey attestation other than `none`, RS256 passkeys, login with a passkey without its challenge.
- A way for an admin to remove the two-step login or the passkeys of a user.
- Deleting or disabling an account through a route.
- MCP and `vector2-server` do not accept API keys or cookies.
- The API document names no 403 and 204 for the login routes, only `default`. So `vector test --fuzz` reports them.
