#!/usr/bin/env bash
# run.sh MINUTES [FEATURES] [WORKERS]   (in Linux or WSL) The heavy test, see bench/README.md.
# PY             python of a venv with Vector2API installed (with db, postgres, login,
#                roles, jobs, events, compression)
# LOAD           the built load client: cargo build --release -p v2-heavy-load
# V2_HEAVY_WORK  results and work files (default $HOME/vector2/heavy)
set -euo pipefail
[ $# -ge 1 ] || { sed -n '2,6p' "$0" >&2; exit 2; }
: "${PY:?set PY to the python of a venv with Vector2API installed}"
HERE=$(cd "$(dirname "$0")" && pwd)
export V2_HEAVY_WORK=${V2_HEAVY_WORK:-$HOME/vector2/heavy}
export PYTHONDONTWRITEBYTECODE=1
: "${LOAD:?set LOAD to the built load client (cargo build --release -p v2-heavy-load)}"
export LOAD
exec "$PY" "$HERE/drive.py" "$@"
