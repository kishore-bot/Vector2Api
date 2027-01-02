# A container of the app

`vector2 new NAME` also writes `Containerfile` and `.dockerignore`. Podman and
Docker read the same two files. A server without them gets one file with everything from
[`vector2 build`](build.md). For an app that is there:

```bash
vector2 new container                  # in the folder of the app
vector2 new container --app shop.py
```

No file is ever overwritten. `vector2 new NAME --no-container` leaves them out.
A split app (shape `services`) also gets `compose.yaml`.

## Before the build

1. **The engine and its modules.** With a released `vector2api` there is nothing to do:
   the engine comes from PyPI, and each module from the address and with the hash that
   `vector2 install` wrote into `pyproject.toml`. For a build without a network, or with
   an engine of your own, put into `wheels/` the **Linux** wheels, for the processor of
   the image, of `vector2api`, of each module that `pyproject.toml` names, and of
   `uvloop`. Wheels for Windows or macOS do not work in the image. When there is an engine
   in `wheels/`, no package of ours is taken from an index.
2. **Libraries of your own.** They come from `requirements.lock`, with hashes.
   List only them in `requirements.in`, never `vector2api`:

   ```bash
   uv pip compile requirements.in --generate-hashes \
       --python-version 3.15 --python-platform linux -o requirements.lock
   ```

   Name them in `[project] dependencies` of `pyproject.toml` too. A library that
   is named there and is not locked stops the build. A `uv.lock` is not read.

## Build

```bash
podman build -t shop .
docker build -f Containerfile -t shop .
```

`new` shows the two commands of the program that it finds (Podman first).

The image has Python, the virtual environment and the app. It has no compiler,
no cache of packages, no tests, no keys and no `.env` files. The app runs as
user 10001. It can write to `/data` only (and to `/tmp`, which is in memory),
so put databases into `/data`.

## Certificates

`release` needs a certificate. Add this to `vector.toml`; `new` prints it and
does not write it, because `vector2 check` then reads all of `release` too (a
secret must be stored for `release` as well):

```toml
[flavors.release.server]
cert = "certs/server.pem"
key = "certs/server.key"
```

Put your two files in `certs/`. They are mounted read-only and are never part of
the image.

User 10001 must be able to read the key:

- **Podman without root:** `--userns=keep-id:uid=10001,gid=10001` maps your own
  user to it. The printed run command has it. Remove it when Podman runs as root,
  and give the key to user 10001.
- **Docker on Linux:** `sudo chown 10001 certs/server.key`. Do the same for every
  other key that is mounted: `.vector/keys/release.key`, and in a split app each
  `.vector/services/release/NAME.key`.
- With SELinux add `,z` after `:ro`.

## Run

```bash
podman run --rm --read-only --tmpfs /tmp --stop-timeout 30 \
    --userns=keep-id:uid=10001,gid=10001 \
    -p 8443:8443/udp -p 8443:8443/tcp \
    -v ./certs/server.pem:/app/certs/server.pem:ro \
    -v ./certs/server.key:/app/certs/server.key:ro \
    -v shop-data:/data shop
```

The same line without `--userns` works with `docker run`. HTTP/3 is UDP, so
`/udp` is needed. The TCP port is only for `http_tcp = true`.

The engine is process 1 and gets SIGTERM. It ends the running requests within
`[limits] drain` (10 seconds), so give the stop more time than that.

**Secrets.** When `secrets.toml` has values for `release`, mount their key:
`-v ./.vector/keys/release.key:/run/secrets/vector.key:ro`. The image reads it
from there (`VECTOR_KEY_FILE`). The key is not in the image.

**More processes.** `[server] workers = 2` in `vector.toml`. Not for a split app:
a service runs with one worker, so start more copies of it.

## Health

`/healthz` is off unless the module `pulse` is in use with `[pulse] enabled = true`
and `health = true`. The check of the image asks it over TCP with Python (there
is no curl), so it needs `http_tcp = true`. When health is off, the server's 404
counts as alive.

Docker reads the `HEALTHCHECK` line. Podman drops it in its OCI image format, so
give the check to `run`:

```bash
--health-cmd "/opt/venv/bin/python -c \"import http.client,ssl,sys; c=http.client.HTTPSConnection('127.0.0.1',8443,timeout=3,context=ssl._create_unverified_context()); c.request('GET','/healthz'); sys.exit(0 if c.getresponse().status in (200,404) else 1)\""
```

## A split app

One image, one process for each [service](services.md), started with
`--service NAME`. `compose.yaml` works with `podman compose` and `docker compose`.

1. Build the image with the command above.
2. `vector2 secrets services --flavor release`. Each service gets `ca.crt` and
   its own pair; `ca.key` is never mounted.
3. Give each service an address by its name. The flavor replaces the whole
   entry, so repeat `features`:

   ```toml
   [flavors.release.services.main]
   features = ["greetings"]
   url = "https://main:9443"

   [flavors.release.services.orders]
   features = ["orders"]
   url = "https://orders:9443"
   ```

   `vector2 new feature` changes only the entries without a flavor, so add the
   feature to the `release` entry too, or release stops because the feature is
   in no service. With these entries in the file, `split` and `join` change
   nothing and ask you to do it by hand.

4. `podman compose up` or `docker compose up`.

The services share a network of their own. Only `main` (or the first service) has
a port; give one to each other service that clients call. `compose.yaml` is made
once: after `vector2 split`, add the new service to it by hand. With rootless
Podman, give the key files to the user of the image first:
`podman unshare chown 10001 certs/server.key .vector/services/release/main.key`,
with the `NAME.key` of each service. Leave `ca.key` as it is: it is not mounted,
and you need it to add a service.

The versions of the base images and of uv are fixed by digest in the
`Containerfile`, with the date when they were looked up.
