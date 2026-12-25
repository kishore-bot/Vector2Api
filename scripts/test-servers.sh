#!/usr/bin/env bash
# Starts real servers in podman for the tests that are skipped without them.
#
#   scripts/test-servers.sh up GROUP     start the group's containers and wait until ready
#   scripts/test-servers.sh env GROUP    print `export NAME=value` lines for the group's tests
#   scripts/test-servers.sh down GROUP   stop and remove the group's containers
#
# Groups: storage (MinIO, fake-gcs-server, Azurite), brokers (Redis, Kafka, RabbitMQ, NATS,
# Mosquitto), databases (MySQL, MongoDB), geo (PostGIS), ftp (not provided yet).
#
# Rules: every container is named vector2-test-*, binds 127.0.0.1 only, uses a pinned image tag,
# and gets random passwords at `up` (kept in a 0600 file under the state folder, never in git).
# Only one group should run at a time on a 7 GB machine. Use `down` when done.
#
# Usage in a shell:  eval "$(scripts/test-servers.sh env storage)"
set -eu

PODMAN=${PODMAN:-podman}
STATE=${VECTOR2_TEST_SERVERS_STATE:-${XDG_STATE_HOME:-$HOME/.local/state}/vector2-test-servers}

# Pinned images.
IMG_S3=docker.io/rustfs/rustfs:1.0.7
IMG_GCS=docker.io/fsouza/fake-gcs-server:1.52.2
IMG_AZURITE=mcr.microsoft.com/azure-storage/azurite:3.34.0
IMG_PYTHON=docker.io/library/python:3.15-slim-bookworm
IMG_REDIS=docker.io/library/redis:7.4-alpine
IMG_KAFKA=docker.io/apache/kafka:3.9.0
IMG_RABBIT=docker.io/library/rabbitmq:3.13-alpine
IMG_NATS=docker.io/library/nats:2.10-alpine
IMG_MOSQUITTO=docker.io/eclipse-mosquitto:2.0.20
IMG_MYSQL=docker.io/library/mysql:8.4
IMG_MONGO=docker.io/library/mongo:7.0
IMG_POSTGIS=docker.io/postgis/postgis:17-3.5-alpine

# Azurite's published emulator account key (public, documented by Microsoft; not a secret).
AZURITE_KEY='Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw=='

die() { echo "test-servers: $*" >&2; exit 1; }

secret() { od -An -N16 -tx1 /dev/urandom | tr -d ' \n'; }

# Each group keeps its generated values in $STATE/GROUP.env (sourced by `env`).
load() { [ -f "$STATE/$1.env" ] || die "group $1 is not up (run: $0 up $1)"; . "$STATE/$1.env"; }

