#!/usr/bin/env bash
# Build a profiling or profile-optimized wheel from a Linux scratch checkout.
set -euo pipefail

if [[ $# != 5 ]]; then
    echo 'Usage: perf_af_pgo.sh generate|use SOURCE PYTHON PROFILE WHEEL_DIR' >&2
    exit 2
fi

mode=$1
source_dir=$(realpath -- "$2")
# Keep the virtual environment's interpreter symlink in the command.
interpreter=$(realpath -s -- "$3")
profile=$(realpath -m -- "$4")
wheel_dir=$(realpath -m -- "$5")

case "$mode" in
    generate)
        mkdir -p -- "$profile"
        export CARGO_ENCODED_RUSTFLAGS="-Cprofile-generate=$profile"
        ;;
    use)
        if [[ ! -s "$profile" ]]; then
            echo 'Profile use requires a nonempty merged .profdata file.' >&2
            exit 2
        fi
        export CARGO_ENCODED_RUSTFLAGS="-Cprofile-use=$profile"$'\x1f''-Cllvm-args=-pgo-warn-missing-function'
        ;;
    *)
        echo 'Choose generate or use for the PGO build.' >&2
        exit 2
        ;;
esac

cd -- "$source_dir"
exec maturin build --release --locked --offline --interpreter "$interpreter" --out "$wheel_dir"
