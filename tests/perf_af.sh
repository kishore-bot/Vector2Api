#!/usr/bin/env bash
# Run inside WSL Arch Linux from the benchmark workspace.
set -euo pipefail
exec python3 -B "$(dirname -- "${BASH_SOURCE[0]}")/perf_af_runner.py" "$@"
