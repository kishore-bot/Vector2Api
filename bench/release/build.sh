#!/usr/bin/env bash
# Runs INSIDE the builder container; release.sh calls it. Mounts: /src the source of the
# commit, /tools rustup and cargo, /work the work folder.
#   build.sh setup | tools | engine count|pgo | module count|pgo NAME
# count: counting build. pgo: trained build with /work/pgo/$PROFILE.
# Python: /opt/build/bin/python. MANYLINUX: the tag of the engine wheel.
set -euo pipefail
export RUSTUP_HOME=/tools/rustup CARGO_HOME=/tools/cargo RUSTUP_AUTO_INSTALL=0 CARGO_BUILD_JOBS="${JOBS:-6}"
export PATH=/opt/build/bin:/tools/cargo/bin:$PATH
cd /src
# The Pythons beside 3.15 that get an engine.
OLDER="3.13 3.14"
python_of() { # 3.13
    local tag=cp${1/./}
    if [ -x "/opt/python/$tag-$tag/bin/python" ]; then echo "/opt/python/$tag-$tag/bin/python"; else echo "python$1"; fi
}

# The same container paths and the same remaps in both builds, else the names of the
# functions may differ and the counts are not found. No path of this computer stays.
flags() { # count|pgo
    local c="-ffile-prefix-map=/tools/cargo=cargo -ffile-prefix-map=/src=vector2 -ffile-prefix-map=/target=target"
    export CFLAGS="$c" CXXFLAGS="$c"
    export RUSTFLAGS="--remap-path-prefix=/src=vector2 --remap-path-prefix=/tools/cargo=cargo --remap-path-prefix=/target=target"
    case $1 in
    count)
        RUSTFLAGS+=" -Cprofile-generate=/tmp/unused"
        # Build scripts and macros are counted too: they write here and are thrown away.
        export LLVM_PROFILE_FILE=/tmp/build-%p-%m.profraw
        folder=target-count out=/work/count-wheels ;;
    pgo)
        [ -f "/work/pgo/${PROFILE:?}" ] || { echo "no profile $PROFILE" >&2; exit 1; }
        RUSTFLAGS+=" -Cprofile-use=/work/pgo/$PROFILE"
        folder=target-pgo out=/work/wheels ;;
    *) echo "count or pgo, not $1" >&2; exit 2 ;;
    esac
    mkdir -p "/work/$folder" "$out"
    rm -f /target
    ln -s "/work/$folder" /target
    export CARGO_TARGET_DIR=/target
}

case ${1:?} in
setup)
    if command -v dnf >/dev/null; then
        # A mirror does not always answer.
        for _ in 1 2 3 4; do
            dnf install -y -q clang-devel cmake perl-IPC-Cmd perl-Time-Piece >/dev/null && break
            dnf clean -q metadata
            sleep 15
        done
        command -v cmake >/dev/null
    else
        apt-get -qq update
        DEBIAN_FRONTEND=noninteractive apt-get -qq install -y cmake libclang-dev >/dev/null
    fi
    python=/opt/python/cp315-cp315/bin/python
    [ -x "$python" ] || python=$(command -v python3.15) || { echo "this image has no Python 3.15" >&2; exit 1; }
    "$python" -m venv /opt/build
    # Only the engine is made for one Python; it needs their files, not their packages.
    for one in $OLDER; do
        command -v "$(python_of "$one")" >/dev/null || { echo "this image has no Python $one" >&2; exit 1; }
    done
    /opt/build/bin/pip install -q --require-hashes --only-binary :all: -r /src/bench/release/tools/maturin.txt
    ;;
tools)
    lock=$(sha256sum Cargo.lock)
    cargo fetch --locked
    # Without any flags: the load client shares crates with the engine, and its counts
    # must not mix into the profile.
    CARGO_TARGET_DIR=/work/target-tools cargo build --offline --release -p v2-pack -p v2-load
    [ "$lock" = "$(sha256sum Cargo.lock)" ] || { echo "Cargo.lock changed" >&2; exit 1; }
    mkdir -p /work/deps
    rm -f /work/deps/*.whl
    pip download -q --only-binary=:all: --no-deps -d /work/deps uvloop==0.24.0
    rustc -vV > /work/rustc.txt
    ;;
engine)
    flags "$2"
    export CARGO_NET_OFFLINE=true
    rm -f "$out"/vector2api-*.whl
    # The training runs on the newest Python; its counts are used for the others too.
    pythons=(-i /opt/build/bin/python)
    [ "$2" = count ] || for one in $OLDER; do pythons+=(-i "$(python_of "$one")"); done
    maturin build --profile dist --compatibility "${MANYLINUX:?}" "${pythons[@]}" --out "$out"
    ;;
module)
    flags "$2"
    export CARGO_NET_OFFLINE=true
    # v2-pack was built without flags; the cargo that it starts gets them.
    /work/target-tools/release/v2-pack "$3" --out "$out"
    ;;
*) echo "usage: build.sh setup | tools | engine count|pgo | module count|pgo NAME" >&2; exit 2 ;;
esac
