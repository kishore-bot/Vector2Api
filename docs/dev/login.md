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
| `POST /auth/keys`, `GET /auth/keys`, `DELETE /auth/keys/{id}` | `name`, `permissions`, `expires_in` | API keys, with `Login(api_keys=True)` |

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
A request with an `Authorization` header never uses the cookie.

## API keys

A key starts with `vk_`, is shown once, and is sent as a bearer token. It acts for its owner with at most
the permissions it was given, and never with a role that the owner lost. A key cannot change the password,
make keys or log out. A change counts in other workers after 5 seconds. If the database is down, keys
get a 503 after about 10 seconds; signed tokens keep working.

The names that `Membership.permissions` gave are kept with the key. If you take one away there, remove the keys.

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
- Sign-up, login and refresh take 60 calls per minute from one address. Behind a proxy all users share it.
- At most 4 password hashes run at once in a worker.

## Not built

- "Forgot my password" and mail confirmation.
- Deleting or disabling an account through a route.
- MCP and `vector2-server` do not accept API keys or cookies.
