#!/bin/sh
# Starts a PostgreSQL server for tests: postgres.sh [CERT KEY]
#
# Prints `ready PORT PASSWORD`, and then runs until its standard input is
# closed. So it ends when the tests end, also when they crash. All data is in a
# temporary folder. The programs are taken from VECTOR_TEST_PG, a folder such as
# /usr/lib/postgresql/19/bin, or from PATH.
set -eu
bin=${VECTOR_TEST_PG:-$(dirname "$(command -v initdb || echo /missing/initdb)")}
if [ ! -x "$bin/initdb" ]; then
    echo "no PostgreSQL found. Install it, or set VECTOR_TEST_PG to the folder with initdb" >&2
    exit 1
fi
# PostgreSQL refuses to run as root. In a user namespace it sees another user:
# nobody, because initdb needs a user that exists, and every system has that one.
as=
[ "$(id -u)" != 0 ] || as="unshare --user --map-user=$(id -u nobody) --map-group=$(id -g nobody)"

dir=$(mktemp -d "${TMPDIR:-/tmp}/vector-postgres-XXXXXX")
server=
finish() {
    trap - EXIT
    trap '' INT TERM HUP # nothing may stop the cleaning
    [ -z "$server" ] || { kill -INT "$server" && wait "$server" || true; }
    rm -r -- "${dir:?}"
}
trap finish EXIT
trap 'exit 1' INT TERM HUP

password=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
echo "$password" >"$dir/password"
$as "$bin/initdb" -D "$dir/data" -U vector --no-locale -E UTF8 --no-sync \
    --auth=scram-sha-256 --pwfile="$dir/password" >"$dir/log" 2>&1 || { cat "$dir/log" >&2; exit 1; }
set --  ${1:+-c ssl=on -c "ssl_cert_file=$1" -c "ssl_key_file=$2"}

# A free port can be taken by somebody else before we use it, so try some.
for port in $(shuf -i 20000-29999 -n 5); do
    $as "$bin/postgres" -D "$dir/data" -p "$port" -c listen_addresses=127.0.0.1 \
        -c "unix_socket_directories=$dir" -c fsync=off "$@" >"$dir/log" 2>&1 </dev/null &
    server=$!
    while kill -0 "$server" 2>/dev/null; do
        if grep -q 'ready to accept connections' "$dir/log"; then
            echo "ready $port $password"
            cat >/dev/null
            exit 0
        fi
        sleep 0.05
    done
done
cat "$dir/log" >&2
exit 1
