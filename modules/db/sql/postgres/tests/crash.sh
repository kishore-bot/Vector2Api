#!/bin/bash
# Kills a real PostgreSQL while two processes count under `lock=`, 10 times: every
# number that was confirmed must be there after the start. Then the control, the
# same early commit without the flush, must lose confirmed numbers in some round.
# Last, one backend of the server is killed while the writers go on: the server
# starts again by itself, and no number may be confirmed that is then gone.
# Run in WSL from the root of the source, under the lock /tmp/v2-one.lock.
N=batch86-crash; PORT=55486; P=$(od -An -N12 -tx1 /dev/urandom | tr -d ' \n')
T=$(mktemp -d /tmp/batch86-crash.XXXXXX)
BIN=$(cargo test --offline -p v2-postgres --test pg_crash --no-run 2>&1 | sed -n 's/.*Executable.*(\(.*\))$/\1/p')
[ -x "$BIN" ] || { echo "no test binary"; exit 1; }
trap 'podman rm -fv $N >/dev/null 2>&1; rm -rf "$T"' EXIT
podman rm -fv $N >/dev/null 2>&1
# The log writer of the server is made slow, so that only a flush saves a commit.
podman run -d --name $N -p 127.0.0.1:$PORT:5432 -e POSTGRES_USER=vtest -e POSTGRES_DB=vtest -e POSTGRES_PASSWORD="$P" \
  docker.io/library/postgres:18.7-trixie -c wal_writer_delay=10000ms -c wal_writer_flush_after=1GB >/dev/null || exit 1
export VECTOR_TEST_PG="host=127.0.0.1 port=$PORT name=vtest user=vtest password=$P"
sql() { podman exec $N psql -h 127.0.0.1 -U vtest -d vtest -qtAc "$1"; }
ready() { for _ in $(seq 120); do sql 'select 1' >/dev/null 2>&1 && return; sleep .5; done; echo "no server"; exit 1; }
ready
bad=0
for way in early control backend; do
  lost=0
  for round in $(seq 10); do
    sql 'DROP TABLE IF EXISTS crash_task' && sql 'CREATE TABLE crash_task (id bigint CONSTRAINT crash_task_id_pkey PRIMARY KEY, n bigint NOT NULL)' \
      && sql 'INSERT INTO crash_task VALUES (1, 0)' && sql CHECKPOINT || exit 1
    for one in a b; do
      keep=""; [ $way = backend ] && keep=5
      VECTOR_CRASH_FOR=$keep VECTOR_CRASH_WAY=$way VECTOR_CRASH_FILE=$T/$one timeout 60 "$BIN" crash_writer --exact --ignored >/dev/null 2>&1 &
    done
    sleep 1.$((RANDOM % 900 + 100))
    if [ $way = backend ]; then
      pid=$(sql "SELECT pid FROM pg_stat_activity WHERE backend_type = 'client backend' AND pid <> pg_backend_pid() ORDER BY random() LIMIT 1")
      [ -n "$pid" ] && podman exec $N bash -c "kill -9 $pid" || { echo "no backend to kill"; exit 1; }
      wait
      ready
    else
      podman kill -s KILL $N >/dev/null || exit 1
      wait
      podman start $N >/dev/null && ready
    fi
    told=$(cat "$T/a" "$T/b" | sort -n | tail -1); count=$(cat "$T/a" "$T/b" | wc -l); found=$(sql 'SELECT n FROM crash_task')
    echo "$way round $round: confirmed $count, highest $told, after the start $found"
    [ "$count" -gt 0 ] || { echo "nothing was confirmed: the round proves nothing"; bad=1; }
    # A lost count is given out a second time when the writers go on.
    twice=$(cat "$T/a" "$T/b" | sort -n | uniq -d | wc -l)
    [ "${told:-0}" -le "$found" ] && [ "$twice" -eq 0 ] || lost=$((lost + 1))
    rm -f "$T/a" "$T/b"
  done
  echo "$way: confirmed numbers were lost in $lost of 10 rounds"
  [ $way != control ] && [ $lost -ne 0 ] && bad=1
  [ $way = control ] && [ $lost -eq 0 ] && { echo "the test cannot see the fault"; bad=1; }
done
exit $bad
