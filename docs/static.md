# Static files

```toml
[modules]
use = ["static"]

[static]
dir = "public"          # a folder of the app
path = "/assets"        # public/logo.png is GET /assets/logo.png

[static.docs]           # more folders
dir = "site"
path = "/handbook"
```

`dir` and `path` are both needed. The key is `dir`, not `folder`: the engine uses
`folder` for the folder of the app. A path of a folder may lie inside another;
the closest one wins. A path that meets a route of the app stops the start.

A folder is public because you name it here. No token is asked.

## What is served

- Only files inside the folder. No `..`, no name that starts with a dot, and no
  link that leads out. A link inside the folder that leads to a hidden file is
  not served. Linux 5.6 or newer checks this while it opens the file; on Windows
  no link is followed (`windows.md`).
- `ETag`, `If-None-Match`, one `Range`, `If-Range` and `HEAD`.
- A name with a hash, such as `app.3f9a2b1c.js`, is cached for a year. Every
  other file is checked again with its ETag.
- The type is chosen from a fixed list by the end of the name, with `nosniff`.
- `app.js.br`, `app.js.zst` and `app.js.gz` beside `app.js` are sent to clients
  that take them. A packed file older than `app.js` is not used.
- A missing file is the 404 of the app.

## Memory and big files

| Key | Default | Meaning |
| --- | --- | --- |
| `small` | 262144 | Files up to this many bytes are answered from memory |
| `memory` | 33554432 | The most bytes of files kept in memory |

A kept file is read again when it changed. A bigger file is sent in pieces, and
each such download takes one of the seats of `[limits] max_live`, with a share
for each client. A site with many big downloads should raise `max_live`, and may
raise `small`.
