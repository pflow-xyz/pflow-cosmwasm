#!/usr/bin/env bash
# Builds every generated contract to wasm32 and makes it loadable by the
# CosmWasm VM, then runs cosmwasm-check on it.
#
#   cargo build --release --lib --target wasm32-unknown-unknown --locked
#   wasm-opt: lower bulk-memory, sign-ext and non-trapping float-to-int ops
#             (the pinned rustc emits them; cosmwasm-vm 3.0 rejects them)
#   cosmwasm-check
#
# Writes target/contracts/<lib>.wasm and target/contracts/checksums.txt.
set -euo pipefail
cd "$(dirname "$0")/.."
TOOLS="$PWD/.tools/bin"
OUT=target/contracts
mkdir -p "$OUT"
rm -f "$OUT"/*.wasm
: > "$OUT/checksums.txt"

for dir in generated/*/; do
  pkg="$(sed -n 's/^name = "\(.*\)"/\1/p' "$dir/Cargo.toml" | head -1)"
  lib="${pkg//-/_}"
  cargo build --quiet --release --lib --locked --target wasm32-unknown-unknown -p "$pkg"
  "$TOOLS/wasm-opt" -Os \
    --enable-bulk-memory --enable-sign-ext --enable-nontrapping-float-to-int --enable-mutable-globals \
    --llvm-memory-copy-fill-lowering --llvm-nontrapping-fptoint-lowering --signext-lowering \
    --strip-debug --strip-target-features \
    "target/wasm32-unknown-unknown/release/$lib.wasm" -o "$OUT/$lib.wasm"
  (cd "$OUT" && (sha256sum "$lib.wasm" 2>/dev/null || shasum -a 256 "$lib.wasm")) >> "$OUT/checksums.txt"
done

"$TOOLS/cosmwasm-check" "$OUT"/*.wasm
cat "$OUT/checksums.txt"
