#!/usr/bin/env bash
# release.sh COMMIT OUT_FOLDER [MODULE...]   (in WSL) The trained (PGO) wheels of a release:
# the engine and every module (default: all that v2-pack can pack).
# Steps, in order: source tools count train merge build check. STEP=name runs one of them.
# A finished part is skipped, so the same command goes on after a stop.
# REPO           the repository (default: the one of this script; a Git worktree made on
#                Windows cannot be read in WSL, then give the main folder)
# TOOLS          rustup and cargo (default $HOME/vector2/tools)
# V2_RELEASE_WORK  work files, large (default $HOME/vector2/release)
# BUILD_IMAGE, RUN_IMAGE, PG_IMAGE, MANYLINUX, JOBS, SECONDS_EACH (6), CLIENTS (16)
set -euo pipefail
[ $# -ge 2 ] || { sed -n '2,10p' "$0" >&2; exit 2; }
commit_name=$1
mkdir -p "$2"
OUT=$(realpath "$2")
shift 2
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=${REPO:-$(dirname "$(dirname "$HERE")")}
TOOLS=${TOOLS:-$HOME/vector2/tools}
BASE=${V2_RELEASE_WORK:-$HOME/vector2/release}
# The same as in publish.yml.
BUILD_IMAGE=${BUILD_IMAGE:-quay.io/pypa/manylinux_2_28_x86_64@sha256:277f0f39fe27975b3e40beaab66f459089f574bd0429b84baa319052a9fada8a}
RUN_IMAGE=${RUN_IMAGE:-docker.io/library/python:3.15.3-trixie}
PG_IMAGE=${PG_IMAGE:-docker.io/library/postgres:18.7-trixie}
MANYLINUX=${MANYLINUX:-manylinux_2_28}
SECONDS_EACH=${SECONDS_EACH:-6}
CLIENTS=${CLIENTS:-16}
STEPS="source tools count train merge build check"
[ -z "${STEP:-}" ] || [[ " $STEPS " == *" $STEP "* ]] || { echo "STEP is one of: $STEPS" >&2; exit 2; }

commit=$(git -c safe.directory='*' -C "$REPO" rev-parse --verify "$commit_name^{commit}") ||
    { echo "cannot read $commit_name in $REPO: set REPO to the folder of the repository" >&2; exit 1; }
MARKER=.v2-release
# A folder is ours when we made it, or it was empty when we took it.
own() {
    mkdir -p "$1"
    if [ ! -e "$1/$MARKER" ]; then
        [ -z "$(ls -A "$1")" ] || { echo "$1 is not empty and release.sh did not make it" >&2; exit 1; }
        touch "$1/$MARKER"
    fi
}
own "$BASE"
W=$BASE/${commit:0:12}-$(printf '%s ' "$BUILD_IMAGE" "$MANYLINUX" | sha256sum | cut -c1-8)
own "$W"
own "$OUT"
mkdir -p "$W/done" "$W/pgo"
exec 9>"$BASE/lock"
flock -n 9 || { echo "another release build runs" >&2; exit 1; }

# Deletes a part of the work folder, and nothing else.
wipe() {
    [ -e "$W/$MARKER" ] && [[ $1 != *..* ]] || { echo "refusing to delete $1" >&2; exit 1; }
    rm -rf "${W:?}/${1:?}"
}
is_done() { [ -f "$W/done/$1" ] && [ "$(cat "$W/done/$1")" = "$2" ]; }
mark() { echo "$2" >"$W/done/$1"; }
need() { [ -f "$W/done/$1" ] || { echo "run STEP=$2 first" >&2; exit 1; }; }

cleanup() { podman rm -f -v -t 5 v2-release-build v2-release-train v2-release-db >/dev/null 2>&1 || true; }
trap cleanup EXIT
trap 'exit 130' INT TERM

builder_up=
# One builder container for the whole run, with its packages installed once.
builder() { # arguments of build.sh
    if [ -z "$builder_up" ]; then
        podman rm -f v2-release-build >/dev/null 2>&1 || true
        podman run -d --name v2-release-build 9>&- -v "$W/src:/src" -v "$TOOLS:/tools" -v "$W:/work" \
            -e JOBS="${JOBS:-6}" -e MANYLINUX="$MANYLINUX" "$BUILD_IMAGE" sleep infinity >/dev/null
        podman exec v2-release-build bash /src/bench/release/build.sh setup
        builder_up=1
    fi
    podman exec ${PROFILE:+-e PROFILE="$PROFILE"} v2-release-build bash /src/bench/release/build.sh "$@"
}
tool() { python3 -I "$W/src/bench/release/tool.py" "$@"; }

step_source() {
    is_done source "$commit" && return
    wipe src
    mkdir -p "$W/src"
    git -c safe.directory='*' -C "$REPO" archive "$commit" | tar -x -C "$W/src"
    [ -f "$W/src/bench/release/build.sh" ] || { echo "commit $commit has no bench/release" >&2; exit 1; }
    mark source "$commit"
}
step_tools() {
    need source source
    is_done tools "$commit" && return
    builder tools
    mark tools "$commit"
}
# Only what the training app loads is counted.
step_count() {
    need tools tools
    local app name
    app=$(tool app "$W/src")
    is_done count-engine "$commit" || { builder engine count; mark count-engine "$commit"; }
    for name in $app; do
        is_done "count-$name" "$commit" && continue
        builder module count "$name"
        mark "count-$name" "$commit"
    done
    mark count "$commit"
}
step_train() {
    need count count
    local key="$commit $SECONDS_EACH $CLIENTS $RUN_IMAGE $PG_IMAGE"
    [ -f "$W/done/train" ] && [[ $(cat "$W/done/train") == "$key "* ]] && return
    rm -f "$W/done/train"
    wipe raw
    wipe sock
    mkdir -p "$W/raw" "$W/sock"
    podman rm -f -v v2-release-db v2-release-train >/dev/null 2>&1 || true
    # No network and no port: the app reaches PostgreSQL by its socket.
    podman run -d --name v2-release-db 9>&- --network none -v "$W/sock:/var/run/postgresql" -e POSTGRES_USER=vector \
        -e POSTGRES_DB=vector -e POSTGRES_HOST_AUTH_METHOD=trust "$PG_IMAGE" >/dev/null
    local ready=
    for _ in $(seq 120); do
        # TCP answers only when the set-up of the database is over.
        podman exec v2-release-db pg_isready -q -h 127.0.0.1 -U vector -d vector && { ready=1; break; }
        sleep 1
    done
    [ -n "$ready" ] || { podman logs v2-release-db 2>&1 | tail -20 >&2; exit 1; }
    podman run --rm --name v2-release-train --network none -v "$W/count-wheels:/wheels:ro" -v "$W/deps:/deps:ro" \
        -v "$W/src/bench/release:/release:ro" -v "$W/sock:/run/postgresql" -v "$W/raw:/raw" \
        -v "$W/target-tools/release/v2-load:/usr/local/bin/v2-load:ro" \
        -e SECONDS_EACH="$SECONDS_EACH" -e CLIENTS="$CLIENTS" "$RUN_IMAGE" bash /release/train_in.sh
    podman rm -f -v v2-release-db >/dev/null
    mark train "$key $(date +%s)"
}
step_merge() {
    need train train
    local stamp profdata sum
    stamp=$(cat "$W/done/train")
    [ -f "$W/done/merge" ] && [ "$(sed -n 1p "$W/done/merge")" = "$stamp" ] &&
        [ -f "$W/pgo/$(sed -n 2p "$W/done/merge")" ] && return
    # llvm-profdata of the very toolchain that built: another LLVM cannot read the counts.
    profdata=$(cd "$W/src" && RUSTUP_HOME=$TOOLS/rustup CARGO_HOME=$TOOLS/cargo RUSTUP_AUTO_INSTALL=0 \
        "$TOOLS/cargo/bin/rustc" --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin/llvm-profdata
    [ -x "$profdata" ] || { echo "no $profdata: rustup component add llvm-tools" >&2; exit 1; }
    "$profdata" merge -o "$W/pgo/merged.tmp" "$W"/raw/*.profraw
    "$profdata" show --all-functions --counts "$W/pgo/merged.tmp" >"$W/pgo/show.txt"
    # shellcheck disable=SC2046
    tool trained "$W/src" "$W/pgo/show.txt" $(tool app "$W/src") -- $(tool app "$W/src")
    # The name holds the content, so that Cargo builds again when the counts change.
    sum=$(sha256sum "$W/pgo/merged.tmp" | cut -c1-12)
    mv "$W/pgo/merged.tmp" "$W/pgo/merged-$sum.profdata"
    printf '%s\n%s\n' "$stamp" "merged-$sum.profdata" >"$W/done/merge"
}
step_build() {
    need merge merge
    local name wanted
    PROFILE=$(sed -n 2p "$W/done/merge")
    wanted=$(tool modules "$W/src" "$@")
    if ! is_done build-profile "$PROFILE"; then
        wipe wheels
        rm -f "$W"/done/build-*
        mark build-profile "$PROFILE"
    fi
    is_done build-engine "$PROFILE" || { builder engine pgo; mark build-engine "$PROFILE"; }
    for name in $wanted; do
        is_done "build-$name" "$PROFILE" && continue
        builder module pgo "$name"
        mark "build-$name" "$PROFILE"
    done
}
step_check() {
    need build-engine build
    local name wanted wheels=() file
    PROFILE=$(sed -n 2p "$W/done/merge")
    wanted=$(tool modules "$W/src" "$@")
    is_done build-engine "$PROFILE" || { echo "run STEP=build first" >&2; exit 1; }
    wheels=("$W"/wheels/vector2api-[0-9]*.whl)
    for name in $wanted; do
        is_done "build-$name" "$PROFILE" || { echo "$name is not built: run STEP=build" >&2; exit 1; }
        file=("$W"/wheels/vector2api_"${name//-/_}"-[0-9]*.whl)
        wheels+=("${file[@]}")
    done
    tool scan "${wheels[@]}"
    rm -f "$OUT"/vector2api*.whl "$OUT/about.txt" "$OUT/trained.txt"
    rm -rf "${OUT:?}/deps"
    cp "${wheels[@]}" "$OUT/"
    mkdir "$OUT/deps"
    cp "$W"/deps/*.whl "$OUT/deps/"
    # shellcheck disable=SC2046,SC2086
    tool trained "$W/src" "$W/pgo/show.txt" $(tool app "$W/src") -- $wanted | tee "$OUT/trained.txt"
    tool about "$OUT" "commit=$commit" "rustc=$(sed -n 1p "$W/rustc.txt")" \
        "LLVM=$(sed -n 's/^LLVM version: //p' "$W/rustc.txt")" \
        "Python=$(podman run --rm --name v2-release-train "$RUN_IMAGE" python -V)" \
        "builder=$BUILD_IMAGE $(podman image inspect -f '{{.Digest}}' "$BUILD_IMAGE")" \
        "tag=$MANYLINUX" "profile=$PROFILE" "training=$SECONDS_EACH s for each scenario, $CLIENTS clients"
    cat "$OUT/about.txt"
}

for one in $STEPS; do
    [ -z "${STEP:-}" ] || [ "$STEP" = "$one" ] || continue
    echo "== $one"
    "step_$one" "$@"
done
