# A website on another address: `[cors]`

A browser lets a page call only its own server, unless the other server says that
it may. When your page is `https://shop.example` and the app answers at
`https://api.shop.example`, say so:

```toml
[cors]
origins = ["https://shop.example", "http://localhost:5173"]
```

Nothing else is needed for most apps. Without `origins` the app answers no browser of
another address, which is right when the page comes from the app itself.

| Key | Without it |
| --- | --- |
| `origins` | empty: off. Exact origins: scheme, host and port, no path, no `*.shop.example`. Or `["*"]` alone |
| `methods` | the methods that your routes have |
| `headers` | the headers that your routes declare, and the usual ones of the engine |
| `expose` | none: headers of an answer that the page may read, such as `["Location"]` |
| `credentials` | `false`. `true` lets the browser send cookies; then `"*"` is refused |
| `max_age` | 600 seconds that the browser keeps the answer to its question |

- `http://localhost:5173` and `http://127.0.0.1:5173` are two origins.
- It protects the users of a browser, not the app: `curl` and other servers never
  ask. Who may call a route is said by `allow=` ([roles.md](roles.md)).
- A cookie that writes needs an `Origin` of this server or of this list
  ([sessions.md](sessions.md)). So a wide list also widens who can write for a signed-in
  user.
- The browser says "blocked by CORS policy" also when the app answered an error
  before: look at the status of the answer first.