run() { # run NAME IMAGE [podman options...] [-- command...]
    local name=$1 image=$2 opts=() status=0
    shift 2
    while [ $# -gt 0 ] && [ "$1" != -- ]; do opts+=("$1"); shift; done
    [ "${1:-}" = -- ] && shift
    $PODMAN rm -fv "$name" >/dev/null 2>&1 || true
    $PODMAN run -d --name "$name" "${opts[@]}" "$image" "$@" >/dev/null || status=$?
    [ "$status" -eq 0 ] || die "could not start $name from $image"
}

wait_port() { # wait_port HOST PORT SECONDS
    local i=0
    until (exec 3<>"/dev/tcp/$1/$2") 2>/dev/null; do
        i=$((i + 1)); [ "$i" -lt "$3" ] || die "port $2 on $1 did not open in $3 seconds"
        sleep 1
    done
}

wait_log() { # wait_log NAME TEXT SECONDS
    local i=0
    until $PODMAN logs "$1" 2>&1 | grep -q "$2"; do
        i=$((i + 1)); [ "$i" -lt "$3" ] || die "$1 did not log '$2' in $3 seconds"
        sleep 1
    done
}

up_storage() {
    local user key gcs_bucket=vector-test s3_bucket=vector-test
    user=vector$(secret | cut -c1-8); key=$(secret)
    # S3 endpoint: RustFS (S3-compatible). MinIO's images are no longer published on Docker Hub.
    run vector2-test-s3 "$IMG_S3" -p 127.0.0.1:9000:9000 \
        -e RUSTFS_ACCESS_KEY="$user" -e RUSTFS_SECRET_KEY="$key" \
        -e RUSTFS_VOLUMES=/data -e RUSTFS_ADDRESS=0.0.0.0:9000 -e RUSTFS_CONSOLE_ENABLE=false
    wait_port 127.0.0.1 9000 60
    # Create the bucket with boto3 in a throwaway Python container (host network). The code comes on stdin.
    $PODMAN run --rm -i --net=host -e AK="$user" -e SK="$key" -e BUCKET="$s3_bucket" "$IMG_PYTHON" \
        sh -c 'pip install -q boto3 >/dev/null 2>&1 && exec python -' >/dev/null <<'PY' || die "could not create the S3 bucket"
import os
import boto3
c = boto3.client("s3", endpoint_url="http://127.0.0.1:9000", aws_access_key_id=os.environ["AK"],
                 aws_secret_access_key=os.environ["SK"], region_name="us-east-1")
try:
    c.create_bucket(Bucket=os.environ["BUCKET"])
except c.exceptions.BucketAlreadyOwnedByYou:
    pass
PY

    run vector2-test-gcs "$IMG_GCS" -p 127.0.0.1:4443:4443 -- -scheme http -port 4443 -public-host 127.0.0.1:4443
    wait_port 127.0.0.1 4443 60
    curl -fsS -H 'Content-Type: application/json' -d "{\"name\":\"$gcs_bucket\"}" \
        http://127.0.0.1:4443/storage/v1/b >/dev/null || die "could not create the fake-gcs bucket"

    run vector2-test-azurite "$IMG_AZURITE" -p 127.0.0.1:10000:10000 -- \
        azurite-blob --blobHost 0.0.0.0 --blobPort 10000 --skipApiVersionCheck
    wait_port 127.0.0.1 10000 60
    # Create the Azurite container with the SDK in a throwaway Python container (host network).
    $PODMAN run --rm -i --net=host -e KEY="$AZURITE_KEY" "$IMG_PYTHON" \
        sh -c 'pip install -q azure-storage-blob >/dev/null 2>&1 && exec python -' >/dev/null <<'PY' || die "could not create the Azurite container"
import os
from azure.storage.blob import BlobServiceClient
url = "http://127.0.0.1:10000/devstoreaccount1"
service = BlobServiceClient(account_url=url, credential={"account_name": "devstoreaccount1", "account_key": os.environ["KEY"]})
try:
    service.create_container("vector-test")
except Exception as error:
    if "ContainerAlreadyExists" not in str(error):
        raise
PY

    cat >"$STATE/storage.env" <<EOF
VECTOR_TEST_S3_ENDPOINT=http://127.0.0.1:9000
VECTOR_TEST_S3_BUCKET=$s3_bucket
VECTOR_TEST_S3_ACCESS_KEY=$user
VECTOR_TEST_S3_SECRET_KEY=$key
VECTOR_TEST_S3_REGION=us-east-1
VECTOR_TEST_GCS_ENDPOINT=http://127.0.0.1:4443
VECTOR_TEST_GCS_BUCKET=$gcs_bucket
VECTOR_TEST_AZURE_ENDPOINT=http://127.0.0.1:10000/devstoreaccount1
VECTOR_TEST_AZURE_CONTAINER=vector-test
VECTOR_TEST_AZURE_KEY=$AZURITE_KEY
EOF
}

up_brokers() {
    local redis_pw kafka_user rabbit_pw nats_pw mqtt_ok=1
    redis_pw=$(secret); rabbit_pw=$(secret); nats_pw=$(secret)

    run vector2-test-redis "$IMG_REDIS" -p 127.0.0.1:6379:6379 -- \
        redis-server --requirepass "$redis_pw" --save "" --appendonly no
    wait_port 127.0.0.1 6379 60

    run vector2-test-kafka "$IMG_KAFKA" -p 127.0.0.1:9092:9092 \
        -e KAFKA_NODE_ID=1 -e KAFKA_PROCESS_ROLES=broker,controller \
        -e KAFKA_LISTENERS=PLAINTEXT://:9092,CONTROLLER://:9093 \
        -e KAFKA_ADVERTISED_LISTENERS=PLAINTEXT://127.0.0.1:9092 \
        -e KAFKA_CONTROLLER_LISTENER_NAMES=CONTROLLER \
        -e KAFKA_LISTENER_SECURITY_PROTOCOL_MAP=CONTROLLER:PLAINTEXT,PLAINTEXT:PLAINTEXT \
        -e KAFKA_CONTROLLER_QUORUM_VOTERS=1@localhost:9093 \
        -e KAFKA_OFFSETS_TOPIC_REPLICATION_FACTOR=1 -e KAFKA_TRANSACTION_STATE_LOG_REPLICATION_FACTOR=1 \
        -e KAFKA_TRANSACTION_STATE_LOG_MIN_ISR=1 -e KAFKA_GROUP_INITIAL_REBALANCE_DELAY_MS=0 \
        -e KAFKA_NUM_PARTITIONS=1 -e CLUSTER_ID=MkU3OEVBNTcwNTJENDM2Qk \
        -e KAFKA_HEAP_OPTS='-Xmx512m -Xms256m' --
    wait_port 127.0.0.1 9092 120

    run vector2-test-rabbit "$IMG_RABBIT" -p 127.0.0.1:5672:5672 \
        -e RABBITMQ_DEFAULT_USER=vector -e RABBITMQ_DEFAULT_PASS="$rabbit_pw"
    wait_port 127.0.0.1 5672 120

    run vector2-test-nats "$IMG_NATS" -p 127.0.0.1:4222:4222 -- \
        -js -m 8222 --user vector --pass "$nats_pw"
    wait_port 127.0.0.1 4222 60

    # Mosquitto: anonymous, localhost only, plain MQTT (the test uses mqtt://, not TLS).
    local conf; conf=$(mktemp -d "${TMPDIR:-/tmp}/vector2-mosquitto-XXXXXX")
    printf 'listener 1883 0.0.0.0\nallow_anonymous true\n' >"$conf/mosquitto.conf"
    run vector2-test-mosquitto "$IMG_MOSQUITTO" -p 127.0.0.1:1883:1883 \
        -v "$conf:/mosquitto/config/extra:ro" -- /usr/sbin/mosquitto -c /mosquitto/config/extra/mosquitto.conf
    wait_port 127.0.0.1 1883 60

    cat >"$STATE/brokers.env" <<EOF
VECTOR_TEST_REDIS_URL=redis://:$redis_pw@127.0.0.1:6379/0
VECTOR_TEST_KAFKA_URL=127.0.0.1:9092
VECTOR_TEST_RABBITMQ_URL=amqp://vector:$rabbit_pw@127.0.0.1:5672/%2F
VECTOR_TEST_NATS_URL=nats://vector:$nats_pw@127.0.0.1:4222
VECTOR_TEST_MQTT_URL=mqtt://127.0.0.1:1883
EOF
}

up_databases() {
    local mysql_root mysql_pw mongo_pw
    mysql_root=$(secret); mysql_pw=$(secret); mongo_pw=$(secret)

    run vector2-test-mysql "$IMG_MYSQL" -p 127.0.0.1:3306:3306 \
        -e MYSQL_ROOT_PASSWORD="$mysql_root" -e MYSQL_DATABASE=vector_test \
        -e MYSQL_USER=vector -e MYSQL_PASSWORD="$mysql_pw" -- \
        --innodb-buffer-pool-size=64M --performance-schema=OFF --skip-name-resolve
    wait_port 127.0.0.1 3306 180
    wait_log vector2-test-mysql "ready for connections" 180

    # A replica set of one member: transactions need it. With a password it also needs a key file.
    run vector2-test-mongo "$IMG_MONGO" -p 127.0.0.1:27017:27017 --entrypoint bash \
        -e MONGO_INITDB_ROOT_USERNAME=vector -e MONGO_INITDB_ROOT_PASSWORD="$mongo_pw" -- \
        -c 'head -c 48 /dev/urandom | base64 >/tmp/key && chmod 400 /tmp/key && chown mongodb /tmp/key &&
            exec docker-entrypoint.sh mongod --bind_ip_all --wiredTigerCacheSizeGB 0.25 --replSet test --keyFile /tmp/key'
    local i=0
    # The first start makes the user and has no replica set, so this repeats until the real one answers.
    until $PODMAN exec vector2-test-mongo sh -c 'mongosh --quiet -u vector -p "$MONGO_INITDB_ROOT_PASSWORD" --eval "
        try { rs.initiate({_id: \"test\", members: [{_id: 0, host: \"127.0.0.1:27017\"}]}) } catch (e) {}
        quit(db.hello().isWritablePrimary && db.hello().setName ? 0 : 1)"' >/dev/null 2>&1; do
        i=$((i + 1)); [ "$i" -lt 60 ] || die "MongoDB did not become a replica set"
        sleep 1
    done

    cat >"$STATE/databases.env" <<EOF
VECTOR_TEST_MYSQL=mysql://vector:$mysql_pw@127.0.0.1:3306/vector_test
VECTOR_TEST_MONGO=mongodb://vector:$mongo_pw@127.0.0.1:27017/vector_test?authSource=admin
EOF
}

up_geo() {
    local pw; pw=$(secret)
    run vector2-test-postgis "$IMG_POSTGIS" -p 127.0.0.1:15432:5432 \
        -e POSTGRES_PASSWORD="$pw" -e POSTGRES_USER=vector -e POSTGRES_DB=postgres \
        -- -c shared_buffers=128MB -c max_connections=60
    wait_log vector2-test-postgis "database system is ready to accept connections" 180
    sleep 2
    cat >"$STATE/geo.env" <<EOF
VECTOR_TEST_POSTGRES_HOST=127.0.0.1
VECTOR_TEST_POSTGRES_PORT=15432
VECTOR_TEST_POSTGRES_USER=vector
VECTOR_TEST_POSTGRES_PASSWORD=$pw
EOF
}

up_ftp() {
    die "group ftp: no FTPS server image is pinned yet (P53 stays skipped)"
}

group_containers() {
    case $1 in
        storage) echo "vector2-test-s3 vector2-test-gcs vector2-test-azurite" ;;
        brokers) echo "vector2-test-redis vector2-test-kafka vector2-test-rabbit vector2-test-nats vector2-test-mosquitto" ;;
        databases) echo "vector2-test-mysql vector2-test-mongo" ;;
        geo) echo "vector2-test-postgis" ;;
        ftp) echo "" ;;
        *) die "unknown group '$1' (storage, brokers, databases, geo, ftp)" ;;
    esac
}

cmd=${1:-}; group=${2:-}
[ -n "$cmd" ] && [ -n "$group" ] || die "usage: $0 up|down|env GROUP"
group_containers "$group" >/dev/null

case $cmd in
    up)
        mkdir -p "$STATE"; chmod 700 "$STATE"
        rm -f "$STATE/$group.env"
        "up_$group"
        chmod 600 "$STATE/$group.env"
        echo "group $group is up"
        ;;
    down)
        for c in $(group_containers "$group"); do $PODMAN rm -fv "$c" >/dev/null 2>&1 || true; done
        rm -f "$STATE/$group.env"
        echo "group $group is down"
        ;;
    env)
        load "$group"
        # Print the variables of this group only, as shell exports.
        awk -F= '/^[A-Z_0-9]+=/ { k = $1; sub(/^[^=]*=/, ""); printf "export %s='\''%s'\''\n", k, $0 }' "$STATE/$group.env"
        ;;
    *) die "unknown command '$cmd' (up, down, env)" ;;
esac
