# Sessions of a browser

The module `login` keeps the login of a browser. Other values that a browser
keeps, such as a cart, are [sessions in a cookie](cookie_sessions.md), which
need no module and are never a login.

```toml
[login]
cookie = true
origins = ["https://shop.example.com"]
access = "15m"    # how long one access token works
idle = "7d"       # a session that is not refreshed for this long ends
refresh = "30d"   # the longest a session lives at all
```

## The two cookies

| Cookie | What it holds | Attributes |
| --- | --- | --- |
| `__Host-access` | a signed token, checked without the database | `Secure; HttpOnly; SameSite=Lax; Path=/` |
| `__Host-refresh` | `<session>.<secret>`, used once | `Secure; HttpOnly; SameSite=Strict; Path=/` |

A website refreshes with `POST /auth/web/refresh` and logs out with
`POST /auth/web/logout`. The answers hold no token, so no script can read one. A
client that sends no `Origin` (an app, not a browser) gets the tokens in the body.

The session is a row in the database, and the refresh cookie holds only its id
and a secret. A sealed cookie that holds everything could not be ended at once.

- Every refresh gives a new secret. A secret that is used twice ends the session.
- Logging out one session ends its refresh token and its access token. So do "log
  out everywhere", a password change or reset, and switching off or deleting the
  account. Other workers learn it from the database within about 5 seconds, and
  the engine may keep an answer for 5 more.
- No token works longer than the session.

## Requests from other websites

A browser sends cookies by itself. So every request with the cookie that may
change something (every method but `GET` and `HEAD`) needs exactly one `Origin`,
and another website is answered 403 before your handler runs. Your own routes
take the origin of this server and those of `[cors] origins`; the `/auth` routes
check `[login] origins`. So a website on another host must be in both lists.
Never change anything in a `@query`.

## Users of an outside provider

`oidc` signs a browser in with a sealed cookie that holds the session. Its logout
clears the cookie in that browser; a copy of the cookie works until it expires.
