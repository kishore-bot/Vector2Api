#!/usr/bin/env bash
# fixtures.sh [COMMAND...]
#
# Builds the engine, the modules and the fixtures, installs them into a throwaway
# package folder, makes throwaway databases, sets every VECTOR2_TEST_* name that
# the tests read, and then runs COMMAND. Without COMMAND it runs every Python
# test. Everything it made is removed at the end.
#
# Settings, all by environment:
#   V2_PYTHON      a Python with uvloop and pytest. Unset: a venv is made with uv.
#   V2_VERSION     the Python of that venv: 3.13, 3.14 or 3.15 (default).
#   V2_PROFILE     cargo profile, "dev" (default) or "release".
#   V2_PG_BIN      folder of initdb and pg_ctl. Unset: from PATH or pg_config.
#   V2_PG_HOST     use this server and make no cluster. Also V2_PG_PORT, V2_PG_USER.
#                  It must let V2_PG_USER in without a password (trust or .pgpass is
#                  not enough for the app: trust only) and create databases.
#   V2_PG_OS_USER  who runs the cluster when this script runs as root (default postgres).
#   V2_NATS_LINES  the lines of [nats] for a running server with JetStream. Unset:
#                  the one broker test stays skipped.
#   V2_RABBITMQ_LINES  the same with [rabbitmq] of a running RabbitMQ, in place of NATS.
#   V2_WITH_KAFKA  set: also build the Kafka broker (it compiles librdkafka).
#   VECTOR_TEST_AIOQUIC, VECTOR_TEST_MONGO, VECTOR_TEST_NEO4J  for cargo tests, passed on.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT=$(mktemp -d "${TMPDIR:-/tmp}/v2-fixtures.XXXXXX")
# mktemp gives 700; the user of a cluster must reach its folder.
chmod 755 "$OUT"
RUN=$$
FAILED=()
MADE=()
CLUSTER=""

say() { printf '== %s\n' "$*" >&2; }
fail() { FAILED+=("$*"); say "FAILED: $*"; }

pg_as() {
    if [ "$(id -u)" = 0 ]; then
        # From a folder that this user can enter.
        (cd "$OUT" && runuser -u "${V2_PG_OS_USER:-postgres}" -- "$@")
    else
        "$@"
    fi
}

clean() {
    local status=$?
    set +e
    if [ -n "$CLUSTER" ]; then
        pg_as "$PG_BIN/pg_ctl" -D "$CLUSTER" -m immediate -w stop >/dev/null 2>&1
    else
        # Only the databases that this run made.
        for name in "${MADE[@]}"; do
            dropdb --if-exists --force -h "$PGHOST_" -p "$PGPORT_" -U "$PGUSER_" "$name"
        done
    fi
    rm -rf "$OUT"
    exit "$status"
}
trap clean EXIT

# ---------------------------------------------------------------- Python

if [ -n "${V2_PYTHON:-}" ]; then
    PY=$V2_PYTHON
else
    say "making a venv"
    uv venv -q -p "${V2_VERSION:-3.15}" "$OUT/venv"
    uv pip install -q -p "$OUT/venv/bin/python" uvloop==0.24.0 pytest==9.2.0 debugpy==1.8.23
    PY=$OUT/venv/bin/python
fi

# ---------------------------------------------------------------- build and install

say "building"
cd "$ROOT"
PROFILE=${V2_PROFILE:-dev}
export PYO3_PYTHON=$PY

# The package name of each module that can be installed, and of each fixture.
PACKAGES=$("$PY" -I - "$ROOT" "${V2_WITH_KAFKA:-}" <<'EOF'
import pathlib, sys, tomllib
root, kafka = pathlib.Path(sys.argv[1]), sys.argv[2]
names = ["v2-python"]
for toml in sorted(root.glob("modules/**/module.toml")) + sorted(root.glob("tests/modules/*/Cargo.toml")):
    crate = toml.parent / "Cargo.toml"
    if not crate.is_file():
        continue
    if toml.name == "module.toml":
        module = tomllib.loads(toml.read_text())["module"]
        if "name" not in module or module.get("state") == "planned" or not module.get("library", True):
            continue
        if module["name"] == "kafka" and not kafka:
            continue
    names.append(tomllib.loads(crate.read_text())["package"]["name"])
print(" ".join(f"-p {name}" for name in names))
EOF
)
# The variable is only for this build: a later `cargo test` must link Python.
# shellcheck disable=SC2086 # one word for each option
PYO3_BUILD_EXTENSION_MODULE=1 cargo build --profile "$PROFILE" --message-format=json-render-diagnostics $PACKAGES > "$OUT/artifacts.json"

