#!/usr/bin/env bash
# run.sh MINUTES [FEATURES] [WORKERS]   (in Linux or WSL) The heavy test, see bench/README.md.
# PY             python of a venv with Vector2API installed (with db, postgres, login,
#                roles, jobs, events, compression)
# LOAD           a built v2-heavy-load; without it this script builds it
# TOOLS          rustup and cargo (default $HOME/vector2/tools), only to build
# V2_HEAVY_WORK  results and work files (default $HOME/vector2/heavy)
set -euo pipefail
[ $# -ge 1 ] || { sed -n '2,7p' "$0" >&2; exit 2; }
: "${PY:?set PY to the python of a venv with Vector2API installed}"
HERE=$(cd "$(dirname "$0")" && pwd)
export V2_HEAVY_WORK=${V2_HEAVY_WORK:-$HOME/vector2/heavy}
export PYTHONDONTWRITEBYTECODE=1
if [ -z "${LOAD:-}" ]; then
    TOOLS=${TOOLS:-$HOME/vector2/tools}
    target=${CARGO_TARGET_DIR:-$HOME/vector2/heavy-target}
    if [ -d "$TOOLS/cargo" ]; then
        export RUSTUP_HOME=$TOOLS/rustup CARGO_HOME=$TOOLS/cargo PATH="$TOOLS/cargo/bin:$PATH"
    fi
    cargo build --manifest-path "$HERE/../../Cargo.toml" --release --locked -p v2-heavy-load --target-dir "$target"
    LOAD=$target/release/v2-heavy-load
fi
export LOAD
exec "$PY" "$HERE/drive.py" "$@"
