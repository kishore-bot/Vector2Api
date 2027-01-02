# vector2 build

One command makes one file of your app for a server. In it are Python, the engine, the
modules in use, your libraries and your code. The server needs no Python, no pip and no
compiler. It is a module for your own computer: `vector2 install build`.

```bash
vector2 build                            # release, for the kind of this computer
vector2 build uat                        # the same for uat
vector2 build dev                        # quick, for a computer of your team
vector2 build --platform windows-x86_64  # or linux-x86_64
vector2 build --out made --json          # another folder, one line for a program
```

```text
build  shop 1.4.0 for linux-x86_64, Python 3.15.3, flavor release
  checked     vector2 check --flavor release: ok
  modules     db, pulse, sqlite
  left out    tests, type files, tkinter, idlelib, pip, uvloop, the tool build
  never in    .env, certs (keys, databases and .env files)
  started     ready in 138 ms, 51.6 MB of memory
dist/shop-1.4.0-release-linux-x86_64.tar.gz   36.5 MB (100.8 MB unpacked)
sha256 d73e...
```

It needs [uv](https://docs.astral.sh/uv/), and `name` and `version` in `pyproject.toml`.
Your project is not changed. Python comes from the network once and stays in the cache of uv.

| Exit code | Meaning |
| --- | --- |
| 0 | made |
| 1 | not made: the message says what to do |
| 2 | made, but it did not start on this computer |

## The flavors

- **release, uat**: small and closed. Without tests, type files and pip. Python is
  translated ahead, so a start does not do it. So do not edit files on the server: build again.
- **dev**: everything of the folder but `.venv`, caches and keys. Not for a public server.

The word is also the flavor that the package starts with.

## Before the first build

A server has its own places for keys and data. In a package they would be lost or read by
others, so the build stops until they have a whole path:

```toml
[flavors.release.server]
cert = "/run/credentials/shop.service/server.pem"
key = "/run/credentials/shop.service/server.key"

[flavors.release.db]
name = "/var/lib/shop/shop.db"       # only for SQLite
```

Libraries come from `requirements.lock`, with hashes. Name them in `pyproject.toml` too:

```bash
uv pip compile requirements.in --generate-hashes --only-binary :all: \
    --python-version 3.15 --python-platform x86_64-manylinux_2_28 -o requirements.lock
```

Nothing is fetched without a hash. For the engine the index itself says the hash at the time of
the build. What came from `wheels/` has none, and the output names it.
Nothing is compiled: each library needs a ready file (a wheel) for the server. Without a
network, or for an engine of your own, put the wheels into `wheels/`, as for the
[container](container.md#before-the-build).

## What never goes in

`.env` files, `*.pem`, `*.key` and other keys, the folder `certs`, `.vector/`, databases, and
every file with a private key inside, whatever its name. `secrets.toml` goes in with the
sealed values of this one flavor; its key does not. `vector.toml` loses its comments and the
sections of other flavors, when it has any. Public certificates are `*.pem` too:
put a `ca.pem` on the server and write its whole path.

A link that leaves the folder of the app stops the build. To leave out more:

```toml
[build]
leave_out = ["notes", "docs/drafts"]   # from the folder of the app
platform = "linux-x86_64"              # when it is always the same
```

## On the server

`START.txt` in the package has all commands with the names of your app. For Linux with
systemd: put the keys into `/etc/shop`, unpack to `/opt/shop`, set the link `current`, copy
`shop.service`, start. The next version is unpacked beside the old one. To go back, set the
link to the old folder and restart. A restart refuses new connections for a moment, and
going back does not undo a change of the tables.

The service runs as a user for this app only (`v2-shop`), which `START.txt` makes once. It can
write to `/var/lib/shop` and a `/tmp` of its own, and gets its keys from systemd. With the module
`sandbox` the file is looser and says why.

By hand, or on Windows: `bin/shop run` or `bin\shop.cmd run`. `run` and `check` know their
flavor. To every other word, add it: `bin/shop migrate --flavor release`.

## Is it really this package?

Compare the SHA-256 that the build printed with the file on the server **before** you unpack
it, and send the number on another way than the file. The same input gives the same bytes
on the same kind of computer, so a second person can build it too. `about.json` has the hash of every file: it finds a
damaged file, not an attacker, who can change both. `sbom.json` lists Python and the
packages inside (CycloneDX 1.6), for programs that look for known faults.

A new Python or engine with a repair reaches the server only with a new build.

## The trial start

After packing, the package is started on this computer with a certificate, a port and
SQLite files of its own, and asked. This is left out, and the output says `NOT STARTED`:

- when the package is for another system;
- when a module in use, such as `postgres` or `mail`, or `[cache]` talks to other computers:
  the trial must not reach your real servers;
- when `release` or `uat` has sealed secrets.

`vector2 check` runs inside the package also then, unless it is for another system. Start
hooks (`@on_start`) do run in the trial.

## Limits

- An app in one piece, in `app.py`. For a [split app](services.md) use the container.
- Linux and Windows, x86-64. There are no wheels for ARM and macOS yet.
- Linux needs glibc 2.28 or newer. Wheels that you made yourself may need a newer one; the
  output says which.
- A file is at most 4 GB, and a package for Windows holds no links.
