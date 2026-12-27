#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "$0")/../../.." && pwd)
build="$root/target/codex/fcitx-contract"
mkdir -p "$build"
pkg-config --atleast-version=5.1.7 Fcitx5Core
read -r -a flags <<< "$(pkg-config --cflags --libs Fcitx5Core)"
read -r -a compile_flags <<< "${CXXFLAGS:-}"
"${CXX:-c++}" -std=c++20 -Wall -Wextra -Werror -UNDEBUG \
    "${compile_flags[@]}" "$root/crates/xhim-fcitx/tests/contract.cpp" \
    "${flags[@]}" -o "$build/contract"
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
mkdir -m 700 "$scratch/runtime"
# No desktop/session bus or personal configuration is inherited.
env -i PATH="$PATH" LD_LIBRARY_PATH="${LD_LIBRARY_PATH:-}" \
    ASAN_OPTIONS="${ASAN_OPTIONS:-}" UBSAN_OPTIONS="${UBSAN_OPTIONS:-}" \
    HOME="$scratch" XDG_CONFIG_HOME="$scratch/config" \
    XDG_DATA_HOME="$scratch/data" XDG_RUNTIME_DIR="$scratch/runtime" \
    FCITX_DATA_DIRS="${FCITX_DATA_DIRS:-$(pkg-config --variable=prefix Fcitx5Core)/share/fcitx5}" \
    timeout -k 2 20 "$build/contract" --disable=all
