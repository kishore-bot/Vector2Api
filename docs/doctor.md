# `vector2 audit` and `vector2 doctor`

Both run only when you run them. Nothing of them is in a served app.

## Audit: known faults in your packages

Libraries that your app uses can have security holes that became known after you
installed them. `audit` finds those that are published:

```
vector2 audit                      # asks api.osv.dev
vector2 audit --save answer.json   # and keeps the answer
vector2 audit --offline answer.json
```

It reads the exact versions from `uv.lock`, else `pylock.toml`, else
`requirements.txt` (`name==version`), else what `.venv` holds.

**What is sent:** the names and versions of packages of the public index
(pypi.org), over TLS, to `api.osv.dev`. Nothing else. Packages from another
index, git or a folder are not sent; they are listed as NOT checked. An
installed environment cannot tell which index a package came from, so use a
lock file if some names are private. A proxy (`HTTPS_PROXY`) is not used.

`--offline` sends nothing. It uses a file that `--save` wrote. A package or
version that the file does not hold is "not checked".

| Exit code | Meaning |
| --- | --- |
| 0 | every package of the public index was checked, no known fault |
| 1 | a known fault |
| 2 | could not check all of it (no network, bad answer, no exact version) |

## Doctor: can this computer run the app?

```
vector2 doctor [--flavor uat] [--app shop/app.py] [--json]
```

It looks at Python, the engine, the event loop, every module library and its contract,
`vector.toml`, the port, the certificate dates, each database (a connection
within 3 seconds, no login), free disk and the open file limit. It changes
nothing and does not import the app; `vector2 check` does that. One line each:
`ok`, `warning` or `fault`. Exit code 1 when there is a fault.
