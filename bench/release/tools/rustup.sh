#!/usr/bin/env bash
# rustup.sh ARGUMENTS...  The installer of Rust, a fixed one: what it says is checked
# before it runs. RUSTUP_HOME and CARGO_HOME say where to. A new version: change both lines.
set -euo pipefail
VERSION=1.29.4
SHA256=dd881cd289f588cae10e098b675fe77e2dc66cba7246a2ef2381f33a0f363c13
file=$(mktemp -d)/rustup-init
curl -sSf --proto '=https' --retry 3 -o "$file" "https://static.rust-lang.org/rustup/archive/$VERSION/x86_64-unknown-linux-gnu/rustup-init"
echo "$SHA256  $file" | sha256sum -c --quiet -
chmod +x "$file"
"$file" -y --no-modify-path --profile minimal "$@"
