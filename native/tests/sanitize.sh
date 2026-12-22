#!/usr/bin/env bash
# Builds the C23 and C++26 kernels with ASan and UBSan and runs the driver.
# Usage: native/tests/sanitize.sh OUTPUT_DIR
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:?usage: sanitize.sh OUTPUT_DIR}
mkdir -p "$out"
flags=(-g -O1 -fno-omit-frame-pointer -fsanitize=address,undefined -fno-sanitize-recover=all -Wall -Wextra -Werror)
gcc "${flags[@]}" -std=c2x -I"$here/include" -c "$here/kernels/size.c" -o "$out/size.o"
g++ "${flags[@]}" -std=c++26 -I"$here/include" -c "$here/kernels/json_scan.cpp" -o "$out/json_scan.o"
gcc "${flags[@]}" -std=c2x -I"$here/include" -c "$here/tests/sanitize_driver.c" -o "$out/driver.o"
g++ -fsanitize=address,undefined -o "$out/sanitize_driver" "$out/driver.o" "$out/size.o" "$out/json_scan.o"
"$out/sanitize_driver"
gcc "${flags[@]}" -std=c23 -shared -fPIC -I"$here/include" "$here/examples/extension.c" -o "$out/c-extension.so"
g++ "${flags[@]}" -std=c++26 -shared -fPIC -I"$here/include" "$here/examples/extension.cpp" -o "$out/cpp-extension.so"
gcc "${flags[@]}" -std=c23 -I"$here/include" "$here/tests/extension_sanitize.c" -ldl -o "$out/extension_sanitize"
"$out/extension_sanitize" "$out/c-extension.so" "$out/cpp-extension.so"
