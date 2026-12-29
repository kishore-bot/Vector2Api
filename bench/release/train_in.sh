#!/usr/bin/env bash
# Runs INSIDE the training container (no network): installs the counting wheels, starts the
# training app in the flavor release and sends it the load. Each library writes its counts
# into /raw when the server ends.
# Mounts: /wheels, /deps, /release (this folder), /raw, /run/postgresql, v2-load.
set -euo pipefail
python -m venv /tmp/venv
/tmp/venv/bin/pip install -q --no-index --find-links /deps --find-links /wheels /wheels/*.whl uvloop
cp -r /release/app /tmp/app
mkdir /tmp/app/certs
cd /tmp/app
# A config of our own: the usual one marks the certificate as a CA, which the load client
# (rustls) refuses for a server.
printf '%s\n' '[req]' 'distinguished_name=name' 'x509_extensions=server' 'prompt=no' '[name]' 'CN=localhost' \
    '[server]' 'subjectAltName=DNS:localhost' 'basicConstraints=critical,CA:FALSE' >/tmp/cert.cnf
openssl req -x509 -config /tmp/cert.cnf -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 2 \
    -keyout certs/server.key -out certs/server.pem 2>/dev/null

# What the set-up runs does not count as work of a server.
export LLVM_PROFILE_FILE=/tmp/setup-%p-%m.profraw
vector=/tmp/venv/bin/vector2
"$vector" secrets init --flavor release
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -outform DER | base64 -w0 |
    "$vector" secrets set login.key --flavor release
"$vector" migrate --flavor dev

LLVM_PROFILE_FILE=/raw/%p-%m.profraw VECTOR_KEY_FILE=/tmp/app/.vector/keys/release.key \
    "$vector" run --flavor release >/tmp/server.log 2>&1 &
server=$!
failed=0
v2-load 127.0.0.1:8443 certs/server.pem "${SECONDS_EACH:?}" "${CLIENTS:?}" | tee /raw/load.jsonl || failed=1
# SIGTERM and a normal end: only then are the counts written.
kill -TERM "$server" 2>/dev/null || failed=1
wait "$server" || failed=1
if [ "$failed" != 0 ]; then
    echo "--- the end of the server log" >&2
    tail -40 /tmp/server.log >&2
    exit 1
fi