say "installing into a throwaway package folder"
"$PY" -I - "$ROOT" "$OUT" <<'EOF'
import json, pathlib, shutil, sys, tomllib
root, out = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
site = out / "site" / "vector2"
shutil.copytree(root / "engine/python/python/vector2", site, ignore=shutil.ignore_patterns("*.so", "__pycache__"))
built, programs = {}, {}
for line in (out / "artifacts.json").read_text().splitlines():
    one = json.loads(line)
    if one.get("reason") == "compiler-artifact" and "cdylib" in one["target"]["kind"]:
        for name in one["filenames"]:
            if name.endswith((".so", ".dylib")):
                built[pathlib.Path(one["manifest_path"]).parent] = name
    if one.get("reason") == "compiler-artifact" and "bin" in one["target"]["kind"] and one.get("executable"):
        programs[one["target"]["name"]] = one["executable"]
shutil.copy(built[root / "engine/python"], site / "_engine.so")
# The Python of every module and part, then each module with its library.
for python in sorted(root.glob("modules/**/python/vector2")):
    shutil.copytree(python, site, dirs_exist_ok=True, ignore=shutil.ignore_patterns("__pycache__"))
for toml in sorted(root.glob("modules/**/module.toml")) + sorted(root.glob("tests/modules/*/module.toml")):
    module = tomllib.loads(toml.read_text())["module"]
    name = module.get("name")
    library = module.get("library", True)
    if name is None or module.get("state") == "planned" or (library and toml.parent not in built):
        continue
    (site / name).mkdir(exist_ok=True)
    shutil.copy(toml, site / name / "module.toml")
    if library:
        shutil.copy(built[toml.parent], site / name / "module.so")
    # Programs go beside the interpreter, as a wheel puts them, but only into our own.
    beside = pathlib.Path(sys.executable).parent
    if beside.is_relative_to(out):
        for one in tomllib.loads(toml.read_text()).get("programs", []):
            if one["program"] in programs:
                shutil.copy(programs[one["program"]], beside / one["program"])
EOF
export PYTHONPATH="$OUT/site${PYTHONPATH:+:$PYTHONPATH}"
export PYTHONDONTWRITEBYTECODE=1

# ---------------------------------------------------------------- databases

if [ -n "${V2_PG_HOST:-}" ]; then
    PGHOST_=$V2_PG_HOST PGPORT_=${V2_PG_PORT:-5432} PGUSER_=${V2_PG_USER:?set V2_PG_USER}
