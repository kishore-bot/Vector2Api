#!/bin/sh
# A physical standby from a clean offline copy. Control commands arrive on stdin.
set -eu
bin=${VECTOR_TEST_PG:?set VECTOR_TEST_PG to the PostgreSQL bin folder}
as=
[ "$(id -u)" != 0 ] || as="unshare --user --map-user=$(id -u nobody) --map-group=$(id -g nobody)"
dir=$(mktemp -d "${TMPDIR:-/tmp}/vector-replica-XXXXXX")
main=
peer=
stop() {
    kill -INT "$1" 2>/dev/null || true
    wait "$1" || true
}
finish() {
    trap - EXIT
    trap '' INT TERM HUP
    [ -z "$peer" ] || stop "$peer"
    [ -z "$main" ] || stop "$main"
    rm -r -- "${dir:?}"
}
trap finish EXIT
trap 'exit 1' INT TERM HUP

password=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
printf '%s\n' "$password" | $as "$bin/initdb" -D "$dir/primary" -U vector_admin \
    --no-locale -E UTF8 --no-sync --auth=scram-sha-256 --pwfile=/dev/stdin >"$dir/init.log"

start() {
    PGPASSWORD="$password" $as "$bin/postgres" -D "$dir/$1" -p "$2" \
        -c listen_addresses=127.0.0.1 -c "unix_socket_directories=$dir" \
        -c fsync=off -c max_standby_streaming_delay=100ms -c wal_retrieve_retry_interval=100ms \
        -c wal_receiver_status_interval=1s -c wal_keep_size=64MB \
        >"$dir/$1.log" 2>&1 </dev/null &
    pid=$!
    if [ "$1" = primary ]; then main=$pid; else peer=$pid; fi
    for attempt in $(seq 1 200); do
        if grep -q 'ready to accept .*connections' "$dir/$1.log"; then return; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.05
    done
    grep -E 'FATAL|PANIC' "$dir/$1.log" >&2 || true
    exit 1
}

set -- $(python -c 'import socket
pair = [socket.socket(), socket.socket()]
for sock in pair:
    sock.bind(("127.0.0.1", 0))
    print(sock.getsockname()[1])')
start primary "$1"
stop "$main"
main=
cp -R "$dir/primary" "$dir/standby"
touch "$dir/standby/standby.signal"
conn="primary_conninfo = 'host=127.0.0.1 port=$1 user=vector_admin application_name=vector_test'"
echo "$conn" >"$dir/standby/postgresql.auto.conf"
start primary "$1"
start standby "$2"
echo "ready $1 $2 $password"
while read -r action; do
    case "$action" in
        stop) stop "$peer"; peer= ;;
        restart) [ -z "$peer" ] || stop "$peer"; start standby "$2" ;;
        disconnect|reconnect)
            if [ "$action" = disconnect ]; then
                echo "primary_conninfo = ''" >"$dir/standby/postgresql.auto.conf"
            else
                echo "$conn" >"$dir/standby/postgresql.auto.conf"
            fi
            kill -HUP "$peer"
            ;;
        *) exit 1 ;;
    esac
    echo ok
done
