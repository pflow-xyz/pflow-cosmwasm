#!/usr/bin/env bash
# Installs the pinned verification tools into .tools/ (gitignored):
#   binaryen (wasm-opt)  version_133, sha256-checked release tarball
#   cosmwasm-check       3.0.11, cargo install --locked
# Idempotent: does nothing when the pinned versions are already there.
set -euo pipefail
cd "$(dirname "$0")/.."

BINARYEN=version_133
COSMWASM_CHECK=3.0.11
TOOLS="$PWD/.tools"
mkdir -p "$TOOLS/bin"

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64)  asset=x86_64-linux  sha=2dc9c7813f5375db93d96ead4b78222fcc3e2677bbb832297af4797782a37489 ;;
  Linux-aarch64) asset=aarch64-linux sha=89c07ea56faf38d0fbecf36ca8ec0721756716185f265b568e133d427f299bf8 ;;
  Darwin-arm64)  asset=arm64-macos   sha=ad66da82ac13f163e424b1643f16c6dfcccc98b5966296b43e52d3cab04f84a8 ;;
  Darwin-x86_64) asset=x86_64-macos  sha=13a9b90be775c6389ce3d1f879cb8627bea56708ba8c122983941d53a8199b95 ;;
  *) echo "tools.sh: no pinned binaryen for $(uname -s)-$(uname -m)" >&2; exit 1 ;;
esac

if ! "$TOOLS/bin/wasm-opt" --version 2>/dev/null | grep -q "($BINARYEN)"; then
  tgz="binaryen-$BINARYEN-$asset.tar.gz"
  tmp="$(mktemp -d)"
  curl -fsSL -o "$tmp/$tgz" "https://github.com/WebAssembly/binaryen/releases/download/$BINARYEN/$tgz"
  got="$( (sha256sum "$tmp/$tgz" 2>/dev/null || shasum -a 256 "$tmp/$tgz") | cut -d' ' -f1)"
  if [ "$got" != "$sha" ]; then
    echo "tools.sh: $tgz sha256 $got, want $sha" >&2; exit 1
  fi
  tar -xzf "$tmp/$tgz" -C "$tmp"
  rm -rf "$TOOLS/binaryen"
  mv "$tmp/binaryen-$BINARYEN" "$TOOLS/binaryen"
  ln -sf "$TOOLS/binaryen/bin/wasm-opt" "$TOOLS/bin/wasm-opt"
  rm -rf "$tmp"
fi

if ! "$TOOLS/bin/cosmwasm-check" --version 2>/dev/null | grep -q "$COSMWASM_CHECK"; then
  cargo install --quiet --locked --root "$TOOLS" cosmwasm-check --version "$COSMWASM_CHECK"
fi

"$TOOLS/bin/wasm-opt" --version
"$TOOLS/bin/cosmwasm-check" --version