else
    PG_BIN=${V2_PG_BIN:-$(dirname "$(command -v initdb || echo "$(pg_config --bindir)/initdb")")}
    PGHOST_=127.0.0.1 PGUSER_=v2test
    PGPORT_=$("$PY" -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
    export PATH="$PG_BIN:$PATH"
    say "making a PostgreSQL cluster"
    mkdir "$OUT/pg"
    [ "$(id -u)" != 0 ] || chown "${V2_PG_OS_USER:-postgres}" "$OUT/pg"
    pg_as "$PG_BIN/initdb" -D "$OUT/pg/data" -A trust -U "$PGUSER_" -E UTF8 >/dev/null
    CLUSTER=$OUT/pg/data
    pg_as "$PG_BIN/pg_ctl" -D "$CLUSTER" -l "$OUT/pg/log" -w \
        -o "-p $PGPORT_ -c listen_addresses=127.0.0.1 -c unix_socket_directories=" start >/dev/null
fi

mkdir "$OUT/db" "$OUT/migrate"

# new_pg NAME: makes a database, and sets PG_NAME, PG_LINES and PG_ADDRESS.
new_pg() {
    PG_NAME="v2_${RUN}_$1_test"
    createdb -h "$PGHOST_" -p "$PGPORT_" -U "$PGUSER_" "$PG_NAME"
    MADE+=("$PG_NAME")
    PG_LINES="kind = \"postgres\"
name = \"$PG_NAME\"
host = \"$PGHOST_\"
port = $PGPORT_
user = \"$PGUSER_\"
tls = \"off\""
    PG_ADDRESS="host=$PGHOST_ port=$PGPORT_ user=$PGUSER_ dbname=$PG_NAME"
}

# has_extension NAME: whether the server offers it. The modules `rag` and `geo`
# create it themselves with their schema steps.
has_extension() {
    [ "$(psql "$VECTOR2_TEST_DB" -tAc "SELECT 1 FROM pg_available_extensions WHERE name = '$1'")" = 1 ]
}

sqlite_lines() {
    printf 'kind = "sqlite"\nname = "%s"' "$OUT/db/$1_test.db"
}

# migrate NAME MODULES SETTINGS APP: `vector2 migrate` in a folder of its own.
# MODULES is the list of [modules] use, APP the Python text of app.py.
migrate() {
    local folder="$OUT/migrate/$1"
    mkdir "$folder"
    printf '[server]\nhttp_tcp = true\n[modules]\nuse = [%s]\n%s\n' "$2" "$3" > "$folder/vector.toml"
    printf 'import sys\nsys.path[:0] = [%s]\n%s\n' "$TEST_PATHS" "$4" > "$folder/app.py"
    say "vector2 migrate: $1"
    (cd "$folder" && "$PY" -m vector2 migrate) || fail "vector2 migrate for $1"
}

TEST_PATHS="'$ROOT/tests/python', '$ROOT/tests/background/jobs', '$ROOT/tests/identity/roles', '$ROOT/tests/ai/rag', '$ROOT/modules/connect/webhooks/tests'"

# ---------------------------------------------------------------- the names

# Switches: the module or fixture is installed above.
export VECTOR2_TEST_A2A=1 VECTOR2_TEST_BODY=1 VECTOR2_TEST_DOOR=1 VECTOR2_TEST_EVENTS=1 VECTOR2_TEST_EXPERIMENTAL=1 \
    VECTOR2_TEST_FLOW=1 VECTOR2_TEST_GRAPHQL=1 VECTOR2_TEST_GRPC=1 VECTOR2_TEST_PAYMENTS=1 \
    VECTOR2_TEST_NOTIFY=1 VECTOR2_TEST_ROLES=1 VECTOR2_TEST_SESSION=1 VECTOR2_TEST_STOPPER=1 VECTOR2_TEST_STORAGE=1 \
    VECTOR2_TEST_WHO=1 VECTOR2_TEST_WORK=1
# Never set here: a test of `who` sets it itself to make the module fail.
unset VECTOR2_TEST_WHO_FAIL

# The shared PostgreSQL database: the address for psql, and the lines of [db]
# without the header.
new_pg main
export VECTOR2_TEST_DB="$PG_ADDRESS"
export VECTOR2_TEST_DB_CONFIG="$PG_LINES"
export VECTOR_TEST_PG="host=$PGHOST_ port=$PGPORT_ name=$PG_NAME user=$PGUSER_"
PING='
from dataclasses import dataclass
from vector2 import App, Send, command, event, service, unit
from vector2.events import listen

@event(durable=True)
@dataclass
class Ping:
    number: int

@service
class Heard:
    @listen
    async def heard(self, ping: Ping) -> None:
        pass

@unit
class Pings:
    send: Send[Ping]

    @command(public=True)
    async def ping(self, number: int) -> None:
        await self.send(Ping(number))

app = App(Pings, provide=[Heard])'
migrate main '"postgres", "events", "jobs"' "[db]
$PG_LINES" "$PING"

# SQLite, lines with the header.
export VECTOR2_TEST_JOBS_DB="[db]
$(sqlite_lines jobs)"
migrate jobs '"db", "sqlite", "jobs"' "$VECTOR2_TEST_JOBS_DB" '
from vector2 import App
from shop import Shop
app = App(Shop)'

export VECTOR2_TEST_WEBHOOKS_DB="[db]
$(sqlite_lines webhooks)"
# The secrets of the folder, as the test makes its own.
mkdir -p "$OUT/keys"
(
    umask 077
    "$PY" -I -c 'import base64, os; print("vector-key-1:" + base64.b64encode(os.urandom(32)).decode())' > "$OUT/keys/dev.key"
)
webhooks_folder="$OUT/migrate/webhooks"
mkdir -p "$webhooks_folder/.vector/keys"
cp "$OUT/keys/dev.key" "$webhooks_folder/.vector/keys/dev.key"
chmod 700 "$webhooks_folder/.vector/keys"
for name in webhooks.data webhooks.stripe.secret; do
    value=$("$PY" -I -c 'import base64, os; print(base64.b64encode(os.urandom(32)).decode())')
    (cd "$webhooks_folder" && printf '%s' "$value" | "$PY" -m vector2 secrets set "$name" --flavor dev) \
        || fail "the secret $name for webhooks"
done
printf '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite", "jobs", "webhooks"]\n[jobs]\npoll = "100ms"\n[webhooks.stripe]\nkind = "webhooks"\n%s\n' \
    "$VECTOR2_TEST_WEBHOOKS_DB" > "$webhooks_folder/vector.toml"
printf 'import sys\nsys.path[:0] = [%s]\nfrom vector2 import App\nfrom test_webhook import Billing\napp = App(Billing)\n' \
    "$TEST_PATHS" > "$webhooks_folder/app.py"
say "vector2 migrate: webhooks"
(cd "$webhooks_folder" && "$PY" -m vector2 migrate) || fail "vector2 migrate for webhooks"

# SQLite, lines without the header.
VECTOR2_TEST_ROLES_DB=$(sqlite_lines roles)
export VECTOR2_TEST_ROLES_DB
migrate roles '"db", "sqlite", "roles"' "[db]
$VECTOR2_TEST_ROLES_DB" '
from vector2 import App
from vector2.roles import Access, StoredRoles
from test_stored import TOKENS, Admin, Orders
app = App(Orders, provide=[Access(roles=[Admin], stored=StoredRoles(refresh=1))], tokens=TOKENS)'

VECTOR2_TEST_ONLY_DB=$(sqlite_lines only)
export VECTOR2_TEST_ONLY_DB
migrate only '"db", "sqlite", "roles", "jobs"' "[shape]
kind = \"monolith\"
[db]
$VECTOR2_TEST_ONLY_DB" '
import only_data
from test_only import Api, EditTasks, Guarded, OwnTasks
from vector2 import App, Caller
from vector2.roles import Access
app = App(Api, Guarded, only_data.made, provide=[Access(rules=[OwnTasks, EditTasks])],
          tokens={"one": Caller("acme", "one")})'

# pgvector: lines with the header.
if has_extension vector; then
    new_pg rag
    export VECTOR2_TEST_RAG_DB="[db]
$PG_LINES"
    # The provider of the models is not asked while the tables are made.
    rag_settings="$VECTOR2_TEST_RAG_DB
[ai]
provider = \"openai\"
model = \"fake\"
base_url = \"http://127.0.0.1:9\"
embedding_model = \"fake-embed\"
embedding_base_url = \"http://127.0.0.1:9\"
[rag]
model = \"fake-embed\"
dimensions = 256
sources = [\"manuals\", \"rules\"]"
    migrate rag '"db", "postgres", "ai", "rag", "jobs"' "$rag_settings" '
from vector2 import App
from library import TOKENS, Library
app = App(Library, tokens=TOKENS)'
else
    fail "PostgreSQL has no pgvector: VECTOR2_TEST_RAG_DB is not set"
fi

# PostGIS, on an empty database: the test migrates at its start.
if has_extension postgis; then
    new_pg geo
    export VECTOR2_TEST_GEO_DB="[db]
$PG_LINES
migrate = \"start\""
else
    fail "PostgreSQL has no PostGIS: VECTOR2_TEST_GEO_DB is not set"
fi

# A broker: only with a server that the caller runs.
broker=nats lines="${V2_NATS_LINES:-}"
[ -z "${V2_RABBITMQ_LINES:-}" ] || broker=rabbitmq lines="$V2_RABBITMQ_LINES"
if [ -n "$lines" ]; then
    new_pg services
    export VECTOR2_TEST_SERVICES_DATABASE=postgres VECTOR2_TEST_SERVICES_BROKER_NAME=$broker
    export VECTOR2_TEST_SERVICES_BROKER="[db]
$PG_LINES
[$broker]
$lines"
    # The app that makes the tables is not split, so it has no lines for each service.
    migrate services '"postgres", "events", "'$broker'"' "${VECTOR2_TEST_SERVICES_BROKER%%\[rabbitmq.receive_of\]*}" "$PING"
else
    say "V2_NATS_LINES and V2_RABBITMQ_LINES are not set: the broker test of test_services_flow.py is skipped"
fi

# ---------------------------------------------------------------- run

cd "$ROOT"
status=0
if [ $# -gt 0 ]; then
    "$@" || status=$?
else
    # One run for each folder: their conftest files and module names would clash.
    for folder in tests/python tests/db/python tests/ai/agents tests/ai/evals tests/ai/rag tests/background/jobs \
        tests/identity/roles tests/storage/python tests/connect modules/background/locks/tests modules/connect/webhooks/tests modules/connect/notify/tests \
        modules/devtools/testing/tests; do
        say "pytest $folder"
        "$PY" -m pytest -q -rs -p no:cacheprovider "$folder" || fail "pytest $folder"
    done
fi

if [ ${#FAILED[@]} -gt 0 ]; then
    printf 'FAILED: %s\n' "${FAILED[@]}" >&2
    status=1
fi
exit "$status"
